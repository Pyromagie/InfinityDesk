//! Standalone backend: InfinityDesk drives the screen and the input devices itself, started from
//! a console or a login manager with no other compositor underneath.
//!
//! One graphics card with all its monitors, each at its own resolution with the highest refresh
//! rate it offers there. Monitors can come and go while running.

use std::{
    error::Error,
    path::Path,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmDeviceNotifier, DrmEvent, DrmEventMetadata, DrmEventTime,
            DrmNode, PlaneInfo,
            compositor::{DrmCompositor, FrameFlags},
            exporter::gbm::GbmFramebufferExporter,
        },
        egl::{EGLContext, EGLDevice, EGLDisplay},
        input::{InputEvent, InputTime},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{ImportDma, ImportMemWl, element::solid::SolidColorBuffer, gles::GlesRenderer},
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, all_gpus},
    },
    desktop::utils::OutputPresentationFeedback,
    output::{Mode as WlMode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            EventLoop, LoopHandle,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{Device as _, Mode as DrmMode, ModeTypeFlags, connector, crtc, property},
        input::{AccelProfile, Device as InputDevice, DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
    },
    utils::{Clock, DeviceFd, Logical, Monotonic, Point},
    wayland::{
        dmabuf::DmabufFeedbackBuilder,
        drm_lease::{
            DrmLease, DrmLeaseBuilder, DrmLeaseHandler, DrmLeaseRequest, DrmLeaseState,
            LeaseRejected,
        },
        drm_syncobj::{DrmSyncobjHandler, DrmSyncobjState, supports_syncobj_eventfd},
        presentation::Refresh,
    },
};

use crate::{
    InfinityDesk,
    config::{Config, OutputMode, OutputSettings},
    cursor::Cursors,
    monitor::FALLBACK_FRAME,
    monitor::FALLBACK_REFRESH,
    render::{Scene, bar_elements, desk_elements, dnd_icon_elements, lock_elements},
    screencopy::make_copies,
    state::trusted,
};

/// After something happened, how long screens are still looked at after every frame: programs
/// out of sight get their next frame only about once a second (`UNSEEN_FRAMES`).
const AWAKE: Duration = Duration::from_millis(1500);

/// With each frame, it keeps whether it was drawn while the screen is locked.
type Compositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    bool,
    DrmDeviceFd,
>;

/// The graphics card with its monitors, and the input devices.
pub struct Udev {
    session: LibSeatSession,
    libinput: Libinput,
    /// Connected input devices, so changed touchpad and mouse settings reach them.
    devices: Vec<InputDevice>,
    drm: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    render_node: Option<DrmNode>,
    pub renderer: GlesRenderer,
    screens: Vec<Screen>,
    handle: LoopHandle<'static, InfinityDesk>,
    /// Explicit sync (linux-drm-syncobj), if the graphics card can: see `DrmSyncobjHandler`.
    syncobj: Option<DrmSyncobjState>,
    /// Lending (drm-lease): headsets (VR) are no screens of the canvas; a program can borrow
    /// one with the display controller kept for it (see `DrmLeaseHandler`).
    lending: Option<DrmLeaseState>,
    headsets: Vec<(connector::Handle, crtc::Handle)>,
    lent: Vec<DrmLease>,
}

/// A connected monitor.
struct Screen {
    connector: connector::Handle,
    /// The display controller that drives it.
    crtc: crtc::Handle,
    output: Output,
    compositor: Compositor,
    scene: Scene,
    /// Buffers of the solid bars, kept so that unchanged outlines are not redrawn.
    bar_buffers: Vec<SolidColorBuffer>,
    /// Pointer images for its scale.
    cursors: Cursors,
    /// What the monitor can show (resolutions and refresh rates).
    modes: Vec<DrmMode>,
    /// A frame is on its way to the screen; the next one is drawn when it got there.
    frame_pending: bool,
    /// Nothing had changed: a look again is planned (after `frame_time`).
    redraw_planned: bool,
    frame_time: Duration,
    /// Who wants to hear when the frame on its way is on the screen (presentation-time).
    feedback: Option<OutputPresentationFeedback>,
}

/// Frames with an acquire point wait for it before they are taken (see `new_surface` in
/// handlers/compositor.rs); the release point is signalled once the buffer is no longer used.
impl DrmSyncobjHandler for InfinityDesk {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.udev.as_mut()?.syncobj.as_mut()
    }
}

/// A program (a VR runtime such as Monado or SteamVR) borrows a headset: it gets the connector,
/// its display controller and planes, and draws on it itself until it gives it back.
impl DrmLeaseHandler for InfinityDesk {
    fn drm_lease_state(&mut self, _node: DrmNode) -> &mut DrmLeaseState {
        // The global exists only with `lending`.
        (self.udev.as_mut().and_then(|u| u.lending.as_mut())).expect("drm-lease without lending")
    }

    fn lease_request(
        &mut self,
        _node: DrmNode,
        request: DrmLeaseRequest,
    ) -> Result<DrmLeaseBuilder, LeaseRejected> {
        let udev = self.udev.as_ref().ok_or_else(LeaseRejected::default)?;
        let mut builder = DrmLeaseBuilder::new(&udev.drm);
        for connector in request.connectors {
            let (_, crtc) = (udev.headsets.iter().find(|h| h.0 == connector))
                .ok_or_else(LeaseRejected::default)?;
            builder.add_connector(connector);
            builder.add_crtc(*crtc);
            let planes = udev.drm.planes(crtc).map_err(LeaseRejected::with_cause)?;
            let claim = |plane: &PlaneInfo| {
                let claim = udev.drm.claim_plane(plane.handle, *crtc)?;
                Some((plane.handle, claim))
            };
            let (primary, claimed) =
                (planes.primary.iter().find_map(claim)).ok_or_else(LeaseRejected::default)?;
            builder.add_plane(primary, claimed);
            if let Some((cursor, claimed)) = planes.cursor.iter().find_map(claim) {
                builder.add_plane(cursor, claimed);
            }
        }
        Ok(builder)
    }

    fn new_active_lease(&mut self, _node: DrmNode, lease: DrmLease) {
        if let Some(udev) = &mut self.udev {
            udev.lent.push(lease);
        }
    }

    fn lease_destroyed(&mut self, _node: DrmNode, lease: u32) {
        if let Some(udev) = &mut self.udev {
            udev.lent.retain(|l| l.id() != lease);
        }
    }
}

impl Udev {
    /// Ctrl+Alt+F1..F12: shows another console (e.g. the login manager or a text console).
    pub fn switch_vt(&mut self, vt: i32) {
        if let Err(err) = self.session.change_vt(vt) {
            tracing::warn!("Switching to console {vt} failed: {err}");
        }
    }

    /// Another pointer theme or size from the config.
    pub fn set_cursor_theme(&mut self, config: &Config) {
        for screen in &mut self.screens {
            let scale = screen.cursors.scale();
            screen.cursors =
                Cursors::load(config.cursor_theme.as_deref(), config.cursor_size, scale);
        }
    }

    /// Changed `desk.output` settings: resolution and refresh rate, scale, orientation.
    pub fn apply_output_settings(
        &mut self,
        output: &Output,
        new: &OutputSettings,
        config: &Config,
    ) {
        let Some(screen) = self.screens.iter_mut().find(|s| &s.output == output) else {
            return;
        };
        let mode = choose_mode(&screen.modes, new.mode);
        let wl_mode = WlMode::from(mode);
        if output.current_mode() != Some(wl_mode) {
            match screen.compositor.use_mode(mode) {
                Ok(()) => screen.frame_time = frame_time(wl_mode),
                Err(err) => tracing::warn!("Cannot switch the screen's mode: {err:?}"),
            }
        }
        let mode = screen.compositor.pending_mode();
        let scale = Scale::Fractional(new.scale);
        output.change_current_state(Some(mode.into()), Some(new.transform), Some(scale), None);
        let theme = config.cursor_theme.as_deref();
        screen.cursors = Cursors::load(theme, config.cursor_size, new.scale);
    }

    /// Applies the touchpad and mouse settings to every connected device.
    pub fn set_up_devices(&mut self, config: &Config) {
        for device in &mut self.devices {
            set_up_device(device, config);
        }
    }
}

/// Touchpad or mouse settings, depending on the device. Without settings, libinput leaves even
/// tapping off. Devices that cannot tap are no touchpads.
fn set_up_device(device: &mut InputDevice, config: &Config) {
    let profile = |flat| match flat {
        true => AccelProfile::Flat,
        false => AccelProfile::Adaptive,
    };
    let results = if device.config_tap_finger_count() > 0 {
        let t = &config.touchpad;
        vec![
            device.config_tap_set_enabled(t.tap),
            device.config_scroll_set_natural_scroll_enabled(t.natural_scroll),
            device.config_dwt_set_enabled(t.dwt),
            device.config_accel_set_speed(t.accel_speed),
            device.config_accel_set_profile(profile(t.accel_flat)),
        ]
    } else if device.has_capability(DeviceCapability::Pointer) {
        let m = &config.mouse;
        vec![
            device.config_scroll_set_natural_scroll_enabled(m.natural_scroll),
            device.config_left_handed_set(m.left_handed),
            device.config_accel_set_speed(m.accel_speed),
            device.config_accel_set_profile(profile(m.accel_flat)),
        ]
    } else {
        return;
    };
    // Common and harmless: media keys or virtual devices that also count as a mouse.
    if results.iter().any(|r| r.is_err()) {
        tracing::debug!("{}: not every setting is supported", device.name());
    }
}

/// A graphics card with a monitor connected.
struct Gpu {
    drm: DrmDevice,
    notifier: DrmDeviceNotifier,
    fd: DrmDeviceFd,
}

/// Opens a graphics card; `None` if no monitor is connected to it.
fn open_gpu(session: &mut LibSeatSession, path: &Path) -> Result<Option<Gpu>, Box<dyn Error>> {
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
    let fd = DrmDeviceFd::new(DeviceFd::from(session.open(path, flags)?));
    let (drm, notifier) = DrmDevice::new(fd.clone(), true)?;
    let connected = !connected(&drm)?.is_empty();
    Ok(connected.then_some(Gpu { drm, notifier, fd }))
}

/// The connectors a monitor is connected to.
fn connected(drm: &DrmDevice) -> std::io::Result<Vec<connector::Info>> {
    let res = drm.resource_handles()?;
    Ok((res.connectors().iter())
        .filter_map(|c| drm.get_connector(*c, true).ok())
        .filter(|c| c.state() == connector::State::Connected && !c.modes().is_empty())
        .collect())
}

pub fn init_udev(
    event_loop: &mut EventLoop<'static, InfinityDesk>,
    state: &mut InfinityDesk,
) -> Result<(), Box<dyn Error>> {
    let (mut session, session_notifier) = LibSeatSession::new()
        .map_err(|e| format!("no access to the seat (start from a console): {e}"))?;

    // The graphics card with a monitor connected (`INFINITYDESK_DRM_DEVICE` picks one).
    let paths = match std::env::var_os("INFINITYDESK_DRM_DEVICE") {
        Some(path) => vec![path.into()],
        None => all_gpus(session.seat())?,
    };
    let mut gpu = None;
    for path in paths {
        match open_gpu(&mut session, &path) {
            Ok(Some(found)) => {
                tracing::info!("Using the graphics card {}", path.display());
                gpu = Some(found);
                break;
            }
            Ok(None) => tracing::info!("{}: no monitor connected", path.display()),
            Err(err) => tracing::warn!("{}: {err}", path.display()),
        }
    }
    let Gpu { drm, notifier, fd } = gpu.ok_or("no graphics card with a connected monitor found")?;

    // Explicit sync: programs say when the GPU has finished their frame (NVIDIA needs it, as
    // its driver does not wait on its own; others gain too). Only if the card can wait for it.
    let syncobj = (supports_syncobj_eventfd(&fd))
        .then(|| DrmSyncobjState::new::<InfinityDesk>(&state.display_handle, fd.clone()));
    match syncobj {
        Some(_) => tracing::info!("Explicit sync: on"),
        None => tracing::info!("Explicit sync: the graphics card cannot do it"),
    }
    let lending = (DrmNode::from_file(&fd).map_err(|e| e.to_string()))
        .and_then(|node| {
            // Raw access to the graphics card: not from a sandbox.
            DrmLeaseState::new_with_filter::<InfinityDesk, _>(&state.display_handle, &node, trusted)
                .map_err(|e| e.to_string())
        })
        .inspect_err(|err| tracing::warn!("Headsets (VR) cannot be lent: {err}"))
        .ok();
    let gbm = GbmDevice::new(fd)?;
    // SAFETY: no other code here opens EGL displays (which could close smithay's from under it).
    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    let render_node = (EGLDevice::device_for_display(&egl).ok())
        .and_then(|d| d.try_get_render_node().ok().flatten());
    // SAFETY: the context is new and InfinityDesk draws on one thread only, so it is not active
    // in another thread.
    let renderer = unsafe { GlesRenderer::new(EGLContext::new(&egl)?)? };

    // What apps may send: pixel buffers in memory, and GPU buffers (dmabuf).
    state.shm_state.update_formats(renderer.shm_formats());
    match render_node {
        Some(node) => {
            let feedback =
                DmabufFeedbackBuilder::new(node.dev_id(), renderer.dmabuf_formats()).build()?;
            (state.dmabuf_state).create_global_with_default_feedback::<InfinityDesk>(
                &state.display_handle,
                &feedback,
            );
        }
        None => tracing::warn!("No render node: apps cannot hand over GPU buffers"),
    }

    // Keyboards, mice and touchpads.
    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    (libinput.udev_assign_seat(&session.seat()))
        .map_err(|()| "cannot take the input devices of the seat")?;
    let handle = event_loop.handle();
    handle.insert_source(
        LibinputInputBackend::new(libinput.clone()),
        |mut event, _, state| {
            if let Some(udev) = &mut state.udev {
                match &mut event {
                    InputEvent::DeviceAdded { device } => {
                        set_up_device(device, &state.config);
                        udev.devices.push(device.clone());
                    }
                    InputEvent::DeviceRemoved { device } => udev.devices.retain(|d| d != device),
                    _ => {}
                }
            }
            state.process_input_event(event)
        },
    )?;

    // Another console was shown, and back.
    handle.insert_source(session_notifier, |event, _, state| {
        let Some(udev) = &mut state.udev else {
            return;
        };
        match event {
            SessionEvent::PauseSession => {
                tracing::info!("Paused: another console is shown");
                udev.libinput.suspend();
                udev.drm.pause();
                // Lent headsets go back: the graphics card is not ours meanwhile.
                udev.lent.clear();
                if let Some(lending) = &mut udev.lending {
                    lending.suspend();
                }
            }
            SessionEvent::ActivateSession => {
                tracing::info!("Back from another console");
                if udev.libinput.resume().is_err() {
                    tracing::warn!("The input devices could not be taken back");
                }
                if let Err(err) = udev.drm.activate(false) {
                    tracing::warn!("The screen could not be taken back: {err}");
                }
                if let Some(lending) = &mut udev.lending {
                    lending.resume::<InfinityDesk>();
                }
                // The other console may have changed the screen setup.
                for screen in &mut udev.screens {
                    if let Err(err) = screen.compositor.reset_state() {
                        tracing::warn!("Resetting the screen state failed: {err}");
                    }
                    screen.frame_pending = false;
                }
                // The other console may have changed the color curves.
                for gamma in &state.gamma {
                    if let Some(table) = &gamma.table {
                        let _ = state.set_gamma(gamma.output(), Some(table));
                    }
                }
                state.screens_off = false;
                state.redraw_all = true;
                // Monitors may have come and gone meanwhile.
                state.update_screens();
                state.wake_screens();
            }
        }
    })?;

    // A frame reached the screen.
    handle.insert_source(notifier, |event, metadata, state| match event {
        DrmEvent::VBlank(crtc) => state.frame_shown(crtc, metadata),
        DrmEvent::Error(err) => tracing::warn!("Screen error: {err}"),
    })?;

    // Monitors are connected and disconnected.
    let device = drm.device_id();
    handle.insert_source(UdevBackend::new(session.seat())?, move |event, _, state| {
        // While another console is shown: when it is our turn again.
        let active = state.udev.as_ref().is_some_and(|u| u.session.is_active());
        if let UdevEvent::Changed { device_id } = event
            && device_id == device
            && active
        {
            state.update_screens();
            state.wake();
        }
    })?;

    state.udev = Some(Udev {
        session,
        libinput,
        devices: Vec::new(),
        drm,
        gbm,
        render_node,
        renderer,
        screens: Vec::new(),
        handle,
        syncobj,
        lending,
        headsets: Vec::new(),
        lent: Vec::new(),
    });
    state.update_screens();
    if state.monitor.output.is_none() {
        return Err("no screen could be used".into());
    }
    // The pointer starts in the middle of the first screen.
    state.pointer_moved(state.monitor.canvas.viewport_center(), InputTime::now());
    Ok(())
}

impl Udev {
    /// A property of a connector, as the graphics card has it.
    fn property(&self, connector: connector::Handle, name: &str) -> Option<property::RawValue> {
        let properties = self.drm.get_properties(connector).ok()?;
        properties.iter().find_map(|(p, value)| {
            let info = self.drm.get_property(*p).ok()?;
            (info.name().to_bytes() == name.as_bytes()).then_some(*value)
        })
    }

    /// What a monitor says about itself (EDID), as the graphics card read it.
    fn edid(&self, connector: connector::Handle) -> Option<Vec<u8>> {
        let blob = self.property(connector, "EDID")?;
        (self.drm.get_property_blob(blob).ok()).filter(|b| !b.is_empty())
    }

    /// Headsets (VR) say they are not for the desktop.
    fn is_headset(&self, connector: connector::Handle) -> bool {
        self.property(connector, "non-desktop") == Some(1)
    }

    fn crtc_is_free(&self, crtc: crtc::Handle) -> bool {
        self.screens.iter().all(|s| s.crtc != crtc) && self.headsets.iter().all(|h| h.1 != crtc)
    }

    /// A headset was connected: programs may borrow it.
    fn add_headset(&mut self, connector: &connector::Info) -> Result<(), Box<dyn Error>> {
        let name = format!(
            "{}-{}",
            connector.interface().as_str(),
            connector.interface_id()
        );
        let res = self.drm.resource_handles()?;
        let crtc = (connector.encoders().iter())
            .filter_map(|e| self.drm.get_encoder(*e).ok())
            .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
            .find(|crtc| self.crtc_is_free(*crtc))
            .ok_or("no display controller (CRTC) is free for it")?;
        let (make, model, _) = (self.edid(connector.handle()).as_deref())
            .and_then(monitor_names)
            .unwrap_or_default();
        tracing::info!("Headset {name} ({make} {model}): for programs to borrow (VR)");
        self.headsets.push((connector.handle(), crtc));
        if let Some(lending) = &mut self.lending {
            lending.add_connector::<InfinityDesk>(
                connector.handle(),
                name,
                format!("{make} {model}"),
            );
        }
        Ok(())
    }

    /// Sets up a newly connected monitor.
    fn add_screen(
        &mut self,
        connector: &connector::Info,
        config: &Config,
    ) -> Result<Output, Box<dyn Error>> {
        let name = format!(
            "{}-{}",
            connector.interface().as_str(),
            connector.interface_id()
        );
        // A display controller (CRTC) that can drive it and no other monitor uses.
        let res = self.drm.resource_handles()?;
        let crtc = (connector.encoders().iter())
            .filter_map(|e| self.drm.get_encoder(*e).ok())
            .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
            .find(|crtc| self.crtc_is_free(*crtc))
            .ok_or("no display controller (CRTC) is free for it")?;

        let settings = config.output(&name);
        let modes = connector.modes().to_vec();
        let mode = choose_mode(&modes, settings.mode);
        let wl_mode = WlMode::from(mode);
        tracing::info!(
            "Screen {name}: {}x{} at {:.2} Hz",
            wl_mode.size.w,
            wl_mode.size.h,
            wl_mode.refresh as f64 / 1000.0
        );
        let (w, h) = connector.size().unwrap_or((0, 0));
        // Who made it, as tools like kanshi tell monitors apart.
        let unknown = || "Unknown".to_string();
        let (make, model, serial_number) = (self.edid(connector.handle()).as_deref())
            .and_then(monitor_names)
            .unwrap_or_else(|| (unknown(), unknown(), unknown()));
        let output = Output::new(
            name,
            PhysicalProperties {
                size: (w as i32, h as i32).into(),
                subpixel: Subpixel::Unknown,
                make,
                model,
                serial_number,
            },
        );
        output.change_current_state(
            Some(wl_mode),
            Some(settings.transform),
            Some(Scale::Fractional(settings.scale)),
            Some((0, 0).into()),
        );
        // All its modes, for monitor settings programs.
        for mode in &modes {
            output.add_mode(WlMode::from(*mode));
        }
        let preferred = modes
            .iter()
            .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED));
        output.set_preferred(preferred.map_or(wl_mode, |m| WlMode::from(*m)));

        let surface = (self.drm).create_surface(crtc, mode, &[connector.handle()])?;
        let mut planes = self.drm.planes(&crtc)?;
        // Overlay planes are not needed, and they break on NVIDIA.
        planes.overlay.clear();
        let allocator = GbmAllocator::new(
            self.gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        );
        let exporter = GbmFramebufferExporter::new(self.gbm.clone(), self.render_node.into());
        let formats = (self.renderer.egl_context().dmabuf_render_formats()).clone();
        let compositor = DrmCompositor::new(
            &output,
            surface,
            Some(planes),
            allocator,
            exporter,
            [Fourcc::Xrgb8888, Fourcc::Argb8888],
            formats,
            self.drm.cursor_size(),
            Some(self.gbm.clone()),
        )
        .map_err(|e| format!("cannot drive it: {e:?}"))?;
        self.screens.push(Screen {
            connector: connector.handle(),
            crtc,
            output: output.clone(),
            compositor,
            scene: Scene::new(&mut self.renderer),
            bar_buffers: Vec::new(),
            cursors: Cursors::load(
                config.cursor_theme.as_deref(),
                config.cursor_size,
                settings.scale,
            ),
            modes,
            frame_pending: false,
            redraw_planned: false,
            frame_time: frame_time(wl_mode),
            feedback: None,
        });
        Ok(output)
    }
}

impl InfinityDesk {
    /// Sets up monitors that were connected, and forgets disconnected ones.
    fn update_screens(&mut self) {
        let Some(udev) = &mut self.udev else {
            return;
        };
        let connectors = match connected(&udev.drm) {
            Ok(connectors) => connectors,
            Err(err) => return tracing::warn!("Looking for monitors failed: {err}"),
        };
        let is_gone = |c: connector::Handle| connectors.iter().all(|info| info.handle() != c);
        let gone: Vec<Output> = (udev.screens.extract_if(.., |s| is_gone(s.connector)))
            .map(|s| s.output)
            .collect();
        for (connector, _) in udev.headsets.extract_if(.., |h| is_gone(h.0)) {
            tracing::info!("A headset was disconnected");
            // The program that borrowed it loses it (the lease ends when dropped).
            udev.lent
                .retain(|l| l.connectors().all(|c| *c != connector));
            if let Some(lending) = &mut udev.lending {
                lending.withdraw_connector(connector);
            }
        }
        for output in gone {
            tracing::info!("Screen {}: disconnected", output.name());
            self.remove_output(&output);
        }
        for connector in connectors {
            let Some(udev) = &mut self.udev else {
                return;
            };
            let handle = connector.handle();
            let known = |c: connector::Handle| c == handle;
            if (udev.screens.iter().any(|s| known(s.connector)))
                || (udev.headsets.iter().any(|h| known(h.0)))
            {
                continue;
            }
            if udev.is_headset(handle) {
                if let Err(err) = udev.add_headset(&connector) {
                    let (name, id) = (connector.interface().as_str(), connector.interface_id());
                    tracing::warn!("Headset {name}-{id}: {err}");
                }
                continue;
            }
            match udev.add_screen(&connector, &self.config) {
                Ok(output) => {
                    let crtc = udev.screens.last().unwrap().crtc;
                    self.add_output(output);
                    self.render_screen(crtc);
                }
                Err(err) => {
                    let (name, id) = (connector.interface().as_str(), connector.interface_id());
                    tracing::warn!("Screen {name}-{id}: {err}");
                }
            }
        }
    }

    /// How many steps the color curve of a monitor has (standalone only).
    pub fn gamma_size(&self, output: &Output) -> Option<u32> {
        let udev = self.udev.as_ref()?;
        let screen = udev.screens.iter().find(|s| &s.output == output)?;
        let size = udev.drm.get_crtc(screen.crtc).ok()?.gamma_length();
        (size > 1).then_some(size)
    }

    /// Sets the color curve of a monitor (red, green, blue one after the other); `None`: straight.
    /// While another console is shown, it is set when coming back.
    pub fn set_gamma(&self, output: &Output, table: Option<&[u16]>) -> std::io::Result<()> {
        let size = self
            .gamma_size(output)
            .ok_or(std::io::ErrorKind::NotFound)? as usize;
        let udev = self.udev.as_ref().ok_or(std::io::ErrorKind::NotFound)?;
        if !udev.session.is_active() {
            return Ok(());
        }
        let screen = udev.screens.iter().find(|s| &s.output == output);
        let crtc = screen.ok_or(std::io::ErrorKind::NotFound)?.crtc;
        let straight: Vec<u16>;
        let table = match table {
            Some(table) => table,
            None => {
                let step = |i: usize| (i * 0xffff / (size - 1)) as u16;
                straight = (0..3).flat_map(|_| (0..size).map(step)).collect();
                &straight
            }
        };
        let (red, rest) = table.split_at(size);
        let (green, blue) = rest.split_at(size);
        udev.drm.set_gamma(crtc, red, green, blue)
    }

    /// Something happened (a program, input, a command, the config): the screens are drawn soon
    /// if anything changed, and looked at after every frame for a while (see `AWAKE`).
    pub fn wake(&mut self) {
        self.awake_until = Instant::now() + AWAKE;
        let screens = self.udev.iter().flat_map(|udev| &udev.screens);
        let idle: Vec<crtc::Handle> = (screens.filter(|s| !s.frame_pending && !s.redraw_planned))
            .map(|s| s.crtc)
            .collect();
        for crtc in idle {
            self.plan_redraw(crtc, Duration::ZERO);
        }
    }

    /// Draws a screen after `delay`, once even if planned several times.
    fn plan_redraw(&mut self, crtc: crtc::Handle, delay: Duration) {
        let Some(udev) = self.udev.as_mut() else {
            return;
        };
        let Some(screen) = udev.screens.iter_mut().find(|s| s.crtc == crtc) else {
            return;
        };
        if screen.redraw_planned {
            return;
        }
        screen.redraw_planned = true;
        let planned = udev
            .handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                if let Some(screen) = state.screen(crtc) {
                    screen.redraw_planned = false;
                }
                state.render_screen(crtc);
                TimeoutAction::Drop
            });
        if planned.is_err() {
            screen.redraw_planned = false;
        }
    }

    /// Draws all screens again (standalone), which also switches them on.
    pub fn wake_screens(&mut self) {
        let screens = self.udev.iter().flat_map(|udev| &udev.screens);
        let crtcs: Vec<crtc::Handle> = screens.map(|s| s.crtc).collect();
        for crtc in crtcs {
            self.render_screen(crtc);
        }
    }

    /// Switches all screens off (standalone); drawing them switches them on again. Whether it
    /// worked.
    pub fn darken_screens(&mut self) -> bool {
        let mut all = true;
        for screen in self.udev.iter_mut().flat_map(|udev| &mut udev.screens) {
            match screen.compositor.clear() {
                Ok(()) => screen.frame_pending = false,
                Err(err) => {
                    tracing::warn!("Switching a screen off failed: {err}");
                    all = false;
                }
            }
        }
        all
    }

    /// Switches one screen off (standalone) until it is drawn again.
    pub fn darken_screen(&mut self, output: &Output) {
        let screens = self.udev.iter_mut().flat_map(|udev| &mut udev.screens);
        if let Some(screen) = screens.into_iter().find(|s| &s.output == output) {
            match screen.compositor.clear() {
                Ok(()) => screen.frame_pending = false,
                Err(err) => tracing::warn!("Switching a screen off failed: {err}"),
            }
        }
    }

    /// Draws the next frame of a screen if something changed. Then it reports when the frame is
    /// shown (`frame_shown`); if nothing changed, it is looked at again after one frame.
    fn render_screen(&mut self, crtc: crtc::Handle) {
        let Some(output) = self.screen(crtc).map(|s| s.output.clone()) else {
            return;
        };
        let Some(i) = self.monitor.position(&output) else {
            return;
        };
        self.step_animations();
        // The pointer is only on the current monitor.
        let pointer = (i == self.monitor.current()).then_some(self.pointer_screen);
        self.on_monitor(i, |state| state.draw_screen(crtc, &output, pointer));
    }

    /// The same, as part of `render_screen` on the screen's monitor.
    fn draw_screen(
        &mut self,
        crtc: crtc::Handle,
        output: &Output,
        pointer: Option<Point<f64, Logical>>,
    ) {
        let frame_time = (self.screen(crtc)).map_or(FALLBACK_FRAME, |s| s.frame_time);
        let timed = self.release_timed(frame_time);
        // Looked at again after this frame only for a while after something happened, or while
        // something moves on its own or waits for its time; otherwise nothing wakes the loop
        // until the next event.
        let awake = Instant::now() < self.awake_until || self.animating() || timed;
        let bars = self.bars();
        let outlines = self.outlines();
        let offsets = self.window_offsets();
        let upper_layers = self.upper_layers();
        let (locked, lock_surface) = (self.lock.is_some(), self.lock_surface());
        let background = self.background();
        let scale = output.current_scale().fractional_scale();
        let notice = self.notice_look(scale);
        let screen_size = self.monitor.canvas.screen_size();
        let Some(udev) = self.udev.as_mut() else {
            return;
        };
        if self.redraw_all {
            self.redraw_all = false;
            for screen in &mut udev.screens {
                screen.compositor.reset_buffers();
            }
        }
        let Some(screen) = udev.screens.iter_mut().find(|s| s.crtc == crtc) else {
            return;
        };
        let off = self.screens_off || self.powered_off.contains(output);
        if screen.frame_pending || !udev.session.is_active() || off {
            return;
        }
        let mut elements = match pointer {
            Some(pointer) => (screen.cursors).elements(
                &mut udev.renderer,
                pointer,
                self.cursor,
                &self.client_cursor,
            ),
            None => Vec::new(),
        };
        let cursor = elements.len();
        if let Some(pointer) = pointer.filter(|_| !locked) {
            let icon = self.dnd_icon.as_ref();
            elements.extend(dnd_icon_elements(&mut udev.renderer, icon, pointer, scale));
        }
        if locked {
            elements.extend(lock_elements(&mut udev.renderer, output, lock_surface));
        } else {
            if let Some(look) = notice {
                let notice = self.notice.elements(&mut udev.renderer, look, screen_size);
                elements.extend(notice);
            }
            elements.extend(bar_elements(&mut screen.bar_buffers, &bars, scale));
            elements.extend(desk_elements(
                &mut udev.renderer,
                output,
                &self.space,
                &self.monitor.canvas,
                &mut screen.scene,
                &self.config,
                upper_layers,
                &offsets,
                &outlines,
                self.monitor.fullscreen.as_ref().map(|f| &f.window),
                self.monitor.grid.alpha,
            ));
        }
        let rendered = screen.compositor.render_frame(
            &mut udev.renderer,
            &elements,
            background,
            FrameFlags::DEFAULT,
        );
        let (mut unchanged, mut failed) = (false, false);
        // How it was drawn, for who wants to hear when it is shown.
        let states = (rendered.as_ref().ok()).map(|frame| frame.states.clone());
        screen.frame_pending = match rendered {
            Ok(frame) if !frame.is_empty => match screen.compositor.queue_frame(locked) {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!("Showing the frame failed: {err:?}");
                    failed = true;
                    false
                }
            },
            Ok(_) => {
                unchanged = true;
                false
            }
            Err(err) => {
                tracing::warn!("Drawing the frame failed: {err:?}");
                failed = true;
                false
            }
        };
        let changed = screen.frame_pending;
        let _ = make_copies(
            &mut self.screencopies,
            &mut udev.renderer,
            output,
            &elements,
            cursor,
            background,
            changed,
        );
        // It is not on the screen: the next one must not count as unchanged.
        if failed {
            screen.compositor.reset_buffers();
        }
        // Not shown: tried again after a frame.
        if !screen.frame_pending && (awake || failed) {
            let frame_time = screen.frame_time;
            self.plan_redraw(crtc, frame_time);
        }
        // What is shown already looks like that.
        if locked && unchanged {
            self.lock_shown(output);
        }
        if changed {
            let feedback = self.presentation_feedback(output, states.as_ref());
            if let Some(screen) = self.screen(crtc) {
                screen.feedback = Some(feedback);
            }
        }
        self.send_frames(output);
    }

    fn screen(&mut self, crtc: crtc::Handle) -> Option<&mut Screen> {
        let udev = self.udev.as_mut()?;
        udev.screens.iter_mut().find(|s| s.crtc == crtc)
    }

    /// The last frame is on the screen now: on to the next one.
    fn frame_shown(&mut self, crtc: crtc::Handle, metadata: &Option<DrmEventMetadata>) {
        if let Some(screen) = self.screen(crtc) {
            screen.frame_pending = false;
            // When, as the graphics card says (else now), for videos and games.
            if let Some(mut feedback) = screen.feedback.take() {
                let refresh = Refresh::fixed(screen.frame_time);
                let at = metadata.as_ref().and_then(|m| match m.time {
                    DrmEventTime::Monotonic(at) if !at.is_zero() => Some((at, m.sequence)),
                    _ => None,
                });
                match at {
                    Some((at, sequence)) => {
                        let kind = Kind::Vsync | Kind::HwClock | Kind::HwCompletion;
                        feedback.presented::<_, Monotonic>(at, refresh, sequence as u64, kind);
                    }
                    None => {
                        let now = Clock::<Monotonic>::new().now();
                        feedback.presented(now, refresh, 0, Kind::Vsync);
                    }
                }
            }
            match screen.compositor.frame_submitted() {
                // Drawn while locked.
                Ok(Some(true)) => {
                    let output = screen.output.clone();
                    self.lock_shown(&output);
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!("Frame bookkeeping failed: {err:?}");
                    screen.compositor.reset_buffers();
                }
            }
        }
        self.render_screen(crtc);
    }
}

/// The mode from the config (at its resolution, the refresh rate closest to the wanted one, or
/// the highest), else the monitor's own resolution at the highest refresh rate it offers there.
/// `modes` is never empty (see `connected`).
fn choose_mode(modes: &[DrmMode], wanted: Option<OutputMode>) -> DrmMode {
    let preferred = (modes.iter())
        .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
        .unwrap_or(&modes[0]);
    let size = wanted.map_or(preferred.size(), |w| (w.width as u16, w.height as u16));
    let refresh = |m: &&DrmMode| WlMode::from(**m).refresh;
    let at_size = modes.iter().filter(|m| m.size() == size);
    let best = match wanted.and_then(|w| w.refresh) {
        Some(hz) => at_size.min_by_key(|m| (refresh(m) - (hz * 1000.0).round() as i32).abs()),
        None => at_size.max_by_key(refresh),
    };
    match best {
        Some(mode) => *mode,
        None => {
            tracing::warn!(
                "The monitor has no mode {}x{}, using its own",
                size.0,
                size.1
            );
            choose_mode(modes, None)
        }
    }
}

/// How long a frame is shown at this refresh rate (some monitors say 0 Hz: then 60).
fn frame_time(mode: WlMode) -> Duration {
    let millihertz = if mode.refresh > 0 {
        mode.refresh
    } else {
        FALLBACK_REFRESH
    };
    Duration::from_secs_f64(1000.0 / millihertz as f64)
}

/// Maker (three-letter code), model and serial number from a monitor's EDID: the model from its
/// name field, else its product code; the serial from its serial field, else its serial number.
fn monitor_names(edid: &[u8]) -> Option<(String, String, String)> {
    if edid.len() < 128 || edid[..8] != [0, 255, 255, 255, 255, 255, 255, 0] {
        return None;
    }
    let maker = u16::from_be_bytes([edid[8], edid[9]]);
    let letter = |shift: u16| (b'A' - 1 + ((maker >> shift) & 31) as u8) as char;
    let make: String = [letter(10), letter(5), letter(0)].into_iter().collect();
    let product = u16::from_le_bytes([edid[10], edid[11]]);
    let number = u32::from_le_bytes([edid[12], edid[13], edid[14], edid[15]]);
    // Four 18-byte descriptors; text ones start with 0, 0, 0, their kind, 0. The text ends at a
    // line break; only printable ASCII is kept (some monitors pad with zero bytes, which a
    // Wayland string must not contain).
    let text = |kind: u8| {
        let d = (edid[54..126].chunks(18)).find(|d| d[..3] == [0, 0, 0] && d[3] == kind)?;
        let line = d[5..].iter().take_while(|&&b| b != b'\n' && b != 0);
        let text: String = line
            .filter(|b| (b' '..=b'~').contains(b))
            .map(|&b| b as char)
            .collect();
        Some(text.trim().to_string()).filter(|t| !t.is_empty())
    };
    let model = text(0xFC).unwrap_or_else(|| format!("0x{product:04X}"));
    let serial = (text(0xFF)).or_else(|| (number != 0).then(|| number.to_string()));
    Some((make, model, serial.unwrap_or_else(|| "Unknown".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_say_who_made_them() {
        let mut edid = vec![0u8; 128];
        edid[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        // "ABC": 1, 2, 3 in five bits each.
        edid[8..10].copy_from_slice(&((1u16 << 10) | (2 << 5) | 3).to_be_bytes());
        edid[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
        edid[12..16].copy_from_slice(&42u32.to_le_bytes());
        let names = |e: &[u8]| monitor_names(e).unwrap();
        let unnamed = ("ABC".into(), "0x1234".into(), "42".into());
        assert_eq!(names(&edid), unnamed);
        // A name and a serial in descriptors 2 and 3, ended by a line break and padded.
        let text = |edid: &mut [u8], at: usize, kind: u8, t: &str| {
            edid[at + 3] = kind;
            edid[at + 5..at + 18].copy_from_slice(format!("{t:\x20<13}").as_bytes());
        };
        text(&mut edid, 72, 0xFC, "Screen 27\n");
        text(&mut edid, 90, 0xFF, "XY123\n");
        assert_eq!(
            names(&edid),
            ("ABC".into(), "Screen 27".into(), "XY123".into())
        );
        // Padded with zero bytes, with a stray control byte inside.
        text(&mut edid, 72, 0xFC, "Scr\x07een");
        edid[72 + 5 + 7..72 + 18].fill(0);
        assert_eq!(names(&edid).1, "Screen");
        assert_eq!(monitor_names(&edid[..100]), None);
    }

    #[test]
    fn monitors_without_a_refresh_rate_get_60_hz() {
        let mode = |refresh| WlMode {
            size: (1920, 1080).into(),
            refresh,
        };
        assert_eq!(
            frame_time(mode(144_000)),
            Duration::from_secs_f64(1.0 / 144.0)
        );
        assert_eq!(frame_time(mode(0)), frame_time(mode(60_000)));
    }
}
