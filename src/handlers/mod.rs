//! Wayland protocol handlers required by Smithay.

mod compositor;
mod gamma;
mod layer_shell;
mod session_lock;
pub mod window_list;
mod xdg_shell;

pub use gamma::{Gamma, GammaData};
pub use session_lock::Lock;
pub use xdg_shell::app_id_and_title;

use std::{sync::Arc, time::Duration};

use smithay::{
    backend::{allocator::dmabuf::Dmabuf, renderer::ImportDma},
    input::{
        Seat, SeatHandler, SeatState,
        dnd::{DnDGrab, DndGrabHandler, GrabType, Source},
        pointer::{CursorImageStatus, Focus},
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
    utils::Serial,
    wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
    wayland::{
        compositor::with_states,
        fractional_scale::{FractionalScaleHandler, with_fractional_scale},
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat,
        },
        output::OutputHandler,
        pointer_constraints::PointerConstraintsHandler,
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
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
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

/// Only so programs can pick the pointer image by name (cursor-shape); no tablets yet.
impl TabletSeatHandler for InfinityDesk {
    type ToolFocus = WlSurface;
}

impl PointerConstraintsHandler for InfinityDesk {}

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

impl DndGrabHandler for InfinityDesk {}

/// A program hands on the focus, e.g. a terminal to the browser that opens a link.
impl XdgActivationHandler for InfinityDesk {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    /// Only with a recent input of the program that has the keyboard, so programs cannot steal
    /// the focus on their own.
    fn token_created(&mut self, _: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let Some((serial, seat)) = data.serial else {
            return false;
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let ours = Seat::from_resource(&seat).is_some_and(|s| s == self.seat);
        // The program asking has the keyboard itself (a made-up serial proves nothing).
        let focused = keyboard
            .current_focus()
            .and_then(|s| s.client())
            .map(|c| c.id());
        let has_keyboard = focused.is_some() && focused == data.client_id;
        ours && has_keyboard
            && (keyboard.last_enter()).is_some_and(|enter| serial.is_no_older_than(&enter))
    }

    fn request_activation(
        &mut self,
        _: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // Nothing happens behind the screen lock.
        let recent = data.timestamp.elapsed() < ACTIVATION_TIME && self.lock.is_none();
        if let Some(window) = self.window_for_surface(&surface).filter(|_| recent) {
            self.go_to_window(&window);
        }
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
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        match type_ {
            GrabType::Pointer => {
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
