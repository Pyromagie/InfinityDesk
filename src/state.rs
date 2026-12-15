use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsString,
    sync::Arc,
    time::{Duration, Instant},
};

/// How often the config file is checked for changes.
const CONFIG_CHECK: Duration = Duration::from_secs(1);
/// How long the "unlocked" pulse lasts.
const PULSE_TIME: Duration = Duration::from_millis(350);
/// How far the pulse grows outward (in pixels).
const PULSE_GROW: f64 = 16.0;
/// While quitting waits for Enter (after Mod+Shift+E), a red frame of that width runs around the screen.
const QUIT_FRAME: i32 = 8;
const QUIT_COLOR: [f32; 4] = [0.85, 0.15, 0.15, 1.0];
/// Window borders can be grabbed this far outside a window (screen pixels) ...
const BORDER_OUTSIDE: f64 = 10.0;
/// ... and this far inside it.
const BORDER_INSIDE: f64 = 5.0;

use crate::{
    arrange::FreeSlots,
    canvas::ease_out,
    cluster::{Clusters, Rect},
    config::Config,
    grabs::ResizeGlide,
    handlers::{
        Gamma, GammaData, Lock, OutputManagement, OutputManagementData, OutputPowerData,
        asked_fullscreen,
        window_list::{self, WindowList, WindowListData},
    },
    monitor::Monitors,
    navigate::Dir,
    render::{OUTLINE_WIDTH, Outline},
    resize::{self, Edge, Follow},
    xwayland::XDisplay,
};
use smithay::{
    backend::{input::TouchSlot, renderer::element::RenderElementStates},
    desktop::{
        LayerSurface, PopupManager, Space, Window, WindowSurfaceType, layer_map_for_output,
        space::SpaceElement,
        utils::{
            OutputPresentationFeedback, send_frames_surface_tree,
            surface_presentation_feedback_flags_from_states,
            take_presentation_feedback_surface_tree, under_from_surface_tree,
        },
    },
    input::{
        Seat, SeatState,
        pointer::{CursorIcon, CursorImageStatus},
    },
    output::{Output, Scale, WeakOutput},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
        wayland_protocols_wlr::{
            foreign_toplevel::v1::server::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1,
            gamma_control::v1::server::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
            output_management::v1::server::zwlr_output_manager_v1::ZwlrOutputManagerV1,
            output_power_management::v1::server::{
                zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
                zwlr_output_power_v1::ZwlrOutputPowerV1,
            },
            screencopy::v1::server::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
        },
        wayland_server::{
            Client, Display, DisplayHandle, Resource, backend::ClientData,
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        alpha_modifier::AlphaModifierState,
        commit_timing::CommitTimingManagerState,
        compositor::{CompositorClientState, CompositorState},
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::DmabufState,
        fifo::FifoManagerState,
        fractional_scale::FractionalScaleManagerState,
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        input_method::InputMethodManagerState,
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        security_context::SecurityContextState,
        selection::{
            data_device::DataDeviceState, ext_data_control,
            primary_selection::PrimarySelectionState, wlr_data_control,
        },
        session_lock::SessionLockManagerState,
        shell::{
            wlr_layer::{Layer, WlrLayerShellState},
            xdg::{XdgShellState, decoration::XdgDecorationState},
        },
        shm::ShmState,
        single_pixel_buffer::SinglePixelBufferState,
        socket::ListeningSocketSource,
        tablet_manager::TabletManagerState,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::XdgActivationState,
        xdg_foreign::XdgForeignState,
    },
};

/// How often windows out of sight may draw (like niri: a little less than a second).
pub const UNSEEN_FRAMES: Duration = Duration::from_millis(995);

/// The complete compositor state.
pub struct InfinityDesk {
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    /// Where X11 programs show up (`None`: nowhere, xwayland-satellite is missing).
    pub xdisplay: Option<XDisplay>,
    pub display_handle: DisplayHandle,
    pub loop_signal: LoopSignal,
    pub loop_handle: LoopHandle<'static, InfinityDesk>,

    /// The monitors, each with its view of the canvas; the current one.
    pub monitor: Monitors,
    /// All windows and outputs in canvas coordinates. The outputs sit where their viewports are.
    pub space: Space<Window>,
    pub popups: PopupManager,
    /// Windows that have not committed a buffer yet and are therefore not placed yet.
    pub unplaced: Vec<Window>,
    /// Of those, the drawn ones waiting for the placement menu, in order: the first one asks
    /// on which side of the active window it goes (see `asks_placement`).
    pub asking: Vec<Window>,
    /// The side whose arrow is under the pointer in the placement menu.
    pub ask_hover: Option<Dir>,
    /// Which windows belong to which cluster.
    pub clusters: Clusters<Window>,
    pub config: Config,
    /// Window(s) held to pull them out of their cluster, with the press time. They pulse when unlocked.
    pub pulse: Option<(Vec<Window>, Instant)>,
    /// Marked windows (Mod+Shift+click); they are pulled out of their cluster together.
    pub selected: Vec<Window>,
    /// Windows whose size is being changed, with their target rectangle (see `place_resized`).
    pub resizing: HashMap<Window, Resizing>,
    /// Windows gliding to a place a command put them: how far away they were shown, and since
    /// when (see `glide_window`).
    pub window_glides: HashMap<Window, (Point<f64, Logical>, Instant)>,
    /// A resize gliding to its end (`glide_resize`).
    pub resize_glide: Option<ResizeGlide>,
    /// The selection box being dragged open, in canvas coordinates.
    pub selection_box: Option<Rectangle<i32, Logical>>,
    /// Edges of the window being resized that move when resizing at the border under the pointer
    /// (or while resizing); they light up. Neighbors moving along do not.
    pub resize_hint: Vec<(Window, [Follow; 2])>,
    /// Pointer image InfinityDesk shows itself (resize arrows at window borders); `Default`
    /// leaves it to the app under the pointer.
    pub cursor: CursorIcon,
    /// Where the pointer is on the screen. Kept apart from its canvas position, which changes
    /// whenever the view moves underneath it.
    pub pointer_screen: Point<f64, Logical>,
    /// What was under the pointer when it last moved (see `step_animations`).
    pub pointer_under: Option<(WlSurface, Point<f64, Logical>)>,
    /// Keys held whose press was a shortcut: their release does not go to the program either.
    pub suppressed_keys: Vec<smithay::input::keyboard::Keycode>,
    /// What a program drags along (see `render::dnd_icon_elements`).
    pub dnd_icon: Option<(WlSurface, Point<i32, Logical>)>,
    /// Mod+Shift+E was pressed: Enter quits, any other key stays.
    pub quit_asked: bool,
    /// The message in the middle of the screen while quitting waits for Enter.
    pub notice: crate::notice::Notice,
    /// Until when screens are looked at after every frame (see `wake`).
    pub awake_until: Instant,
    /// A bar or the lock a button was pressed on, with where it is on the screen: it keeps the
    /// pointer while the button is held (see `pointer_moved`).
    pub held_unzoomed: Option<(WlSurface, Point<f64, Logical>)>,
    /// The program a pen touches (tip down): it keeps the pen until the tip lifts, like a mouse
    /// button held (with its place on the canvas).
    pub pen_held: Option<(WlSurface, Point<f64, Logical>)>,
    /// The finger panning the view (on the empty canvas), and the spot of the canvas it holds.
    pub touch_pan: Option<(TouchSlot, Point<f64, Logical>)>,
    /// The fingers on programs, with their last place on the canvas (see `touch_cancel`).
    pub fingers: Vec<(TouchSlot, Point<f64, Logical>)>,
    /// The pointer image the app under the pointer asks for.
    pub client_cursor: CursorImageStatus,
    /// The screen, GPU and input devices when running standalone (`None`: nested).
    pub udev: Option<crate::udev::Udev>,
    /// Without a screen, for tests (`headless.rs`).
    pub headless: bool,
    /// The next frame is drawn whole (after the config changed: e.g. other corners).
    pub redraw_all: bool,
    /// What happened since the last turn of the event loop, for scripts (see `script.rs`).
    pub events: Vec<crate::script::Event>,
    /// The programs watching events (`infinitydesk msg events`).
    pub event_streams: Vec<std::os::unix::net::UnixStream>,
    /// Slots of the last applied template that new windows fill.
    pub free_slots: Option<FreeSlots>,
    /// The window being worked in (it keeps this while a launcher has the keyboard). New windows
    /// dock next to it; clicking empty space clears it.
    pub active: Option<Window>,
    /// Windows in the order they were last active, the most recent first (Alt+Tab).
    pub recent: Vec<Window>,
    /// While Alt+Tab is held: the position in `recent` of the window shown now.
    pub switching: Option<usize>,
    /// The bar or menu that got the keyboard by a click (see `focus.rs`).
    pub layer_focus: Option<WlSurface>,
    /// The screen is locked.
    pub lock: Option<Lock>,
    /// The screens are switched off until the next input (see `idle.rs`).
    pub screens_off: bool,
    /// Monitors switched off by a program (`output_power`), and the programs switching them.
    pub powered_off: Vec<Output>,
    pub output_powers: Vec<(ZwlrOutputPowerV1, Output)>,
    /// Programs that see and change the monitor settings.
    pub output_management: OutputManagement,
    /// Night lights setting the color curve of a monitor.
    pub gamma: Vec<Gamma>,
    /// Screenshots waiting for their monitor to be drawn.
    pub screencopies: Vec<crate::screencopy::Copy>,
    /// What bars and docks know about the windows.
    pub window_list: WindowList,
    /// Surfaces that ask to stay awake while they can be seen.
    pub idle_inhibitors: Vec<WlSurface>,
    /// The touchpad gesture in progress.
    pub gesture: Option<crate::input::Gesture>,

    // Smithay protocol state
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<InfinityDesk>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: ext_data_control::DataControlState,
    pub wlr_data_control_state: wlr_data_control::DataControlState,
    /// Lets clients scale their buffers (wallpaper tools like awww need it, video players use it).
    pub viewporter_state: ViewporterState,
    /// Tells apps the screen's scale (e.g. 1.5), so they draw crisp at it.
    pub fractional_scale_state: FractionalScaleManagerState,
    /// Lets a program lock the screen.
    pub session_lock_state: SessionLockManagerState,
    /// The layout of the program that typed last, while it is in use (see `use_keymap`).
    pub typing_keymap: Option<smithay::input::keyboard::KeymapFileId>,
    /// Where the key being handled comes from: the real keyboard or a program that types.
    pub key_source: smithay::input::keyboard::KeyboardSource,
    /// The keyboard layouts and the active one, as scripts were told last.
    pub keyboard_layout: Option<(Vec<String>, usize)>,
    /// Windows that want attention (asked for the focus without being allowed to).
    pub urgent: Vec<Window>,
    /// Programs asking for all keys.
    pub shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    /// Programs hand on the focus.
    pub activation_state: XdgActivationState,
    /// Programs learn when their frame was on the screen (videos, games: steadier pictures).
    pub presentation_state: PresentationState,
    /// A window of one program names a window of another as its parent (file dialogs of portals).
    pub xdg_foreign_state: XdgForeignState,
    /// Tells programs when nobody is there.
    pub idle_notifier: IdleNotifierState<Self>,
    /// Lets apps leave out their titlebar (see `titlebars` in the config).
    pub decoration_state: XdgDecorationState,
    /// Apps hand over GPU buffers directly (standalone only; offered by `udev`).
    pub dmabuf_state: DmabufState,
    pub seat: Seat<Self>,
}

impl InfinityDesk {
    pub fn new(event_loop: &mut EventLoop<'static, Self>, display: Display<Self>) -> Self {
        let dh = display.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let layer_shell_state = WlrLayerShellState::new_with_filter::<Self, _>(&dh, trusted);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let primary = Some(&primary_selection_state);
        let data_control_state =
            ext_data_control::DataControlState::new::<Self, _>(&dh, primary, trusted);
        let wlr_data_control_state =
            wlr_data_control::DataControlState::new::<Self, _>(&dh, primary, trusted);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        let fractional_scale_state = FractionalScaleManagerState::new::<Self>(&dh);
        let decoration_state = XdgDecorationState::new::<Self>(&dh);
        dh.create_global::<Self, ZwlrForeignToplevelManagerV1, _>(
            window_list::VERSION,
            WindowListData,
        );
        SecurityContextState::new::<Self, _>(&dh, trusted);
        dh.create_global::<Self, ZwlrScreencopyManagerV1, _>(
            crate::screencopy::VERSION,
            crate::screencopy::ScreencopyData,
        );
        dh.create_global::<Self, ZwlrGammaControlManagerV1, _>(1, GammaData);
        dh.create_global::<Self, ZwlrOutputPowerManagerV1, _>(1, OutputPowerData);
        dh.create_global::<Self, ZwlrOutputManagerV1, _>(
            crate::handlers::OUTPUT_MANAGEMENT_VERSION,
            OutputManagementData,
        );
        let activation_state = XdgActivationState::new::<Self>(&dh);
        let monotonic = libc::CLOCK_MONOTONIC as u32;
        let presentation_state = PresentationState::new::<Self>(&dh, monotonic);
        let xdg_foreign_state = XdgForeignState::new::<Self>(&dh);
        let shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<Self>(&dh);
        // Games and 3D programs: plain pointer movement, and holding the pointer.
        RelativePointerManagerState::new::<Self>(&dh);
        PointerConstraintsState::new::<Self>(&dh);
        VirtualKeyboardManagerState::new::<Self, _>(&dh, trusted);
        // Input methods (fcitx5, ibus) for the text fields of programs; an input method gets all
        // keys, so not from a sandbox.
        TextInputManagerState::new::<Self>(&dh);
        InputMethodManagerState::new::<Self, _>(&dh, trusted);
        // Programs pick the pointer image by name, e.g. the hand over a link.
        CursorShapeManagerState::new::<Self>(&dh);
        // Graphics tablets: pens with pressure and tilt (see tablet.rs).
        TabletManagerState::new::<Self>(&dh);
        // Pictures that wait for the one before (Vulkan games with vsync) or for a time (video
        // players), see pacing.rs; one-color pictures without memory (GTK 4); how much of a
        // picture shines through; what a picture shows (game, video).
        FifoManagerState::new::<Self>(&dh);
        CommitTimingManagerState::new::<Self>(&dh);
        SinglePixelBufferState::new::<Self>(&dh);
        AlphaModifierState::new::<Self>(&dh);
        ContentTypeState::new::<Self>(&dh);
        let idle_notifier = IdleNotifierState::new(&dh, event_loop.handle());
        IdleInhibitManagerState::new::<Self>(&dh);
        let session_lock_state = SessionLockManagerState::new::<Self, _>(&dh, trusted);

        let config = Config::load();
        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "seat0");
        let k = &config.keyboard;
        let xkb = k.xkb.with_system_default();
        tracing::info!("Keyboard layout: {:?} {:?}", xkb.layout, xkb.variant);
        if let Err(err) = seat.add_keyboard(xkb.to_smithay(), k.repeat_delay, k.repeat_rate) {
            // E.g. a layout name that does not exist.
            tracing::warn!("Keyboard layout from the config failed ({err:?}), using the default");
            (seat.add_keyboard(Default::default(), k.repeat_delay, k.repeat_rate))
                .expect("the default keyboard layout must work");
        }
        seat.add_pointer();
        seat.add_touch();

        let socket_name = Self::init_wayland_listener(display, event_loop);

        // Changes to the config file are picked up while running.
        let mut stamp = config.stamp();
        let timer = Timer::from_duration(CONFIG_CHECK);
        (event_loop.handle())
            .insert_source(timer, move |_, _, state| {
                let now = state.config.stamp();
                if now != stamp {
                    stamp = now;
                    state.reload_config();
                }
                TimeoutAction::ToDuration(CONFIG_CHECK)
            })
            .expect("failed to set up the config check");

        Self {
            start_time: std::time::Instant::now(),
            socket_name,
            xdisplay: None,
            display_handle: dh,
            loop_signal: event_loop.get_signal(),
            loop_handle: event_loop.handle(),
            monitor: Monitors::new(config.canvas_size.into()),
            space: Space::default(),
            popups: PopupManager::default(),
            unplaced: Vec::new(),
            asking: Vec::new(),
            ask_hover: None,
            clusters: Clusters::default(),
            config,
            pulse: None,
            selected: Vec::new(),
            selection_box: None,
            resize_hint: Vec::new(),
            cursor: CursorIcon::Default,
            pointer_screen: (0.0, 0.0).into(),
            pointer_under: None,
            suppressed_keys: Vec::new(),
            dnd_icon: None,
            quit_asked: false,
            notice: Default::default(),
            awake_until: Instant::now(),
            held_unzoomed: None,
            pen_held: None,
            touch_pan: None,
            fingers: Vec::new(),
            client_cursor: CursorImageStatus::default_named(),
            udev: None,
            headless: false,
            redraw_all: false,
            events: Vec::new(),
            event_streams: Vec::new(),
            free_slots: None,
            active: None,
            recent: Vec::new(),
            switching: None,
            layer_focus: None,
            lock: None,
            screens_off: false,
            window_list: WindowList::default(),
            screencopies: Vec::new(),
            gamma: Vec::new(),
            output_management: OutputManagement::default(),
            powered_off: Vec::new(),
            output_powers: Vec::new(),
            idle_inhibitors: Vec::new(),
            gesture: None,
            resizing: HashMap::new(),
            window_glides: HashMap::new(),
            resize_glide: None,
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            data_control_state,
            wlr_data_control_state,
            viewporter_state,
            fractional_scale_state,
            decoration_state,
            session_lock_state,
            idle_notifier,
            activation_state,
            presentation_state,
            xdg_foreign_state,
            shortcuts_inhibit_state,
            typing_keymap: None,
            urgent: Vec::new(),
            keyboard_layout: None,
            key_source: smithay::input::keyboard::KeyboardSource::MAIN,
            dmabuf_state: DmabufState::new(),
            seat,
        }
    }

    /// Opens the Wayland socket that clients connect to.
    fn init_wayland_listener(display: Display<Self>, event_loop: &mut EventLoop<Self>) -> OsString {
        let listening_socket = ListeningSocketSource::new_auto().unwrap();
        let socket_name = listening_socket.socket_name().to_os_string();
        let handle = event_loop.handle();

        handle
            .insert_source(listening_socket, |client_stream, _, state| {
                let client = Arc::new(ClientState::default());
                if let Err(err) = state.display_handle.insert_client(client_stream, client) {
                    tracing::warn!("A program could not connect: {err}");
                }
            })
            .expect("failed to register the Wayland socket");

        handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    // Safety: the display is never dropped while the source is alive.
                    unsafe {
                        display.get_mut().dispatch_clients(state).unwrap();
                    }
                    state.wake();
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        socket_name
    }

    /// The config file changed: its settings take effect right away. With an error in it, the
    /// previous settings stay.
    pub fn reload_config(&mut self) {
        let Some(path) = Config::path() else {
            return;
        };
        self.wake();
        match Config::read(&path) {
            Ok(config) => self.apply_config(config),
            Err(err) => {
                tracing::warn!("Error in the config, keeping the settings:\n{err}");
                self.config_error(err);
            }
        }
    }

    fn apply_config(&mut self, mut config: Config) {
        let keyboard = self.seat.get_keyboard().unwrap();
        let k = &mut config.keyboard;
        if k.xkb != self.config.keyboard.xkb
            && let Err(err) =
                keyboard.set_xkb_config(self, k.xkb.with_system_default().to_smithay())
        {
            tracing::warn!("Keyboard layout from the config failed ({err:?}), keeping the old one");
            k.xkb = self.config.keyboard.xkb.clone();
        } else if k.xkb != self.config.keyboard.xkb {
            // The layout of the config is in use now, not the one of a program that typed.
            self.typing_keymap = None;
        }
        keyboard.change_repeat_info(k.repeat_rate, k.repeat_delay);
        if config.canvas_size != self.config.canvas_size {
            for monitor in &mut self.monitor.list {
                monitor.canvas.set_size(config.canvas_size.into());
            }
            self.fit_clusters_into_canvas();
            for i in 0..self.monitor.list.len() {
                self.on_monitor(i, |state| state.fit_fullscreen());
            }
        }
        if let Some(udev) = &mut self.udev
            && (config.touchpad != self.config.touchpad || config.mouse != self.config.mouse)
        {
            udev.set_up_devices(&config);
        }
        if let Some(udev) = &mut self.udev
            && (config.cursor_theme != self.config.cursor_theme
                || config.cursor_size != self.config.cursor_size)
        {
            udev.set_cursor_theme(&config);
        }
        let old = std::mem::replace(&mut self.config, config);
        self.check_keyboard_layout();
        self.redraw_all = true;
        self.emit("config.reloaded", &[], None);
        let outputs: Vec<Output> = self.monitor.outputs().cloned().collect();
        for output in outputs {
            let new = self.config.output(&output.name());
            if old.output(&output.name()) == new {
                continue;
            }
            self.apply_output(&output);
        }
    }

    /// Applies the settings of the config to a monitor.
    pub fn apply_output(&mut self, output: &Output) {
        let new = self.config.output(&output.name());
        match &mut self.udev {
            Some(udev) => udev.apply_output_settings(output, &new, &self.config),
            // Nested, only the scale: the host decides size and orientation.
            None => {
                output.change_current_state(None, None, Some(Scale::Fractional(new.scale)), None)
            }
        }
        self.output_changed(output);
    }

    /// Moves clusters that lie (partly) outside the canvas back in, each as a whole.
    fn fit_clusters_into_canvas(&mut self) {
        for (geos, bbox) in self.all_clusters() {
            let shift = self.monitor.canvas.clamp_window_loc(bbox.loc, bbox.size) - bbox.loc;
            self.shift_windows(geos, shift);
        }
    }

    /// Every cluster: its windows with their places, and its bounding box.
    pub fn all_clusters(&self) -> Vec<(Vec<(Window, Rect)>, Rect)> {
        let mut done: Vec<Window> = Vec::new();
        let mut clusters = Vec::new();
        for window in self.space.elements() {
            if done.contains(window) {
                continue;
            }
            let members = self.clusters.members(window);
            let geos: Vec<(Window, Rect)> = (members.iter())
                .filter_map(|w| Some((w.clone(), self.space.element_geometry(w)?)))
                .collect();
            if let Some(bbox) = geos.iter().map(|(_, g)| *g).reduce(|a, b| a.merge(b)) {
                clusters.push((geos, bbox));
            }
            done.extend(members);
        }
        clusters
    }

    /// Moves windows from the places given by `shift` (also where they are about to be resized).
    pub fn shift_windows(&mut self, geos: Vec<(Window, Rect)>, shift: Point<i32, Logical>) {
        if shift == Point::default() {
            return;
        }
        for (w, geo) in geos {
            if let Some(r) = self.resizing.get_mut(&w) {
                r.rect.loc += shift;
            }
            self.glide_window(&w, geo.loc + shift);
        }
    }

    /// Just before a frame goes to `output`: what is seen there wants to hear when it is on the
    /// screen (presentation-time). `states`: how the frame was drawn (`None`: not drawn).
    pub fn presentation_feedback(
        &self,
        output: &Output,
        states: Option<&RenderElementStates>,
    ) -> OutputPresentationFeedback {
        let mut feedback = OutputPresentationFeedback::new(output);
        let Some(i) = self.monitor.position(output) else {
            return feedback;
        };
        let here = |_: &WlSurface, _: &_| Some(output.clone());
        let kind = |surface: &WlSurface, _: &_| {
            states.map_or(Kind::empty(), |states| {
                surface_presentation_feedback_flags_from_states(surface, None, states)
            })
        };
        let monitor = &self.monitor.list[i];
        if self.lock.is_some() {
            if let Some(lock) = &monitor.lock_surface {
                take_presentation_feedback_surface_tree(
                    lock.wl_surface(),
                    &mut feedback,
                    here,
                    kind,
                );
            }
            return feedback;
        }
        let view = monitor.canvas.viewport();
        for window in self.space.elements() {
            let bbox = self.space.element_bbox(window).map(|r| r.to_f64());
            if bbox.is_some_and(|b| view.overlaps(b)) && self.monitor_of(window) == i {
                window.take_presentation_feedback(&mut feedback, here, kind);
            }
        }
        for layer in layer_map_for_output(output).layers() {
            layer.take_presentation_feedback(&mut feedback, here, kind);
        }
        feedback
    }

    /// After a frame: tells apps they may draw their next one, and tidies up.
    pub fn send_frames(&mut self, output: &Output) {
        let time = self.start_time.elapsed();
        let lock_surface = (self.monitor.position(output))
            .and_then(|i| self.monitor.list[i].lock_surface.as_ref());
        if let Some(surface) = lock_surface.filter(|s| s.alive()) {
            let throttle = Some(Duration::ZERO);
            send_frames_surface_tree(surface.wl_surface(), output, time, throttle, |_, _| {
                Some(output.clone())
            });
        }
        // Each window draws at the pace (and scale) of its own monitor.
        let several = self.monitor.list.len() > 1;
        let viewport =
            (self.monitor.position(output)).map(|i| self.monitor.list[i].canvas.viewport());
        let mut drawn = Vec::new();
        for window in self.space.elements() {
            // Programs learn which monitors show their window (wl_surface.enter and leave), by
            // what each really shows: zoomed out, more than its own size.
            let bbox = self.space.element_bbox(window);
            let view = viewport.map(|v| v.to_i32_round());
            let overlap = (view.zip(bbox)).and_then(|(v, b)| {
                let overlap = v.intersection(b)?;
                Some(Rectangle::new(overlap.loc - b.loc, overlap.size))
            });
            tell_shown(window, output, overlap);
            if several {
                if self.monitor.list[self.monitor_of(window)].output.as_ref() != Some(output) {
                    continue;
                }
                self.update_scale(window);
            }
            // Out of sight (also behind the screen lock) only about once a second, so videos and
            // animations there do not keep drawing.
            let bbox = self.space.element_bbox(window).map(|r| r.to_f64());
            let seen = self.lock.is_none()
                && viewport
                    .zip(bbox)
                    .is_some_and(|(view, bbox)| view.overlaps(bbox));
            window.send_frame(output, time, Some(UNSEEN_FRAMES), |_, _| {
                seen.then(|| output.clone())
            });
            drawn.push((window.clone(), seen));
        }
        for layer in layer_map_for_output(output).layers() {
            layer.send_frame(output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
        // A pointer the program drew, and the icon of a drag: animated ones go on.
        let pointer = match &self.client_cursor {
            CursorImageStatus::Surface(surface) => Some(surface),
            _ => None,
        };
        for surface in pointer
            .into_iter()
            .chain(self.dnd_icon.as_ref().map(|(s, _)| s))
        {
            send_frames_surface_tree(surface, output, time, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
        self.release_fifo(output, time, &drawn);
        self.space.refresh();
        self.popups.cleanup();
        // The space knows no outputs (we tell windows ourselves), so it does not tidy them.
        output.cleanup();
    }

    /// Places a new window once its size is known (on its first buffer commit).
    pub fn place_if_pending(&mut self, surface: &WlSurface) {
        let Some(window) = (self.unplaced.iter())
            .find(|w| w.toplevel().unwrap().wl_surface() == surface)
            .cloned()
        else {
            return;
        };
        let Some(size) = new_size(&window).filter(|_| !self.asking.contains(&window)) else {
            return;
        };
        // A free template slot was reserved for it when it was configured the first time,
        // otherwise it docks next to the active window (asking first on which side, if it asks),
        // or (with no room there) stands alone: dialogs and windows that should not dock (window
        // rules) in the middle of the screen, other windows in its left half.
        let rules = self.rules(window.toplevel().unwrap());
        let slot = self.resizing.get(&window).map(|r| r.rect);
        if slot.is_none() && self.asks_placement(&window, &rules) {
            self.asking.push(window);
            return;
        }
        let spot = (rules.dock).then(|| self.spot_next_to_active(&window, size));
        self.open_window(window, size, slot.or(spot.flatten()));
    }

    /// Shows a new window of `size`: at `docked` (docking to the windows around it), else
    /// standing alone (see `place_if_pending`).
    pub fn open_window(&mut self, window: Window, size: Size<i32, Logical>, docked: Option<Rect>) {
        self.unplaced.retain(|w| w != &window);
        let rules = self.rules(window.toplevel().unwrap());
        let docked = match docked {
            Some(rect) => {
                self.space.map_element(window.clone(), rect.loc, false);
                if rect.size != size {
                    self.resize_to(&window, rect, None);
                }
                Some(rect)
            }
            None => {
                let loc = match window.toplevel().unwrap().parent() {
                    None if rules.dock => self.free_slot().loc,
                    _ => self.monitor.canvas.centered_in_viewport(size),
                };
                self.space.map_element(window.clone(), loc, false);
                None
            }
        };
        // Opened first, so scripts and bars know the window before it docks or gets the focus.
        self.emit("window.open", &[&window], None);
        // While a window is fullscreen (a game), only its own dialogs come in front; others wait
        // behind it and want attention.
        let fullscreen = self.fullscreen_window().cloned();
        let parent = window.toplevel().unwrap().parent();
        let own = |f: &Window| {
            let surface = f.toplevel().unwrap().wl_surface();
            parent.is_some_and(|p| p.id().same_client_as(&surface.id()))
        };
        let behind = fullscreen.filter(|f| !own(f));
        if let Some(rect) = docked {
            self.dock_into_slot(&window, rect);
            self.place_resized(&window, false);
            // Docked off the screen: the view follows. The pointer stays put on the screen.
            if behind.is_none() {
                self.reveal(rect);
            }
        }
        if let Some(fullscreen) = behind {
            self.space.raise_element(&fullscreen, true);
            self.urgent.push(window.clone());
            self.emit("window.urgent", &[&window], Some(true));
            return;
        }
        self.focus_window(&window);
        // Leaving fullscreen, it is back at the place it got above.
        if rules.open_fullscreen || asked_fullscreen(&window) {
            self.start_fullscreen(&window);
        }
    }

    /// Raises the window with its cluster and gives it keyboard focus.
    pub fn focus_window(&mut self, window: &Window) {
        let changed = self.active.as_ref() != Some(window);
        self.active = Some(window.clone());
        if changed {
            self.emit("window.focus", &[window], None);
        }
        if let Some(i) = self.urgent.iter().position(|w| w == window) {
            self.urgent.remove(i);
            self.emit("window.urgent", &[window], Some(false));
        }
        // While switching with Alt+Tab, the order is kept until the choice is made. Another
        // window chosen meanwhile (a click) is the choice.
        if (self.switching).is_some_and(|i| self.recent.get(i) != Some(window)) {
            self.switching = None;
        }
        if self.switching.is_none() {
            self.recent.retain(|w| w != window);
            self.recent.insert(0, window.clone());
        }
        self.raise_cluster(window);
        self.layer_focus = None;
        self.refocus();
        // Tell all windows whether they are active now.
        self.space.elements().for_each(|w| {
            w.toplevel().unwrap().send_pending_configure();
        });
    }

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        (self.space.elements().chain(&self.unplaced))
            .find(|w| w.toplevel().unwrap().wl_surface() == surface)
            .cloned()
    }

    /// Raises a window together with its whole cluster.
    pub fn raise_cluster(&mut self, window: &Window) {
        for w in self.clusters.members(window) {
            if &w != window {
                self.space.raise_element(&w, false);
            }
        }
        self.space.raise_element(window, true);
    }

    /// The message in the middle of the screen (shown at `scale`), if there is one: after
    /// Mod+Shift+E, with the red of its frame.
    pub fn notice_look(&self, scale: f64) -> Option<crate::notice::Look> {
        let asked = self.quit_asked;
        let (background, radius) = (self.config.background, self.config.corner_radius);
        asked.then_some((
            "Press Enter to quit InfinityDesk, any other key to stay",
            scale,
            background,
            QUIT_COLOR,
            radius,
        ))
    }

    /// Frames to draw, front to back: the red one around the screen after Mod+Shift+E, selected
    /// windows (blue), the active window, the selection box and the "unlocked" pulse. A
    /// fullscreen window hides all but the first.
    pub fn outlines(&mut self) -> Vec<Outline> {
        let asked = self.quit_asked;
        let mut outlines: Vec<Outline> = (asked.then(|| Outline {
            rect: Rectangle::from_size(self.monitor.canvas.screen_size()),
            grow: -QUIT_FRAME,
            width: QUIT_FRAME,
            radius: 0.0,
            color: QUIT_COLOR,
            window: None,
            arrow: None,
        }))
        .into_iter()
        .collect();
        if self.monitor.fullscreen.is_some() {
            return outlines;
        }
        outlines.extend(self.place_menu_outlines());
        let accent = self.config.accent;
        let radius = self.config.corner_radius as f64 * self.monitor.canvas.zoom();
        // Where a window is drawn (gliding ones on their way), on the screen.
        let shown = |w: &Window| {
            let geo = self.space.element_geometry(w)?;
            let offset = self.window_offset(w).to_i32_round();
            Some(self.screen_rect(Rectangle::new(geo.loc + offset, geo.size)))
        };
        let frame = |w: &Window, width, color| {
            Some(Outline {
                rect: shown(w)?,
                grow: 0,
                width,
                radius,
                color,
                window: Some(w.clone()),
                arrow: None,
            })
        };
        // Marks are drawn over all windows: zoomed far out the gap is thinner than the frame, and a
        // neighbor in front would hide that side of it.
        outlines.extend(
            (self.selected.iter())
                .filter_map(|w| frame(w, OUTLINE_WIDTH, accent))
                .map(|o| Outline { window: None, ..o }),
        );
        if let Some(w) = &self.active
            && self.config.border > 0
        {
            outlines.extend(frame(w, self.config.border, self.config.border_color));
        }
        if let Some(rect) = self.selection_box {
            outlines.push(Outline {
                rect: self.screen_rect(rect),
                grow: -OUTLINE_WIDTH,
                width: OUTLINE_WIDTH,
                radius: 0.0,
                color: accent,
                window: None,
                arrow: None,
            });
        }
        // The pulse grows outward around the held window(s) and fades once they are unlocked.
        if let Some((windows, pressed)) = &self.pulse {
            let since_unlock = pressed.elapsed().checked_sub(self.config.hold_time);
            let t = since_unlock.map(|d| d.as_secs_f64() / PULSE_TIME.as_secs_f64());
            let geos = windows
                .iter()
                .filter_map(|w| self.space.element_geometry(w));
            match (t, geos.reduce(|a, b| a.merge(b))) {
                (Some(t), Some(geo)) if t < 1.0 => outlines.push(Outline {
                    rect: self.screen_rect(geo),
                    grow: (t * PULSE_GROW) as i32,
                    width: OUTLINE_WIDTH,
                    radius,
                    color: accent.map(|c| c * (1.0 - t) as f32),
                    window: None,
                    arrow: None,
                }),
                (None, Some(_)) => {} // Not unlocked yet.
                _ => self.pulse = None,
            }
        }
        outlines
    }

    /// Places a window that is being resized. Clients take a moment to change their size, so the
    /// edge that does not move (e.g. the right one while dragging the left) is kept in place,
    /// whatever size the window currently has. Called while dragging and on every commit.
    /// `glide`: a new place, the window glides there; else it only keeps that edge in place.
    pub fn place_resized(&mut self, window: &Window, glide: bool) {
        let Some(Resizing { rect, anchor_end }) = self.resizing.get(window) else {
            return;
        };
        // New windows are placed by `place_if_pending` once they have content.
        if self.unplaced.contains(window) {
            return;
        }
        let size = window.geometry().size;
        let pos =
            |start: i32, len: i32, now: i32, end: bool| if end { start + len - now } else { start };
        let x = pos(rect.loc.x, rect.size.w, size.w, anchor_end[0]);
        let y = pos(rect.loc.y, rect.size.h, size.h, anchor_end[1]);
        // Done once the client has answered the requested size (even if it kept a larger minimum).
        let acked = window
            .toplevel()
            .unwrap()
            .with_committed_state(|s| s.and_then(|s| s.size));
        if acked == Some(rect.size) || size == rect.size {
            self.resizing.remove(window);
        }
        match glide {
            true => self.glide_window(window, (x, y).into()),
            // (Unlike `map_element`, it stays below the windows above it.)
            false => self.space.relocate_element(window, (x, y)),
        }
    }

    /// Whether the window is on the canvas (not closed, not hidden by its program).
    pub fn is_shown(&self, window: &Window) -> bool {
        self.space.element_location(window).is_some()
    }

    /// Puts a window somewhere by command: it glides there from where it is shown now, instead
    /// of jumping. Logic and input already use the new place.
    pub fn glide_window(&mut self, window: &Window, loc: Point<i32, Logical>) {
        // Closed or hidden meanwhile (e.g. while dragged): it stays gone.
        if !self.is_shown(window) {
            return;
        }
        if let Some(old) = self.space.element_location(window)
            && old != loc
            && !self.config.animation.is_zero()
        {
            let from = old.to_f64() + self.window_offset(window) - loc.to_f64();
            (self.window_glides).insert(window.clone(), (from, Instant::now()));
        }
        self.space.relocate_element(window, loc);
    }

    /// How far a gliding window is still shown away from its place (slowing down towards it).
    fn window_offset(&self, window: &Window) -> Point<f64, Logical> {
        let Some((from, start)) = self.window_glides.get(window) else {
            return Point::default();
        };
        let t = start.elapsed().as_secs_f64() / self.config.animation.as_secs_f64();
        from.upscale(1.0 - ease_out(t))
    }

    /// Where gliding windows are drawn, away from their places.
    pub fn window_offsets(&self) -> Vec<(Window, Point<i32, Logical>)> {
        (self.window_glides.keys())
            .map(|w| (w.clone(), self.window_offset(w).to_i32_round()))
            .collect()
    }

    /// The windows whose border is under a canvas point (topmost first; between two windows both),
    /// and which of their edges are grabbed there. A point deeper inside a window belongs to its
    /// content.
    pub fn borders_under(&self, pos: Point<f64, Logical>) -> Vec<(Window, [Edge; 2])> {
        let zoom = self.monitor.canvas.zoom();
        let mut borders = Vec::new();
        for window in self.space.elements().rev() {
            let Some(geo) = self.space.element_geometry(window) else {
                continue;
            };
            let edges =
                resize::border_edges(&geo, pos, BORDER_INSIDE / zoom, BORDER_OUTSIDE / zoom);
            if let Some(edges) = edges {
                borders.push((window.clone(), edges));
            } else if geo.to_f64().contains(pos) {
                break;
            }
        }
        borders
    }

    /// Lights up the edges that move when the first of `borders` (see `borders_under`) that can
    /// change its size is resized there, and shows matching resize arrows (none: nothing).
    pub fn set_resize_hint(&mut self, borders: Vec<(Window, [Edge; 2])>, shift: bool) {
        self.resize_hint.clear();
        self.cursor = CursorIcon::Default;
        for (i, (window, edges)) in borders.into_iter().enumerate() {
            let toggle = self.plan_toggle(&window, edges, shift);
            if i == 0 || !toggle.follow.is_empty() {
                self.set_cursor_for(edges);
            }
            if !toggle.follow.is_empty() {
                self.resize_hint = (toggle.windows.into_iter().zip(toggle.follow))
                    .filter(|(w, _)| *w == window)
                    .collect();
                return;
            }
        }
    }

    /// Resize arrows matching the grabbed edges.
    pub fn set_cursor_for(&mut self, edges: [Edge; 2]) {
        self.cursor = match edges {
            [Edge::None, Edge::None] => CursorIcon::Default,
            [Edge::None, _] => CursorIcon::NsResize,
            [_, Edge::None] => CursorIcon::EwResize,
            [x, y] if x == y => CursorIcon::NwseResize,
            _ => CursorIcon::NeswResize,
        };
    }

    /// Screen rectangles of the edges in `resize_hint`.
    fn edge_highlights(&self) -> Vec<Rectangle<i32, Logical>> {
        let half = OUTLINE_WIDTH / 2;
        let mut bars = Vec::new();
        for (window, follow) in &self.resize_hint {
            let Some(geo) = self.space.element_geometry(window) else {
                continue;
            };
            let r = self.screen_rect(geo);
            let (left, top) = (r.loc.x, r.loc.y);
            let (right, bottom) = (left + r.size.w, top + r.size.h);
            let [x, y] = follow.map(|f| match f {
                Follow::Start => Some(false),
                Follow::End => Some(true),
                _ => None,
            });
            if let Some(end) = x {
                let at = if end { right } else { left };
                bars.push(Rectangle::new(
                    (at - half, top).into(),
                    (OUTLINE_WIDTH, r.size.h).into(),
                ));
            }
            if let Some(end) = y {
                let at = if end { bottom } else { top };
                bars.push(Rectangle::new(
                    (left, at - half).into(),
                    (r.size.w, OUTLINE_WIDTH).into(),
                ));
            }
        }
        bars
    }

    /// Converts a rectangle on the canvas into one on the screen.
    pub fn screen_rect(&self, rect: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        let loc = self.monitor.canvas.canvas_to_screen(rect.loc.to_f64());
        let size = rect.size.to_f64().upscale(self.monitor.canvas.zoom());
        Rectangle::new(loc, size).to_i32_round()
    }

    /// Mod+Shift+click: marks a window, or unmarks it.
    pub fn toggle_selected(&mut self, window: Window) {
        match self.selected.iter().position(|w| w == &window) {
            Some(i) => drop(self.selected.remove(i)),
            None => self.selected.push(window),
        }
    }

    /// Finds the surface under a canvas point: launchers/bars on top, then windows, then
    /// wallpapers; while the screen is locked, only the lock.
    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if self.lock.is_some() {
            let screen = self.monitor.canvas.canvas_to_screen(pos);
            return under_from_surface_tree(
                &self.lock_surface()?,
                screen,
                (0, 0),
                WindowSurfaceType::ALL,
            )
            // Unzoomed, like layers.
            .map(|(s, p)| (s, pos - screen + p.to_f64()));
        }
        self.layer_surface_under(pos, self.upper_layers())
            .or_else(|| {
                self.space
                    .element_under(pos)
                    .and_then(|(window, location)| {
                        window
                            .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                            .map(|(s, p)| (s, (p + location).to_f64()))
                    })
            })
            .or_else(|| self.layer_surface_under(pos, &[Layer::Bottom, Layer::Background]))
    }

    /// Layers drawn above the windows: bars (Top) are covered by a fullscreen window.
    pub fn upper_layers(&self) -> &'static [Layer] {
        match self.monitor.fullscreen {
            Some(_) => &[Layer::Overlay],
            None => &[Layer::Overlay, Layer::Top],
        }
    }

    /// Everything drawn as solid rectangles on top (screen coordinates, front to back): the
    /// template menu and lit edges. A fullscreen window hides the edges.
    pub fn bars(&self) -> Vec<(Rectangle<i32, Logical>, [f32; 4])> {
        let mut bars = self.menu_bars();
        if self.monitor.fullscreen.is_none() {
            let accent = self.config.accent;
            bars.extend(self.edge_highlights().into_iter().map(|r| (r, accent)));
        }
        bars
    }

    /// Behind everything: the config's color, black while the screen is locked.
    pub fn background(&self) -> [f32; 4] {
        match self.lock {
            Some(_) => [0.0, 0.0, 0.0, 1.0],
            None => self.config.background,
        }
    }

    /// The fullscreen window, if there is one.
    pub fn fullscreen_window(&self) -> Option<&Window> {
        self.monitor.fullscreen.as_ref().map(|f| &f.window)
    }

    /// Layer surfaces are placed on the screen, so convert canvas <-> screen coordinates around the lookup.
    pub fn layer_surface_under(
        &self,
        pos: Point<f64, Logical>,
        layers: &[Layer],
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let screen = self.monitor.canvas.canvas_to_screen(pos);
        let (_, surface, p) = self.layer_hit(screen, layers)?;
        // Unzoomed: the surface gets screen pixels, not canvas pixels.
        Some((surface, pos - screen + p))
    }

    /// The topmost layer surface on `layers` that takes input at a screen point, with the
    /// surface hit and where it is on the screen. A surface that lets the point through (like
    /// a screen-sized menu cover outside its menu) does not hide the ones below.
    pub fn layer_hit(
        &self,
        screen: Point<f64, Logical>,
        layers: &[Layer],
    ) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
        let map = layer_map_for_output(self.monitor.output.as_ref()?);
        layers.iter().find_map(|&l| {
            map.layers_on(l).rev().find_map(|layer| {
                let loc = map.layer_geometry(layer)?.loc;
                let (s, p) = layer.surface_under(screen - loc.to_f64(), WindowSurfaceType::ALL)?;
                Some((layer.clone(), s, (p + loc).to_f64()))
            })
        })
    }
}

/// Per-client data.
#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// A program in a sandbox (Flatpak): it gets no access to other programs.
    pub sandboxed: bool,
}

/// Whether a program may look at and steer other programs (window list, clipboard history, screen
/// lock, bars).
pub fn trusted(client: &Client) -> bool {
    (client.get_data::<ClientState>()).is_some_and(|state| !state.sandboxed)
}

impl ClientData for ClientState {}

/// Target of a window being resized.
pub struct Resizing {
    pub rect: Rectangle<i32, Logical>,
    /// Per axis: the right/bottom edge stays in place (the left/top one is dragged).
    pub anchor_end: [bool; 2],
}

/// The monitors a window was last told it is shown on, with what part of it.
#[derive(Default)]
struct ShownOn(RefCell<Vec<(WeakOutput, Rect)>>);

/// Tells a window's program when the part of it `output` shows changes (`None`: nothing).
fn tell_shown(window: &Window, output: &Output, overlap: Option<Rect>) {
    window.user_data().insert_if_missing(ShownOn::default);
    let mut shown = window.user_data().get::<ShownOn>().unwrap().0.borrow_mut();
    shown.retain(|(o, _)| o.is_alive());
    let old = shown.iter().position(|(o, _)| o == output);
    match (old, overlap) {
        (Some(i), Some(overlap)) if shown[i].1 == overlap => {}
        (old, Some(overlap)) => {
            if let Some(i) = old {
                shown.remove(i);
            }
            shown.push((output.downgrade(), overlap));
            window.output_enter(output, overlap);
        }
        (Some(i), None) => {
            shown.remove(i);
            window.output_leave(output);
        }
        (None, None) => {}
    }
}

/// The size a new window is placed with once it has drawn something: the size it was asked for
/// (some apps draw their own size first, like alacritty).
pub fn new_size(window: &Window) -> Option<Size<i32, Logical>> {
    let drawn = window.geometry().size;
    let asked = (window.toplevel().unwrap()).with_committed_state(|s| s.and_then(|s| s.size));
    (drawn.w > 0 && drawn.h > 0).then(|| asked.unwrap_or(drawn))
}
