//! Wayland protocol handlers required by Smithay.

mod compositor;
mod gamma;
mod input_method;
mod layer_shell;
mod output_management;
mod output_power;
mod session_lock;
pub mod window_list;
mod xdg_shell;

pub use gamma::{Gamma, GammaData};
pub use output_management::{
    OutputManagement, OutputManagementData, VERSION as OUTPUT_MANAGEMENT_VERSION,
};
pub use output_power::OutputPowerData;
pub use session_lock::Lock;
pub use xdg_shell::{app_id_and_title, asked_fullscreen};

use std::{sync::Arc, time::Duration};

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        input::{Event, InputEvent, KeyboardKeyEvent},
        renderer::ImportDma,
    },
    input::{
        Seat, SeatHandler, SeatState,
        dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source},
        keyboard::{KeyboardSource, KeymapFile},
        pointer::{CursorImageStatus, Focus, PointerHandle},
        tablet::TabletSeatHandler,
    },
    output::Output,
    reexports::{
        wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode,
        wayland_server::{
            Resource,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, SERIAL_COUNTER, Serial},
    wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
    wayland::{
        compositor::{RegionAttributes, get_parent, with_states},
        fractional_scale::{FractionalScaleHandler, with_fractional_scale},
        input_method::InputMethodSeat,
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat,
        },
        output::OutputHandler,
        pointer_constraints::{
            PointerConstraint, PointerConstraintsHandler, with_pointer_constraint,
        },
        security_context::{
            SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
        },
        selection::{
            SelectionHandler,
            data_device::{
                DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
            },
            ext_data_control,
            primary_selection::{
                PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
            },
            wlr_data_control,
        },
        shell::xdg::{ToplevelSurface, decoration::XdgDecorationHandler},
        virtual_keyboard::{
            VirtualKeyboardBackend, VirtualKeyboardDevice, VirtualKeyboardHandler,
            VirtualKeyboardSpecialEvent,
        },
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
    },
};

use crate::{
    InfinityDesk,
    state::{ClientState, trusted},
};

// --- Seat (keyboard + pointer) ---

impl SeatHandler for InfinityDesk {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.client_cursor = image;
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client.clone());
        set_primary_focus(dh, seat, client);
    }
}

/// A program asks for all keys, also the shortcuts (a virtual machine, a remote desktop). It
/// gets them while it has the keyboard; Mod+Escape takes them back (`toggle_shortcuts_inhibit`).
impl KeyboardShortcutsInhibitHandler for InfinityDesk {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit_state
    }

    /// Programs in a sandbox only when the user gives them the keys with Mod+Escape.
    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        let dh = &self.display_handle;
        let client = dh.get_client(inhibitor.wl_surface().id()).ok();
        if client.is_some_and(|c| trusted(&c)) {
            inhibitor.activate();
        }
    }
}

impl InfinityDesk {
    /// The request for all keys of the program with the keyboard, if any.
    pub fn shortcuts_inhibitor(&self) -> Option<KeyboardShortcutsInhibitor> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.seat.keyboard_shortcuts_inhibitor_for_surface(&focus)
    }
}

/// Programs type (an on-screen keyboard, the clipboard history pasting with Ctrl+V, wtype).
/// Their keys count like real ones, shortcuts too. Not for programs in a sandbox.
impl VirtualKeyboardHandler for InfinityDesk {
    fn process_virtual_keyboard_event(&mut self, event: InputEvent<VirtualKeyboardBackend>) {
        let device = match &event {
            InputEvent::Keyboard { event } => event.device(),
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers { device, .. }) => {
                device.clone()
            }
            _ => return,
        };
        // Its keys mean what its own layout says.
        self.use_keymap(device.keymap());
        match event {
            InputEvent::Special(VirtualKeyboardSpecialEvent::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            }) => {
                let keyboard = self.seat.get_keyboard().unwrap();
                keyboard.with_xkb_state(self, |mut xkb| {
                    xkb.set_modifier_mask(mods_depressed, mods_latched, mods_locked, group)
                });
            }
            // Keys the input method does not use come back through its own virtual keyboard.
            // They go straight to the program (shortcuts were checked when they were pressed);
            // through the input method again, they would go round forever.
            InputEvent::Keyboard { event } if self.is_input_method(&device) => {
                let keyboard = self.seat.get_keyboard().unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                let (key, state, time) = (event.key_code(), event.state(), event.time());
                keyboard.input_forward_bypassing_grab(self, key, state, serial, time, true);
            }
            event => {
                // Held keys of the real keyboard and of this one are counted apart.
                self.key_source = device.source();
                self.process_input_event(event);
                self.key_source = KeyboardSource::MAIN;
            }
        }
    }
}

impl InfinityDesk {
    /// Whether a virtual keyboard belongs to the input method that has the keys.
    fn is_input_method(&self, device: &VirtualKeyboardDevice) -> bool {
        let client = self.seat.input_method().keyboard_grab_client();
        client.is_some() && client == device.client()
    }

    /// Reads keys with the layout of a program that types (`Some`), or with the one from the
    /// config. Changing it tells all programs, so only when it differs.
    pub fn use_keymap(&mut self, keymap: Option<KeymapFile>) {
        let id = keymap.as_ref().map(|k| k.id());
        if id == self.typing_keymap {
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        // The same layout as the config's (an input method hands back keys with the layout it
        // got from us): nothing to change. Switching would build the layout anew twice for every
        // key typed with an input method.
        if self.typing_keymap.is_none() && id == Some(keyboard.keymap_file().id()) {
            return;
        }
        let result = match keymap {
            Some(keymap) => keyboard.set_keymap_from_keymap_file(self, keymap),
            None => {
                let xkb = self.config.keyboard.xkb.with_system_default();
                keyboard.set_xkb_config(self, xkb.to_smithay())
            }
        };
        // Failed: the layout in use stays, and so does what it is noted as.
        if let Err(err) = result {
            tracing::warn!("Changing the keyboard layout failed: {err:?}");
            return;
        }
        self.typing_keymap = id;
    }
}

/// Pens on graphics tablets (see tablet.rs); also needed for cursor-shape.
impl TabletSeatHandler for InfinityDesk {
    type ToolFocus = WlSurface;
}

/// Games and 3D programs hold the pointer in place or in an area (see `pointer_hold`).
impl PointerConstraintsHandler for InfinityDesk {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        let pos = pointer.current_location();
        if let Some((under, loc)) = self.surface_under(pos)
            && &under == surface
        {
            self.pointer_hold(surface, pos - loc);
        }
    }
}

/// How a program holds the pointer.
pub enum Hold {
    Locked,
    /// In this area of its surface (`None`: all of it).
    Confined(Option<RegionAttributes>),
}

impl InfinityDesk {
    /// How the program of `surface` holds the pointer, now at `local` on it. A hold starts once
    /// the pointer is in its area, and only while the program has the keyboard too: Alt+Tab
    /// always gets out.
    pub fn pointer_hold(&self, surface: &WlSurface, local: Point<f64, Logical>) -> Option<Hold> {
        let pointer = self.seat.get_pointer().unwrap();
        // The window (or layer) of the surface, not one of its parts.
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let has_keyboard = self.seat.get_keyboard().unwrap().current_focus() == Some(root);
        with_pointer_constraint(surface, &pointer, |constraint| {
            let constraint = constraint?;
            if !has_keyboard {
                constraint.deactivate();
                return None;
            }
            let region = constraint.region();
            if !region.is_none_or(|r| r.contains(local.to_i32_round())) {
                return None;
            }
            constraint.activate();
            Some(match &*constraint {
                PointerConstraint::Locked(_) => Hold::Locked,
                PointerConstraint::Confined(_) => Hold::Confined(region.cloned()),
            })
        })
    }
}

// --- Clipboard and drag & drop ---

impl SelectionHandler for InfinityDesk {
    type SelectionUserData = ();
}

impl DataDeviceHandler for InfinityDesk {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

/// Pasting with the middle mouse button.
impl PrimarySelectionHandler for InfinityDesk {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

/// Programs that keep what was copied (cliphist, wl-clipboard).
impl ext_data_control::DataControlHandler for InfinityDesk {
    fn data_control_state(&mut self) -> &mut ext_data_control::DataControlState {
        &mut self.data_control_state
    }
}

/// The same, as older programs know it.
impl wlr_data_control::DataControlHandler for InfinityDesk {
    fn data_control_state(&mut self) -> &mut wlr_data_control::DataControlState {
        &mut self.wlr_data_control_state
    }
}

impl DndGrabHandler for InfinityDesk {
    fn dropped(
        &mut self,
        _target: Option<DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        _location: Point<f64, Logical>,
    ) {
        self.dnd_icon = None;
    }

    fn cancelled(&mut self, _seat: Seat<Self>, _location: Point<f64, Logical>) {
        self.dnd_icon = None;
    }
}

/// A file dialog of a portal names the window it belongs to: it opens as that window's dialog.
impl XdgForeignHandler for InfinityDesk {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

/// A program hands on the focus, e.g. a terminal to the browser that opens a link.
impl XdgActivationHandler for InfinityDesk {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    /// Only with a recent input of the program that has the keyboard, so programs cannot steal
    /// the focus on their own. Other tokens only mark the window as wanting attention.
    fn token_created(&mut self, _: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        if self.may_hand_on_focus(&data) {
            data.user_data.insert_if_missing(|| MayFocus);
        }
        true
    }

    fn request_activation(
        &mut self,
        _: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // Not shown yet (it may be asking where it goes, see `asks_placement`): it gets the focus
        // once it is placed anyway. Focused now, it would be the active window without a place.
        let Some(window) =
            (self.window_for_surface(&surface)).filter(|w| !self.unplaced.contains(w))
        else {
            return;
        };
        let may = data.user_data.get::<MayFocus>().is_some();
        // Nothing moves behind the screen lock.
        if may && data.timestamp.elapsed() < ACTIVATION_TIME && self.lock.is_none() {
            self.go_to_window(&window);
        } else if self.active.as_ref() != Some(&window) && !self.urgent.contains(&window) {
            self.urgent.push(window.clone());
            self.emit("window.urgent", &[&window], Some(true));
        }
    }
}

/// Marks a token made with a recent input of the program that has the keyboard.
struct MayFocus;

impl InfinityDesk {
    fn may_hand_on_focus(&self, data: &XdgActivationTokenData) -> bool {
        let Some((serial, seat)) = &data.serial else {
            return false;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let ours = Seat::from_resource(seat).is_some_and(|s| s == self.seat);
        // The program asking has the keyboard itself (a made-up serial proves nothing).
        let focused = keyboard
            .current_focus()
            .and_then(|s| s.client())
            .map(|c| c.id());
        let has_keyboard = focused.is_some() && focused == data.client_id;
        ours && has_keyboard
            && (keyboard.last_enter()).is_some_and(|enter| serial.is_no_older_than(&enter))
    }
}

/// How long a program has to use what it was handed.
const ACTIVATION_TIME: Duration = Duration::from_secs(10);

/// Flatpak opens a socket of its own for the programs in its sandbox.
impl SecurityContextHandler for InfinityDesk {
    fn context_created(&mut self, source: SecurityContextListenerSource, _: SecurityContext) {
        let inserted = self.loop_handle.insert_source(source, |stream, _, state| {
            let data = ClientState {
                sandboxed: true,
                ..Default::default()
            };
            if let Err(err) = state.display_handle.insert_client(stream, Arc::new(data)) {
                tracing::warn!("A program in a sandbox could not connect: {err}");
            }
        });
        if let Err(err) = inserted {
            tracing::warn!("No socket for a sandbox: {err}");
        }
    }
}

impl WaylandDndGrabHandler for InfinityDesk {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        match type_ {
            GrabType::Pointer => {
                self.dnd_icon = icon.map(|surface| (surface, Point::default()));
                let ptr = seat.get_pointer().unwrap();
                let start_data = ptr.grab_start_data().unwrap();
                let grab = DnDGrab::new_pointer(&self.display_handle, start_data, source, seat);
                ptr.set_grab(self, grab, serial, Focus::Keep);
            }
            GrabType::Touch => source.cancel(),
        }
    }
}

// --- GPU buffers from apps (standalone) ---

impl DmabufHandler for InfinityDesk {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    /// A buffer is only accepted if the GPU can use it.
    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let renderer = self.udev.as_mut().map(|u| &mut u.renderer);
        if renderer.is_some_and(|r| r.import_dmabuf(&dmabuf, None).is_ok()) {
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

// --- Titlebars ---

/// With `titlebars = false` (the default) programs that support it leave out their own titlebar
/// and InfinityDesk draws none, so windows in a cluster fit together. Otherwise each program
/// decides.
impl XdgDecorationHandler for InfinityDesk {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.set_decoration(&toplevel, None);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: Mode) {
        self.set_decoration(&toplevel, Some(mode));
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.set_decoration(&toplevel, None);
    }

    fn decoration_destroyed(&mut self, _toplevel: ToplevelSurface) {}
}

impl InfinityDesk {
    /// `ServerSide` means: no titlebar from the program (InfinityDesk draws none either).
    fn set_decoration(&mut self, toplevel: &ToplevelSurface, wanted: Option<Mode>) {
        let mode = match self.config.titlebars {
            false => Mode::ServerSide,
            true => wanted.unwrap_or(Mode::ClientSide),
        };
        toplevel.with_pending_state(|s| s.decoration_mode = Some(mode));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

// --- Outputs (monitors) ---

impl OutputHandler for InfinityDesk {
    fn output_bound(&mut self, output: Output, wl_output: WlOutput) {
        self.window_list_output(&output, &wl_output);
    }
}

/// An app asks for the screen's scale for one of its surfaces (a window on another monitor
/// gets that one's with its first frame).
impl FractionalScaleHandler for InfinityDesk {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        if let Some(output) = &self.monitor.output {
            let scale = output.current_scale().fractional_scale();
            with_states(&surface, |states| {
                with_fractional_scale(states, |f| f.set_preferred_scale(scale))
            });
        }
    }
}

smithay::delegate_dispatch2!(InfinityDesk);
