//! Keyboard and pointer input handling.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent,
        GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend,
        InputEvent, InputTime, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent,
    },
    desktop::Window,
    input::{
        keyboard::{FilterResult, KeyboardSource, Keysym, Layout, ModifiersState},
        pointer::{AxisFrame, ButtonEvent, Focus, GrabStartData, MotionEvent},
    },
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{Logical, Point, SERIAL_COUNTER, Serial},
    wayland::shell::wlr_layer::Layer,
};

use crate::{
    InfinityDesk,
    config::{Action, Key},
    grabs::DragGrab,
    layout,
    navigate::Dir,
    resize::Edge,
};

/// Mouse buttons (linux/input-event-codes.h).
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_MIDDLE: u32 = 0x112;
/// Pixels a mouse wheel notch counts as (devices tell notches as 120 "v120" units).
const WHEEL_NOTCH: f64 = 15.0;
/// Zoom change per scrolled pixel (a mouse wheel notch is 15 px, about 14 %), times the
/// `zoom_speed` from the config.
pub const ZOOM_SPEED: f64 = 0.01;
/// How far (screen pixels) four fingers swipe up or down to open or close the overview.
const OVERVIEW_SWIPE: f64 = 100.0;

/// A touchpad gesture in progress.
pub enum Gesture {
    /// Three fingers: the view follows them.
    Pan,
    /// Four fingers, with how far they went up (negative) or down so far.
    Overview(f64),
    /// Pinch, with its last scale: zooms around the pointer.
    Zoom(f64),
}

/// What a key press does.
enum KeyAction {
    /// A shortcut from the config.
    Bind(Action),
    /// In the template menu: a template by its number (0-based), or `None` to close the menu.
    Template(Option<usize>),
    /// In the template menu: other keys do nothing.
    Nothing,
    /// In the placement menu: a side of the active window, or `None` for the place the window
    /// would get without the menu.
    Place(Option<Dir>),
    /// Ctrl+Alt+F1..F12: switch to another console (standalone).
    SwitchVt(i32),
    /// After Mod+Shift+E: Enter quits (`true`), other keys stay (`false`).
    Quit(bool),
    /// While the screen is locked: the key goes to the lock, past any grab (an input method
    /// that grabbed the keys must not read the password).
    ToLock,
}

impl InfinityDesk {
    /// The names of the keyboard layouts from the config, and the active one (from 0).
    pub fn keyboard_layouts(&mut self) -> (Vec<String>, usize) {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.with_xkb_state(self, |ctx| {
            let xkb = ctx.xkb().lock().unwrap();
            let names = xkb.layouts().map(|l| xkb.layout_name(l).to_string());
            (names.collect(), xkb.active_layout().0 as usize)
        })
    }

    pub fn set_keyboard_layout(&mut self, n: usize) {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.with_xkb_state(self, |mut ctx| ctx.set_layout(Layout(n as u32)));
        self.check_keyboard_layout();
    }

    /// Tells scripts when another layout is active (by a key like Alt+Shift, or a script).
    pub fn check_keyboard_layout(&mut self) {
        // A program typing with its own layout does not count.
        if self.typing_keymap.is_some() {
            return;
        }
        let now = self.keyboard_layouts();
        if self.keyboard_layout.as_ref() != Some(&now) {
            let first = self.keyboard_layout.replace(now).is_none();
            if !first {
                self.emit("keyboard.layout", &[], None);
            }
        }
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        self.wake();
        self.activity(&event);
        match event {
            InputEvent::Keyboard { event, .. } => self.key::<I>(event),

            // Mice and touchpads (standalone) move the pointer by an amount.
            InputEvent::PointerMotion { event, .. } => {
                self.move_pointer(event.delta(), event.delta_unaccel(), event.time());
            }

            InputEvent::PointerMotionAbsolute { event, .. } => {
                let viewport = self.monitor.canvas.viewport();
                let pos = event.position_transformed(viewport.size.to_i32_round()) + viewport.loc;
                self.pointer_moved(pos, event.time());
            }

            InputEvent::PointerButton { event, .. } => {
                self.pointer_button(event.button_code(), event.state(), event.time())
            }

            InputEvent::GestureSwipeBegin { event, .. } => match event.fingers() {
                3 => self.gesture_begins(Gesture::Pan),
                4 => self.gesture_begins(Gesture::Overview(0.0)),
                _ => self.gesture = None,
            },
            InputEvent::GestureSwipeUpdate { event, .. } => match &mut self.gesture {
                // The view follows the fingers: content moves with them.
                Some(Gesture::Pan) => self.pan_screen(event.delta().upscale(-1.0), event.time()),
                Some(Gesture::Overview(dy)) => *dy += event.delta_y(),
                _ => {}
            },
            InputEvent::GestureSwipeEnd { event, .. } => {
                match self.gesture.take() {
                    Some(Gesture::Overview(dy))
                        if !event.cancelled()
                            && (dy < -OVERVIEW_SWIPE && self.monitor.overview.is_none()
                                || dy > OVERVIEW_SWIPE && self.monitor.overview.is_some()) =>
                    {
                        self.toggle_overview()
                    }
                    Some(Gesture::Pan) => self.snap_view(),
                    _ => return,
                }
                let screen = self.pointer_screen;
                self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), event.time());
            }
            InputEvent::GesturePinchBegin { .. } => self.gesture_begins(Gesture::Zoom(1.0)),
            InputEvent::GesturePinchUpdate { event, .. } => {
                if let Some(Gesture::Zoom(last)) = &mut self.gesture {
                    let factor = event.scale() / *last;
                    *last = event.scale();
                    let screen = self.pointer_screen;
                    self.monitor.canvas.zoom_at(screen, factor);
                    self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), event.time());
                }
            }
            InputEvent::GesturePinchEnd { .. } => self.gesture = None,
            // Mod + scroll (by default) zooms around the pointer (not while a window is
            // fullscreen).
            InputEvent::PointerAxis { event, .. }
                if (self.mouse_bind(
                    Key::Scroll,
                    &self.seat.get_keyboard().unwrap().modifier_state(),
                    self.on_empty_canvas(),
                ))
                .is_some()
                    && self.lock.is_none()
                    && !self.seat.get_pointer().unwrap().is_grabbed()
                    && self.monitor.fullscreen.is_none() =>
            {
                let scroll = scroll_amount(&event, Axis::Vertical);
                let screen = self.pointer_screen;
                let speed = ZOOM_SPEED * self.config.zoom_speed;
                self.monitor.canvas.zoom_at(screen, (-scroll * speed).exp());
                // The canvas moved under the pointer.
                self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), event.time());
            }

            // Scrolling on empty canvas moves the view.
            InputEvent::PointerAxis { event, .. } if self.on_empty_canvas() => {
                let factor = match event.source() {
                    AxisSource::Wheel => self.config.wheel_pan / WHEEL_NOTCH,
                    _ => 1.0,
                };
                let amount = |axis| scroll_amount(&event, axis) * factor;
                let delta = Point::from((amount(Axis::Horizontal), amount(Axis::Vertical)));
                self.pan_screen(delta, event.time());
                // Fingers lifted from the touchpad: the view snaps into the grid if almost there.
                if event.source() == AxisSource::Finger && delta == Point::default() {
                    self.snap_view();
                    let screen = self.pointer_screen;
                    self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), event.time());
                }
            }
            InputEvent::PointerAxis { event, .. } => {
                let source = event.source();
                let amount = |axis| scroll_amount(&event, axis);

                let mut frame = AxisFrame::new(event.time()).source(source);
                for axis in [Axis::Horizontal, Axis::Vertical] {
                    let value = amount(axis);
                    if value != 0.0 {
                        frame = frame.value(axis, value);
                        if let Some(discrete) = event.amount_v120(axis) {
                            frame = frame.v120(axis, discrete as i32);
                        }
                    }
                    if source == AxisSource::Finger && event.amount(axis) == Some(0.0) {
                        frame = frame.stop(axis);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }

            InputEvent::TabletToolProximity { event, .. } => self.pen_proximity::<I>(event),
            InputEvent::TabletToolAxis { event, .. } => {
                drop(self.pen_moved::<I>(&event, event.time()))
            }
            InputEvent::TabletToolTip { event, .. } => self.pen_tip::<I>(event),
            InputEvent::TabletToolButton { event, .. } => self.pen_button::<I>(event),
            InputEvent::DeviceRemoved { device } => self.tablet_removed(&device),
            InputEvent::TouchDown { event, .. } => self.touch_down::<I>(event),
            InputEvent::TouchMotion { event, .. } => self.touch_motion::<I>(event),
            InputEvent::TouchUp { event, .. } => self.touch_up::<I>(event),
            InputEvent::TouchFrame { .. } => self.seat.get_touch().unwrap().frame(self),
            InputEvent::TouchCancel { .. } => self.touch_cancel(),

            _ => {}
        }
    }

    /// A key: shortcuts first (also Ctrl+Alt+F1 … F12 and the template menu), the rest goes to
    /// the program with the keyboard (or to the lock).
    fn key<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        let pressed = event.state() == KeyState::Pressed;
        let source = self.key_source;
        if source == KeyboardSource::MAIN {
            // The real keyboard has the layout from the config.
            self.use_keymap(None);
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let inhibited = self.shortcuts_inhibitor().is_some_and(|i| i.is_active());
        let serial = SERIAL_COUNTER.next_serial();
        let (key, key_state, time) = (event.key_code(), event.state(), event.time());
        let action = keyboard.input_from_source(
            source,
            self,
            key,
            key_state,
            serial,
            time,
            // Shortcuts from the config (see `config::Bind`), matched by the key without
            // Shift, so "Mod+Shift+Q" is the Q key.
            |state, mods, keysym| {
                // Alt+Tab ends when its modifiers are let go.
                if state.switching.is_some() && !(mods.alt || mods.ctrl || mods.logo) {
                    state.end_switching();
                }
                let locked = state.lock.is_some();
                if !pressed {
                    // A shortcut's press did not reach the program, so its release does not.
                    if let Some(i) = state.suppressed_keys.iter().position(|k| *k == key) {
                        state.suppressed_keys.swap_remove(i);
                        return FilterResult::Intercept(KeyAction::Nothing);
                    }
                    return match locked {
                        true => FilterResult::Intercept(KeyAction::ToLock),
                        false => FilterResult::Forward,
                    };
                }
                // Pressed anew: a release that never came (another console meanwhile) is
                // forgotten.
                state.suppressed_keys.retain(|k| *k != key);
                let sym = keysym.modified_sym();
                // With a non-Latin layout (Russian, Greek) the Latin key of another layout
                // counts, so "Mod+Q" stays the Q key (as in niri).
                let raw = keysym.raw_latin_sym_or_raw_current_sym();
                let bound = raw.and_then(|raw| state.config.bound(Key::Sym(raw), mods));
                let bound = bound.cloned();
                let digit = sym.raw().wrapping_sub(Keysym::_1.raw()) as usize;
                let vt = sym.raw().wrapping_sub(Keysym::XF86_Switch_VT_1.raw());
                // Ctrl+Alt+F1 … F12 come as the keysyms XF86_Switch_VT_1 … 12.
                if vt < 12 {
                    return FilterResult::Intercept(KeyAction::SwitchVt(vt as i32 + 1));
                }
                // No other shortcuts while the screen is locked.
                if locked {
                    return FilterResult::Intercept(KeyAction::ToLock);
                }
                // After Mod+Shift+E every key answers (modifiers do not count).
                if state.quit_asked && !sym.is_modifier_key() {
                    state.suppressed_keys.push(key);
                    let enter = sym == Keysym::Return || sym == Keysym::KP_Enter;
                    return FilterResult::Intercept(KeyAction::Quit(enter));
                }
                // While a new window asks where it goes, the placement menu takes all keys:
                // W A S D or the arrow keys choose a side, Escape the place without the menu.
                if !state.asking.is_empty() {
                    state.suppressed_keys.push(key);
                    let is = |keys: [Keysym; 3]| raw.is_some_and(|r| keys.contains(&r));
                    let dir = [
                        ([Keysym::w, Keysym::W, Keysym::Up], Dir::Up),
                        ([Keysym::a, Keysym::A, Keysym::Left], Dir::Left),
                        ([Keysym::s, Keysym::S, Keysym::Down], Dir::Down),
                        ([Keysym::d, Keysym::D, Keysym::Right], Dir::Right),
                    ]
                    .into_iter()
                    .find_map(|(keys, dir)| is(keys).then_some(dir));
                    return FilterResult::Intercept(match dir {
                        Some(dir) => KeyAction::Place(Some(dir)),
                        None if sym == Keysym::Escape => KeyAction::Place(None),
                        None => KeyAction::Nothing,
                    });
                }
                let result = match (state.monitor.layout_menu.is_some(), bound) {
                    // The template menu takes all keys while it is open; its own shortcut
                    // closes it again.
                    (true, Some(Action::LayoutMenu)) => {
                        FilterResult::Intercept(KeyAction::Bind(Action::LayoutMenu))
                    }
                    (true, _) if sym == Keysym::Escape => {
                        FilterResult::Intercept(KeyAction::Template(None))
                    }
                    (true, _) if digit < layout::TEMPLATES.len() => {
                        FilterResult::Intercept(KeyAction::Template(Some(digit)))
                    }
                    (true, _) => FilterResult::Intercept(KeyAction::Nothing),
                    // A program that asked for all keys gets them, except the one that
                    // takes them back.
                    (false, Some(action))
                        if !inhibited || action == Action::ToggleShortcutsInhibit =>
                    {
                        FilterResult::Intercept(KeyAction::Bind(action))
                    }
                    (false, _) => FilterResult::Forward,
                };
                if let FilterResult::Intercept(_) = result {
                    state.suppressed_keys.push(key);
                }
                result
            },
        );
        match action {
            // Quitting by key asks first (Enter), so a slip of the hand closes nothing.
            Some(KeyAction::Bind(Action::Quit)) => self.quit_asked = true,
            Some(KeyAction::Quit(enter)) => {
                self.quit_asked = false;
                if enter {
                    self.loop_signal.stop();
                }
            }
            Some(KeyAction::Bind(action)) => self.run(action),
            Some(KeyAction::Template(Some(t))) => self.choose_template(t, None),
            Some(KeyAction::Template(None)) => self.monitor.layout_menu = None,
            Some(KeyAction::Place(dir)) => self.choose_place(dir),
            Some(KeyAction::SwitchVt(vt)) => {
                if let Some(udev) = &mut self.udev {
                    udev.switch_vt(vt);
                }
                return;
            }
            Some(KeyAction::ToLock) => {
                keyboard.input_forward_bypassing_grab(self, key, key_state, serial, time, true);
                self.check_keyboard_layout();
                return;
            }
            Some(KeyAction::Nothing) | None => {
                self.check_keyboard_layout();
                return;
            }
        }
        // Most actions move the view or windows; the pointer stays put on the screen.
        let screen = self.pointer_screen;
        self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), event.time());
    }

    /// A mouse button (or the tip of a pen that acts as the mouse, see `tablet.rs`).
    pub fn pointer_button(&mut self, button: u32, button_state: ButtonState, time: InputTime) {
        self.button_with(button, button_state, time, true);
    }

    /// The same; the program under the pointer gets the button only if `deliver`. Whether
    /// InfinityDesk took it itself (a menu, the overview, a drag of its own).
    pub fn button_with(
        &mut self,
        button: u32,
        button_state: ButtonState,
        time: InputTime,
        deliver: bool,
    ) -> bool {
        let pointer = self.seat.get_pointer().unwrap();
        let keyboard = self.seat.get_keyboard().unwrap();
        let serial = SERIAL_COUNTER.next_serial();

        // Clicking a window raises and focuses it (with its cluster); clicking empty space unfocuses.
        // The default mouse controls (the buttons can be changed with `desk.bind`):
        //   Mod + left-drag on a window          -> move the window's whole cluster
        //   Mod + left, hold still, then drag  -> pull just this window out of its cluster
        //                                         (or all marked windows, if it is marked)
        //   Mod + right-drag on a window         -> resize it at the nearest edges; neighbors
        //                                         in the cluster follow (Shift: they move)
        //   Mod + Shift + click on a window      -> mark / unmark it
        //   Mod + Shift + drag on empty canvas   -> mark windows with a selection box
        //   left-drag on a window border         -> resize it (Shift: the cluster moves)
        //   left-drag on empty canvas   -> pan the viewport
        // Where the pointer is on the canvas now (the view may have moved since the last
        // pointer motion, e.g. by panning).
        let location = self.monitor.canvas.screen_to_canvas(self.pointer_screen);
        if location != pointer.current_location() {
            self.pointer_moved(location, time);
        }
        // While the screen is locked, the lock just gets the click.
        let locked = self.lock.is_some();
        // The placement menu: a click on an arrow chooses that side, elsewhere the place without
        // the menu.
        if !self.asking.is_empty() && button_state == ButtonState::Pressed && !locked {
            let on_screen = self.monitor.canvas.canvas_to_screen(location);
            self.choose_place(self.arrow_at(on_screen));
            self.pointer_moved(self.monitor.canvas.screen_to_canvas(on_screen), time);
            return true;
        }
        // The template menu: a click on a slot chooses it, a click outside closes the menu.
        // Only presses are taken, so a drag still running gets its release.
        if self.monitor.layout_menu.is_some() && button_state == ButtonState::Pressed && !locked {
            let on_screen = self.monitor.canvas.canvas_to_screen(location);
            self.menu_click(on_screen);
            let canvas = self.monitor.canvas.screen_to_canvas(on_screen);
            self.pointer_moved(canvas, time);
            return true;
        }
        // Launchers and bars on top of everything just get the click.
        let upper = self.upper_layers();
        let on_layer = (self.layer_surface_under(location, upper)).is_some();
        if button_state == ButtonState::Pressed && !pointer.is_grabbed() && !locked {
            let windows_under = self.space.element_under(location).is_some();
            self.click_layer(
                location,
                match on_layer || windows_under {
                    true => upper,
                    false => &[Layer::Bottom, Layer::Background],
                },
            );
        }
        // In the overview, a click on a window chooses it (and is not passed on).
        let clicked = self.space.element_under(location).map(|(w, _)| w.clone());
        let plain = !(self.config.mod_key()).held(&keyboard.modifier_state()) && button == BTN_LEFT;
        if let Some(window) = (clicked.as_ref())
            .filter(|_| self.monitor.overview.is_some() && plain && !on_layer && !locked)
            .filter(|_| button_state == ButtonState::Pressed && !pointer.is_grabbed())
        {
            let on_screen = self.monitor.canvas.canvas_to_screen(location);
            self.choose_in_overview(window);
            self.pointer_moved(self.monitor.canvas.screen_to_canvas(on_screen), time);
            return true;
        }
        // A fullscreen window just gets the click, nothing on the canvas can be grabbed.
        let fullscreen = self.monitor.fullscreen.is_some();
        if button_state == ButtonState::Pressed
            && !pointer.is_grabbed()
            && !on_layer
            && !fullscreen
            && !locked
        {
            self.press_on_canvas(button, location, clicked, serial);
        }

        self.pass_button(button, button_state, time, location, deliver, serial)
    }

    /// A press on the canvas that InfinityDesk may take itself: a window border (resize), a
    /// mouse binding (move, resize or mark a window, pan, a selection box), or empty space
    /// (nothing is active any more).
    fn press_on_canvas(
        &mut self,
        button: u32,
        location: Point<f64, Logical>,
        clicked: Option<Window>,
        serial: Serial,
    ) {
        let pointer = self.seat.get_pointer().unwrap();
        let mods = self.seat.get_keyboard().unwrap().modifier_state();
        let alt = self.config.mod_key().held(&mods);
        let bound = self.mouse_bind(Key::Button(button), &mods, clicked.is_none());
        let start_data = GrabStartData {
            focus: None,
            button,
            location,
        };

        // A window border (also a bit outside the window) is grabbed to resize it.
        let borders = match !alt && button == BTN_LEFT && bound != Some(Action::DragPan) {
            true => self.borders_under(location),
            false => Vec::new(),
        };
        if bound == Some(Action::DragPan) {
            let grab = DragGrab::pan(self, start_data);
            pointer.set_grab(self, grab, serial, Focus::Clear);
        } else if let Some((window, _)) = borders.first() {
            self.focus_window(&window.clone());
            let grab = DragGrab::resize(self, start_data, borders, mods.shift);
            pointer.set_grab(self, grab, serial, Focus::Clear);
        } else if let Some(window) = clicked {
            self.focus_window(&window);
            if bound == Some(Action::DragSelect) {
                self.toggle_selected(window);
            } else if bound == Some(Action::DragMove) {
                let grab = DragGrab::move_window(self, start_data, window);
                pointer.set_grab(self, grab, serial, Focus::Clear);
            } else if bound == Some(Action::DragResize) {
                let borders = self.edges_toward(&window, location);
                let grab = DragGrab::resize(self, start_data, borders, mods.shift);
                pointer.set_grab(self, grab, serial, Focus::Clear);
            }
        } else {
            self.unfocus();
            if bound == Some(Action::DragSelect) {
                let grab = DragGrab::select(self, start_data);
                pointer.set_grab(self, grab, serial, Focus::Clear);
            } else if bound == Some(Action::DragMove) {
                self.selected.clear();
                let grab = DragGrab::pan(self, start_data);
                pointer.set_grab(self, grab, serial, Focus::Clear);
            }
        }
    }

    /// Mod + right-drag anywhere in a window: every corner can move, the nearest one first;
    /// the pulling direction decides (see `choose_resize`).
    fn edges_toward(
        &self,
        window: &Window,
        location: Point<f64, Logical>,
    ) -> Vec<(Window, [Edge; 2])> {
        let geo = self.space.element_geometry(window).unwrap();
        let near = |p: f64, start: i32, len: i32| p < (start + len / 2) as f64;
        let near = [
            near(location.x, geo.loc.x, geo.size.w),
            near(location.y, geo.loc.y, geo.size.h),
        ];
        let edge = |start: bool| if start { Edge::Start } else { Edge::End };
        [(true, true), (false, true), (true, false), (false, false)]
            .map(|(x, y)| (window.clone(), [edge(near[0] == x), edge(near[1] == y)]))
            .to_vec()
    }

    /// A click on empty space: no window is active any more.
    fn unfocus(&mut self) {
        self.space.elements().for_each(|w| {
            w.set_activated(false);
        });
        self.space.elements().for_each(|w| {
            w.toplevel().unwrap().send_pending_configure();
        });
        if self.active.take().is_some() {
            self.emit("window.focus", &[], None);
        }
        self.refocus();
    }

    /// The button goes on to whatever has the pointer (a program, a bar, the lock), unless
    /// `deliver` is false and nothing of InfinityDesk's own holds the pointer. Whether
    /// something holds the pointer now.
    fn pass_button(
        &mut self,
        button: u32,
        button_state: ButtonState,
        time: InputTime,
        location: Point<f64, Logical>,
        deliver: bool,
        serial: Serial,
    ) -> bool {
        let pointer = self.seat.get_pointer().unwrap();
        // A pen on a program that understands pens: the program gets the tip on its own, but
        // a drag of InfinityDesk's own still needs it.
        if !deliver && !pointer.is_grabbed() {
            return false;
        }
        // Pressed on a bar or the lock (unzoomed): remember where it is on the screen.
        if button_state == ButtonState::Pressed && !pointer.is_grabbed() {
            let all = [Layer::Overlay, Layer::Top, Layer::Bottom, Layer::Background];
            let under = self.surface_under(location);
            let unzoomed = under.filter(|(s, _)| {
                self.lock.is_some()
                    || (self.layer_surface_under(location, &all)).is_some_and(|(l, _)| &l == s)
            });
            self.held_unzoomed = unzoomed.map(|(s, loc)| (s, loc - location + self.pointer_screen));
        }
        let view = self.monitor.canvas.viewport_loc();
        pointer.button(
            self,
            &ButtonEvent {
                button,
                state: button_state,
                serial,
                time,
            },
        );
        pointer.frame(self);
        // Let go: the pointer goes to what is under it again.
        if button_state == ButtonState::Released && self.held_unzoomed.take().is_some() {
            self.pointer_moved(location, time);
        }
        // The view snapped when a pan ended: the canvas moved under the pointer.
        if self.monitor.canvas.viewport_loc() != view {
            let screen = self.pointer_screen;
            self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), time);
        }
        pointer.is_grabbed()
    }

    /// A click (or a finger) on the template menu: a slot chooses it, outside closes the menu.
    pub fn menu_click(&mut self, on_screen: Point<f64, Logical>) {
        let screen = self.monitor.canvas.screen_size();
        match layout::menu_hit(screen, on_screen) {
            Some((t, s)) => self.choose_template(t, Some(s)),
            None if !layout::menu_panel(screen).to_f64().contains(on_screen) => {
                self.monitor.layout_menu = None;
            }
            None => {}
        }
    }

    /// Runs a shortcut's action. Window actions work on the window with the keyboard focus,
    /// navigation starts from the active window (also while a launcher has the keyboard).
    pub fn run(&mut self, action: Action) {
        self.finish_resize_glide();
        let keyboard = self.seat.get_keyboard().unwrap();
        let focused = (keyboard.current_focus()).and_then(|s| self.window_for_surface(&s));
        match action {
            Action::Spawn(command) => crate::spawn(&command, self),
            Action::CloseWindow => {
                if let Some(window) = focused {
                    window.toplevel().unwrap().send_close();
                }
            }
            Action::Fullscreen => {
                if let Some(window) = focused {
                    self.toggle_fullscreen(&window);
                }
            }
            Action::LayoutMenu => self.toggle_layout_menu(focused),
            Action::ScreensOff => self.switch_screens_off(),
            Action::ToggleShortcutsInhibit => {
                if let Some(inhibitor) = self.shortcuts_inhibitor() {
                    match inhibitor.is_active() {
                        true => inhibitor.inactivate(),
                        false => inhibitor.activate(),
                    }
                }
            }
            Action::Quit => self.loop_signal.stop(),
            Action::Lua(f) => self.call_lua(&f, mlua::MultiValue::new(), "key binding"),
            // Moving around ends fullscreen first.
            action => {
                self.end_fullscreen();
                // These set a view of their own: the overview is over. (Mod+arrow chooses in it.)
                if matches!(
                    action,
                    Action::Center
                        | Action::Align
                        | Action::Pan(_)
                        | Action::ZoomIn
                        | Action::ZoomOut
                ) {
                    self.end_overview();
                }
                match action {
                    Action::Focus(dir) => self.focus_in(dir),
                    Action::Swap(dir) => self.swap_in(dir),
                    Action::Resize(dir) => self.resize_in(dir),
                    Action::Pan(dir) => self.pan(dir),
                    Action::ZoomIn => self.zoom_by(true),
                    Action::ZoomOut => self.zoom_by(false),
                    Action::Center => self.center_cluster(),
                    Action::Align => self.align_cluster(),
                    Action::Overview => self.toggle_overview(),
                    Action::RecentWindows => self.switch_recent(),
                    _ => {}
                }
            }
        }
    }

    /// What a mouse button or scrolling is bound to in the config. Bindings without a modifier
    /// only act on empty canvas: over a window, the program gets the click.
    fn mouse_bind(&self, key: Key, mods: &ModifiersState, empty: bool) -> Option<Action> {
        let any_mod = mods.logo || mods.alt || mods.ctrl || mods.shift;
        let action = self.config.bound(key, mods)?;
        (any_mod || empty).then(|| action.clone())
    }

    /// The pointer is over nothing but the canvas (no window, no bar), and nothing else is going on.
    fn on_empty_canvas(&self) -> bool {
        let pointer = self.seat.get_pointer().unwrap();
        let pos = pointer.current_location();
        !pointer.is_grabbed()
            && self.lock.is_none()
            && self.monitor.fullscreen.is_none()
            && self.space.element_under(pos).is_none()
            && self.layer_surface_under(pos, self.upper_layers()).is_none()
    }

    /// Moves the view by `delta` screen pixels; the pointer stays put on the screen.
    fn pan_screen(&mut self, delta: Point<f64, Logical>, time: InputTime) {
        let screen = self.pointer_screen;
        let loc = self.monitor.canvas.viewport_loc() + delta.downscale(self.monitor.canvas.zoom());
        self.monitor.canvas.set_viewport_loc(loc);
        self.pointer_moved(self.monitor.canvas.screen_to_canvas(screen), time);
    }

    /// Touchpad gestures: they work everywhere, also over windows (apps get none of them).
    /// Not while a drag or fullscreen is going on.
    fn gesture_begins(&mut self, gesture: Gesture) {
        let busy = self.seat.get_pointer().unwrap().is_grabbed()
            || self.monitor.fullscreen.is_some()
            || self.lock.is_some();
        self.gesture = (!busy).then_some(gesture);
    }

    /// Moves the pointer to a canvas position and updates what is under it.
    /// Returns the surface now under the pointer (with its place on the canvas).
    pub fn pointer_moved(
        &mut self,
        pos: Point<f64, Logical>,
        time: InputTime,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.pointer_screen = self.monitor.canvas.canvas_to_screen(pos);
        let pointer = self.seat.get_pointer().unwrap();
        let mut under = self.surface_under(pos);
        self.pointer_under = under.clone();
        // A button held on a bar or the lock: outside of the program's surfaces, it still gets the
        // pointer in screen pixels (the grab would go on from the last spot in canvas pixels).
        if let Some((held, origin)) = (self.held_unzoomed.as_ref()).filter(|(s, _)| s.is_alive())
            && !(under.as_ref()).is_some_and(|(s, _)| s.id().same_client_as(&held.id()))
        {
            under = Some((held.clone(), pos - self.pointer_screen + *origin));
        }
        let serial = SERIAL_COUNTER.next_serial();
        let motion = MotionEvent {
            location: pos,
            serial,
            time,
        };
        pointer.motion(self, under.clone(), &motion);
        pointer.frame(self);
        // A program holding the pointer starts to once it is in its area.
        if let Some((surface, loc)) = &under {
            self.pointer_hold(surface, pos - *loc);
        }

        let screen = self.monitor.canvas.canvas_to_screen(pos);
        let size = self.monitor.canvas.screen_size();
        if let Some(menu) = &mut self.monitor.layout_menu {
            menu.hover = layout::menu_hit(size, screen);
        }
        if !self.asking.is_empty() {
            self.ask_hover = self.arrow_at(screen);
        }

        // Show which edges a click would grab (a running drag keeps its own).
        if !pointer.is_grabbed() {
            let mods = self.seat.get_keyboard().unwrap().modifier_state();
            let on_layer = (self.layer_surface_under(pos, self.upper_layers())).is_some();
            let free = self.monitor.layout_menu.is_none()
                && self.asking.is_empty()
                && self.monitor.fullscreen.is_none()
                && self.lock.is_none();
            let hint = match !self.config.mod_key().held(&mods) && !on_layer && free {
                true => self.borders_under(pos),
                false => Vec::new(),
            };
            self.set_resize_hint(hint, mods.shift);
        }
        under
    }
}

/// How far a scroll event goes along `axis`, in pixels (a wheel notch counts as `WHEEL_NOTCH`).
fn scroll_amount<I: InputBackend>(event: &impl PointerAxisEvent<I>, axis: Axis) -> f64 {
    (event.amount(axis))
        .unwrap_or_else(|| event.amount_v120(axis).unwrap_or(0.0) * WHEEL_NOTCH / 120.0)
}
