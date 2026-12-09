//! wlr-output-management: monitor settings programs (wlr-randr, wdisplays, kanshi, the Dux Shell)
//! see the monitors and change their resolution, scale, orientation and place. A change counts
//! like one more `desk.output` in the config, until the config is loaded again.

use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

use smithay::{
    output::{Mode, Output},
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{
                self, ZwlrOutputConfigurationHeadV1 as ConfigHead,
            },
            zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1 as Configuration},
            zwlr_output_head_v1::{self, ZwlrOutputHeadV1 as Head},
            zwlr_output_manager_v1::{self, ZwlrOutputManagerV1 as Manager},
            zwlr_output_mode_v1::{self, ZwlrOutputModeV1 as ModeObject},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, protocol::wl_output,
        },
    },
    utils::{Logical, Point, Transform},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{
    InfinityDesk,
    config::{OutputMode, OutputSettings},
    state::trusted,
};

/// Version 3: heads and modes can be released.
pub const VERSION: u32 = 3;

/// User data of the global, the manager, heads and modes.
pub struct OutputManagementData;

/// The programs watching the monitors.
#[derive(Default)]
pub struct OutputManagement {
    managers: Vec<Manager>,
    heads: Vec<HeadEntry>,
    /// Counts the changes; a configuration made for an older state is cancelled.
    serial: u32,
    /// A program came: it waits for `done`.
    new_manager: bool,
}

/// A monitor as one program knows it.
struct HeadEntry {
    manager: Manager,
    output: Output,
    head: Head,
    modes: Vec<(ModeObject, Mode)>,
    told: Option<State>,
}

/// What a program was told about a monitor last.
#[derive(PartialEq)]
struct State {
    mode: Option<Mode>,
    position: Point<i32, Logical>,
    transform: Transform,
    scale: f64,
}

impl State {
    fn of(output: &Output) -> Self {
        State {
            mode: output.current_mode(),
            position: output.current_location(),
            transform: output.current_transform(),
            scale: output.current_scale().fractional_scale(),
        }
    }
}

/// A configuration being put together: the monitors in it, each with its settings (`None`:
/// switched off).
pub struct ConfigData {
    manager: Manager,
    serial: u32,
    used: AtomicBool,
    heads: Mutex<Vec<(Head, Option<ConfigHead>)>>,
}

/// The settings asked for one monitor; what is not asked for stays.
#[derive(Default)]
pub struct Wanted(Mutex<WantedSettings>);

#[derive(Default, Clone, Copy)]
struct WantedSettings {
    /// Width, height and refresh rate (mHz, 0: any).
    mode: Option<(i32, i32, i32)>,
    position: Option<(i32, i32)>,
    transform: Option<Transform>,
    scale: Option<f64>,
}

impl GlobalDispatch2<Manager, InfinityDesk> for OutputManagementData {
    fn bind(
        &self,
        state: &mut InfinityDesk,
        _: &DisplayHandle,
        _: &Client,
        manager: New<Manager>,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        let manager = data_init.init(manager, OutputManagementData);
        state.output_management.managers.push(manager);
        state.output_management.new_manager = true;
    }

    fn can_view(&self, client: &Client) -> bool {
        trusted(client)
    }
}

impl Dispatch2<Manager, InfinityDesk> for OutputManagementData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        manager: &Manager,
        request: zwlr_output_manager_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    ConfigData {
                        manager: manager.clone(),
                        serial,
                        used: AtomicBool::new(false),
                        heads: Mutex::new(Vec::new()),
                    },
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                let m = &mut state.output_management;
                m.managers.retain(|m| m != manager);
                m.heads.retain(|h| &h.manager != manager);
                manager.finished();
            }
            _ => {}
        }
    }
}

impl Dispatch2<Head, InfinityDesk> for OutputManagementData {
    fn request(
        &self,
        _: &mut InfinityDesk,
        _: &Client,
        _: &Head,
        _: zwlr_output_head_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, InfinityDesk>,
    ) {
    }
}

impl Dispatch2<Configuration, InfinityDesk> for ConfigData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        configuration: &Configuration,
        request: zwlr_output_configuration_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        use zwlr_output_configuration_v1::{Error, Request};
        let mut heads = self.heads.lock().unwrap();
        let (head, settings) = match request {
            Request::EnableHead { id, head } => (head, Some(data_init.init(id, Wanted::default()))),
            Request::DisableHead { head } => (head, None),
            Request::Apply => return self.finish(state, configuration, &heads, true),
            Request::Test => return self.finish(state, configuration, &heads, false),
            _ => return,
        };
        if heads.iter().any(|(h, _)| h == &head) {
            let error = Error::AlreadyConfiguredHead;
            return configuration.post_error(error, "the monitor is in it already");
        }
        heads.push((head, settings));
    }
}

impl ConfigData {
    /// Tests the configuration, and applies it if `apply`.
    fn finish(
        &self,
        state: &mut InfinityDesk,
        configuration: &Configuration,
        heads: &[(Head, Option<ConfigHead>)],
        apply: bool,
    ) {
        use zwlr_output_configuration_v1::Error;
        if self.used.swap(true, Ordering::Relaxed) {
            return configuration.post_error(Error::AlreadyUsed, "it was used already");
        }
        let m = &state.output_management;
        // Made for an older state (a monitor came or changed meanwhile).
        if self.serial != m.serial {
            return configuration.cancelled();
        }
        let ours = m.heads.iter().filter(|h| h.manager == self.manager);
        if ours
            .into_iter()
            .any(|h| heads.iter().all(|(head, _)| head != &h.head))
        {
            return configuration.post_error(Error::UnconfiguredHead, "a monitor is missing");
        }
        let changes: Option<Vec<(Output, OutputSettings)>> = (heads.iter())
            .map(|(head, wanted)| {
                let output = m.heads.iter().find(|h| &h.head == head)?.output.clone();
                let wanted = *wanted.as_ref()?.data::<Wanted>()?.0.lock().unwrap();
                let settings = state.settings_for(&output, wanted)?;
                Some((output, settings))
            })
            .collect();
        let Some(changes) = changes else {
            return configuration.failed();
        };
        if apply {
            for (output, settings) in changes {
                state.config.set_output(&output.name(), settings);
                state.apply_output(&output);
            }
        }
        configuration.succeeded();
    }
}

impl Dispatch2<ConfigHead, InfinityDesk> for Wanted {
    fn request(
        &self,
        _: &mut InfinityDesk,
        _: &Client,
        head: &ConfigHead,
        request: zwlr_output_configuration_head_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, InfinityDesk>,
    ) {
        use zwlr_output_configuration_head_v1::{Error, Request};
        let mut wanted = self.0.lock().unwrap();
        let already = match request {
            Request::SetMode { mode } => {
                let size = mode.data::<ModeData>().map(|d| d.0);
                let Some(mode) = size else {
                    return head.post_error(Error::InvalidMode, "unknown mode");
                };
                wanted
                    .mode
                    .replace((mode.size.w, mode.size.h, mode.refresh))
                    .is_some()
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                if width <= 0 || height <= 0 || refresh < 0 {
                    return head.post_error(Error::InvalidCustomMode, "invalid mode");
                }
                wanted.mode.replace((width, height, refresh)).is_some()
            }
            Request::SetPosition { x, y } => wanted.position.replace((x, y)).is_some(),
            Request::SetTransform { transform } => {
                let WEnum::Value(transform) = transform else {
                    return head.post_error(Error::InvalidTransform, "unknown transform");
                };
                wanted.transform.replace(from_wl(transform)).is_some()
            }
            Request::SetScale { scale } => {
                if !(scale > 0.0 && scale.is_finite()) {
                    return head.post_error(Error::InvalidScale, "invalid scale");
                }
                wanted
                    .scale
                    .replace(crate::config::fit_scale(scale))
                    .is_some()
            }
            _ => false,
        };
        if already {
            head.post_error(Error::AlreadySet, "set twice");
        }
    }
}

/// User data of a mode: which one it is.
pub struct ModeData(Mode);

impl InfinityDesk {
    /// The settings for `output` with what a program wants; `None` if it cannot have them.
    fn settings_for(&self, output: &Output, wanted: WantedSettings) -> Option<OutputSettings> {
        let current = output.current_mode()?;
        // Without a wanted mode the current one stays (not another refresh rate at its size).
        let (w, h, refresh) =
            (wanted.mode).unwrap_or((current.size.w, current.size.h, current.refresh));
        let fits = |m: &Mode| (m.size.w, m.size.h) == (w, h);
        let fits_refresh = |m: &Mode| refresh == 0 || (m.refresh - refresh).abs() < 1000;
        let mode = output
            .modes()
            .into_iter()
            .find(|m| fits(m) && fits_refresh(m))?;
        let transform = wanted.transform.unwrap_or(output.current_transform());
        // Without own screens (nested, headless) only the scale and the place can change.
        if self.udev.is_none() && (mode != current || transform != output.current_transform()) {
            return None;
        }
        let position = wanted
            .position
            .or(self.config.output(&output.name()).position);
        Some(OutputSettings {
            mode: Some(OutputMode {
                width: w,
                height: h,
                refresh: Some(mode.refresh as f64 / 1000.0),
            }),
            scale: wanted
                .scale
                .unwrap_or(output.current_scale().fractional_scale()),
            transform,
            position,
        })
    }

    /// Tells the programs watching what changed about the monitors; called regularly.
    pub fn update_output_heads(&mut self) {
        let mut m = std::mem::take(&mut self.output_management);
        let outputs: Vec<Output> = self.monitor.outputs().cloned().collect();
        let mut changed = std::mem::take(&mut m.new_manager);
        m.managers.retain(|manager| manager.is_alive());
        m.heads.retain(|h| {
            let stays = h.manager.is_alive() && outputs.contains(&h.output);
            if !stays {
                for (mode, _) in &h.modes {
                    mode.finished();
                }
                h.head.finished();
                changed = true;
            }
            stays
        });
        for manager in &m.managers {
            for output in &outputs {
                let known = |h: &HeadEntry| &h.manager == manager && &h.output == output;
                if !m.heads.iter().any(known)
                    && let Some(entry) = self.new_head(manager, output)
                {
                    m.heads.push(entry);
                }
            }
        }
        for entry in &mut m.heads {
            let now = State::of(&entry.output);
            if entry.told.as_ref() == Some(&now) {
                continue;
            }
            if let Some(mode) = (entry.modes.iter()).find(|(_, m)| Some(*m) == now.mode) {
                entry.head.current_mode(&mode.0);
            }
            entry.head.position(now.position.x, now.position.y);
            entry
                .head
                .transform(wl_output::Transform::from(now.transform));
            entry.head.scale(now.scale);
            entry.told = Some(now);
            changed = true;
        }
        if changed {
            m.serial = m.serial.wrapping_add(1);
            for manager in &m.managers {
                manager.done(m.serial);
            }
        }
        self.output_management = m;
    }

    /// Introduces a monitor to a program; its place and the like follow in `update_output_heads`.
    fn new_head(&self, manager: &Manager, output: &Output) -> Option<HeadEntry> {
        let dh = &self.display_handle;
        let client = manager.client()?;
        let version = manager.version();
        let head =
            (client.create_resource::<Head, _, Self>(dh, version, OutputManagementData)).ok()?;
        manager.head(&head);
        head.name(output.name());
        head.description(output.description());
        let physical = output.physical_properties();
        head.physical_size(physical.size.w, physical.size.h);
        if version >= 2 {
            head.make(physical.make);
            head.model(physical.model);
            head.serial_number(physical.serial_number);
        }
        let preferred = output.preferred_mode();
        let modes = (output.modes().into_iter())
            .filter_map(|mode| {
                let data = ModeData(mode);
                let object = client.create_resource::<ModeObject, _, Self>(dh, version, data);
                let object = object.ok()?;
                head.mode(&object);
                object.size(mode.size.w, mode.size.h);
                object.refresh(mode.refresh);
                if Some(mode) == preferred {
                    object.preferred();
                }
                Some((object, mode))
            })
            .collect();
        head.enabled(1);
        Some(HeadEntry {
            manager: manager.clone(),
            output: output.clone(),
            head,
            modes,
            told: None,
        })
    }
}

impl Dispatch2<ModeObject, InfinityDesk> for ModeData {
    fn request(
        &self,
        _: &mut InfinityDesk,
        _: &Client,
        _: &ModeObject,
        _: zwlr_output_mode_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, InfinityDesk>,
    ) {
    }
}

fn from_wl(transform: wl_output::Transform) -> Transform {
    use wl_output::Transform as T;
    match transform {
        T::_90 => Transform::_90,
        T::_180 => Transform::_180,
        T::_270 => Transform::_270,
        T::Flipped => Transform::Flipped,
        T::Flipped90 => Transform::Flipped90,
        T::Flipped180 => Transform::Flipped180,
        T::Flipped270 => Transform::Flipped270,
        _ => Transform::Normal,
    }
}
