use std::cell::Cell;

use smithay::{
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window,
        WindowSurfaceType, find_popup_root_surface, get_popup_toplevel_coords,
        layer_map_for_output,
    },
    input::{
        Seat,
        pointer::{Focus, GrabStartData},
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Resource,
            protocol::{wl_output::WlOutput, wl_seat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, Rectangle, Serial, Size},
    wayland::{
        compositor::with_states,
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            XdgToplevelSurfaceData,
        },
    },
};

use crate::{
    InfinityDesk,
    config::Rules,
    grabs::DragGrab,
    monitor::screen_size,
    resize::{self, Edge},
    state::Resizing,
};

const TILED: [xdg_toplevel::State; 4] = [
    xdg_toplevel::State::TiledLeft,
    xdg_toplevel::State::TiledRight,
    xdg_toplevel::State::TiledTop,
    xdg_toplevel::State::TiledBottom,
];

/// Checks that a client move request belongs to a real, currently pressed pointer button.
fn check_grab(
    seat: &Seat<InfinityDesk>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<GrabStartData<InfinityDesk>> {
    let pointer = seat.get_pointer()?;
    if !pointer.has_grab(serial) {
        return None;
    }
    let start_data = pointer.grab_start_data()?;
    let (focus, _) = start_data.focus.as_ref()?;
    if !focus.id().same_client_as(&surface.id()) {
        return None;
    }
    Some(start_data)
}

impl XdgShellHandler for InfinityDesk {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    /// A client opened a new window.
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        tracing::info!("New window");
        // The size is only known after the first commit; `place_if_pending` maps it then.
        // It goes into a free template slot or docks next to the active window, if there is one.
        self.unplaced.push(Window::new_wayland_window(surface));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        // Only what was opened closes (a window never shown was not).
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            match self.unplaced.contains(&window) {
                true => {
                    // Gone before its first frame: its template slot is free again.
                    if let Some(slot) = self.resizing.remove(&window) {
                        self.give_back_slot(slot.rect);
                    }
                }
                false => self.take_out(&window),
            }
        }
        self.unplaced.retain(|w| w.toplevel().unwrap() != &surface);
        // Gone while it asked where it goes: the next one asks.
        if (self.asking.first()).is_some_and(|w| w.toplevel().unwrap() == &surface) {
            self.ask_hover = None;
        }
        self.asking.retain(|w| w.toplevel().unwrap() != &surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        // Not before it opened: `window.open` brings the title along.
        if let Some(window) = self.window_for_surface(surface.wl_surface())
            && !self.unplaced.contains(&window)
        {
            self.emit("window.title", &[&window], None);
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.title_changed(surface);
    }

    /// The client asks to fill the screen (e.g. a video player): same as Alt+F.
    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        match self.window_for_surface(surface.wl_surface()) {
            // Before its first frame (asked at once by some players): it covers the screen once it
            // is placed. Answering now would count as its first configure and lose its size.
            Some(window) if self.unplaced.contains(&window) => asks_fullscreen(&window, true),
            Some(window)
                if self.fullscreen_monitor(&window).is_none()
                    && self.space.element_geometry(&window).is_some() =>
            {
                self.start_fullscreen(&window);
            }
            // Not placed yet or already fullscreen: the client still expects an answer.
            _ => {
                surface.send_configure();
            }
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for_surface(surface.wl_surface()) {
            asks_fullscreen(&window, false);
            self.end_fullscreen_of(&window);
        }
    }

    /// The client asks to be resized (e.g. dragging its own window border).
    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        use xdg_toplevel::ResizeEdge as E;
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let Some(start_data) = check_grab(&seat, surface.wl_surface(), serial) else {
            return;
        };
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        if self.monitor.fullscreen.is_some() {
            return;
        }
        let x = match edges {
            E::Left | E::TopLeft | E::BottomLeft => Edge::Start,
            E::Right | E::TopRight | E::BottomRight => Edge::End,
            _ => Edge::None,
        };
        let y = match edges {
            E::Top | E::TopLeft | E::TopRight => Edge::Start,
            E::Bottom | E::BottomLeft | E::BottomRight => Edge::End,
            _ => Edge::None,
        };
        let shift = self.seat.get_keyboard().unwrap().modifier_state().shift;
        let grab = DragGrab::resize(self, start_data, vec![(window, [x, y])], shift);
        seat.get_pointer()
            .unwrap()
            .set_grab(self, grab, serial, Focus::Clear);
    }

    /// The client asks to be moved (e.g. dragging its own title bar).
    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let Some(start_data) = check_grab(&seat, surface.wl_surface(), serial) else {
            return;
        };
        let Some(window) = self.window_for_surface(surface.wl_surface()) else {
            return;
        };
        if self.monitor.fullscreen.is_some() {
            return;
        }
        let grab = DragGrab::move_window(self, start_data, window);
        seat.get_pointer()
            .unwrap()
            .set_grab(self, grab, serial, Focus::Clear);
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    /// Menus: keyboard and pointer go to the popup until it closes; a click elsewhere closes it.
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        // Behind the lock nothing gets input: the menu closes, as when the grab is refused.
        if self.lock.is_some() {
            surface.send_popup_done();
            return;
        }
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        // Only if the client's request belongs to the input that is currently going on.
        let keyboard = seat.get_keyboard().unwrap();
        let pointer = seat.get_pointer().unwrap();
        let previous = grab.previous_serial().unwrap_or(serial);
        if (keyboard.is_grabbed() && !keyboard.has_grab(serial) && !keyboard.has_grab(previous))
            || (pointer.is_grabbed() && !pointer.has_grab(serial) && !pointer.has_grab(previous))
        {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        keyboard.set_focus(self, grab.current_grab(), serial);
        keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
    }
}

impl InfinityDesk {
    /// A window that was shown goes away (closed, or hidden by the program): out of the canvas,
    /// its cluster and everything that remembers it; the keyboard goes to a neighbor.
    pub fn take_out(&mut self, window: &Window) {
        self.emit("window.close", &[window], None);
        self.selected.retain(|w| w != window);
        self.urgent.retain(|w| w != window);
        self.resize_hint.retain(|(w, _)| w != window);
        // The window docked to it nearest to its middle gets the keyboard if it had it.
        let middle = |w: &Window| self.space.element_geometry(w).map(|r| r.loc + r.size / 2);
        let closed = middle(window).unwrap_or_default();
        let next = (self.clusters.neighbors(window).into_iter())
            .filter_map(|n| Some((middle(&n)? - closed, n)))
            // In 64 bits: across the canvas the squares do not fit into 32.
            .min_by_key(|(d, _)| (d.x as i64).pow(2) + (d.y as i64).pow(2))
            .map(|(_, n)| n);
        self.clusters.remove(window);
        if (self.resize_glide.as_ref()).is_some_and(|g| g.toggle.windows.contains(window)) {
            self.resize_glide = None;
        }
        self.end_fullscreen_of(window);
        // After fullscreen ended: that gives it its place back as a resize.
        self.resizing.remove(window);
        for monitor in &mut self.monitor.list {
            monitor.layout_menu.take_if(|m| &m.window == window);
        }
        self.forget_slot_anchor(window);
        self.forget_recent(window);
        self.space.unmap_elem(window);
        if self.active.as_ref() == Some(window) {
            // Without a neighbor, the window used before it (the view goes there).
            match (next, self.recent.first().cloned()) {
                (Some(next), _) => self.focus_window(&next),
                (None, Some(before)) => self.go_to_window(&before),
                (None, None) => {
                    self.active = None;
                    self.refocus();
                    self.emit("window.focus", &[], None);
                }
            }
        }
        // No window left to place a new one next to: it goes where it would without the menu.
        if self.active.is_none() {
            self.choose_place(None);
        }
    }

    /// What the window rules from the config say for a window (by its app id and title).
    pub fn rules(&self, toplevel: &ToplevelSurface) -> Rules {
        let (app_id, title) = app_id_and_title(toplevel);
        self.config.rules_for(&app_id, &title)
    }

    /// The size of a new window: half the screen wide and full high, or as its rules say.
    /// Windows that do not dock choose their own size, unless a rule gives one.
    fn new_window_size(&self, rules: &Rules) -> Option<Size<i32, Logical>> {
        let (screen, gap) = (self.monitor.canvas.area().size, self.config.gaps);
        match (rules.full_width, rules.full_height) {
            (None, None) if !rules.dock => None,
            (None, None) => Some(self.free_slot().size),
            (w, h) => {
                let w = resize::window_len(screen.w, gap, w.unwrap_or(false));
                Some((w, resize::window_len(screen.h, gap, h.unwrap_or(true))).into())
            }
        }
    }

    /// Must be called on every commit: sends the initial configure to new windows/popups.
    pub fn handle_xdg_commit(&mut self, surface: &WlSurface) {
        if let Some(window) = self.window_for_surface(surface) {
            let initial_configure_sent = with_states(surface, |states| {
                states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .initial_configure_sent
            });
            if !initial_configure_sent {
                // The window gets its size right away: a free slot of the last template (it is
                // placed there by `place_if_pending`), else half the screen or what its window
                // rules say. Dialogs choose their own size.
                let toplevel = window.toplevel().unwrap();
                if toplevel.parent().is_none() {
                    let rules = self.rules(toplevel);
                    let slot = rules.dock.then(|| self.take_free_slot()).flatten();
                    let size = slot
                        .map(|r| r.size)
                        .or_else(|| self.new_window_size(&rules));
                    toplevel.with_pending_state(|s| s.size = size);
                    if let Some(rect) = slot {
                        let anchor_end = [false; 2];
                        self.resizing
                            .insert(window.clone(), Resizing { rect, anchor_end });
                    }
                }
                if !self.config.titlebars {
                    // Counts as tiled on all sides: programs that draw their own frame (GTK) then
                    // leave out shadows and round corners, so windows fit together.
                    toplevel.with_pending_state(|s| {
                        for state in TILED {
                            s.states.set(state);
                        }
                    });
                }
                toplevel.send_configure();
            }
        }

        self.popups.commit(surface);
        // An input method popup may have a new size.
        if let Some(PopupKind::InputMethod(ref popup)) = self.popups.find_popup(surface) {
            self.place_ime_popup(popup);
        }
        if let Some(PopupKind::Xdg(ref xdg)) = self.popups.find_popup(surface)
            && !xdg.is_initial_configure_sent()
        {
            xdg.send_configure()
                .expect("initial popup configure failed");
        }
    }

    /// Keeps popups (menus) of windows and bars from extending beyond the screen.
    pub fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        // What can be seen, relative to the window (canvas pixels) or bar (screen pixels).
        let mut target = if let Some(window) = self.window_for_surface(&root) {
            let Some(window_geo) = self.space.element_geometry(&window) else {
                return;
            };
            let monitor = &self.monitor.list[self.monitor_of(&window)];
            let mut viewport = monitor.canvas.viewport().to_i32_round();
            viewport.loc -= window_geo.loc;
            viewport
        } else {
            let Some(output) = self.layer_output(&root) else {
                return;
            };
            let map = layer_map_for_output(&output);
            let layer = map.layer_for_surface(&root, WindowSurfaceType::TOPLEVEL);
            let Some(loc) = layer.and_then(|l| map.layer_geometry(l)).map(|g| g.loc) else {
                return;
            };
            Rectangle::new(Point::default() - loc, screen_size(&output))
        };
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

/// A window's app_id and title (empty if it has none).
pub fn app_id_and_title(toplevel: &ToplevelSurface) -> (String, String) {
    with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>().unwrap();
        let data = data.lock().unwrap();
        let text = |t: &Option<String>| t.clone().unwrap_or_default();
        (text(&data.app_id), text(&data.title))
    })
}

/// Whether a window asked for fullscreen before it was placed.
#[derive(Default)]
struct AsksFullscreen(Cell<bool>);

fn asks_fullscreen(window: &Window, on: bool) {
    window
        .user_data()
        .insert_if_missing(AsksFullscreen::default);
    window
        .user_data()
        .get::<AsksFullscreen>()
        .unwrap()
        .0
        .set(on);
}

/// See `AsksFullscreen`.
pub fn asked_fullscreen(window: &Window) -> bool {
    (window.user_data().get::<AsksFullscreen>()).is_some_and(|a| a.0.get())
}
