//! Touchscreens. A finger stays with what it touched first until it lifts: programs get it as
//! touch (all fingers, for their own gestures), and touching a window or bar focuses it like a
//! click. One finger on the empty canvas pans the view. The touchscreen covers the monitor the
//! pointer is on.

use smithay::{
    backend::input::{AbsolutePositionEvent, Event, InputBackend, InputTime, TouchEvent},
    input::touch::{DownEvent, MotionEvent, UpEvent},
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::shell::wlr_layer::Layer,
};

use crate::InfinityDesk;

impl InfinityDesk {
    /// Where a finger is on the screen.
    fn finger<I: InputBackend>(
        &self,
        event: &impl AbsolutePositionEvent<I>,
    ) -> Point<f64, Logical> {
        event.position_transformed(self.monitor.canvas.screen_size())
    }

    pub fn touch_down<I: InputBackend>(&mut self, event: I::TouchDownEvent) {
        let on_screen = self.finger(&event);
        let pos = self.monitor.canvas.screen_to_canvas(on_screen);
        if self.lock.is_none() {
            if !self.asking.is_empty() {
                self.choose_place(self.arrow_at(on_screen));
                return;
            }
            if self.monitor.layout_menu.is_some() {
                self.menu_click(on_screen);
                return;
            }
            let upper = self.upper_layers();
            let on_layer = self.layer_surface_under(pos, upper).is_some();
            let window = (self.space.element_under(pos)).map(|(w, _)| w.clone());
            if !on_layer && window.is_none() {
                // The empty canvas (the wallpaper and desktop widgets get no finger).
                self.click_layer(pos, &[Layer::Bottom, Layer::Background]);
                if self.touch_pan.is_none() {
                    self.touch_pan = Some((event.slot(), pos));
                }
                return;
            }
            self.click_layer(pos, upper);
            if let Some(window) = window.filter(|_| !on_layer) {
                if self.monitor.overview.is_some() {
                    self.choose_in_overview(&window);
                    return;
                }
                self.focus_window(&window);
            }
        }
        let under = self.surface_under(pos);
        let touch = self.seat.get_touch().unwrap();
        let down = DownEvent {
            slot: event.slot(),
            location: pos,
            serial: SERIAL_COUNTER.next_serial(),
            time: event.time(),
        };
        touch.down(self, under, &down);
        self.fingers.push((event.slot(), pos));
    }

    pub fn touch_motion<I: InputBackend>(&mut self, event: I::TouchMotionEvent) {
        let on_screen = self.finger(&event);
        if let Some((slot, held)) = self.touch_pan
            && slot == event.slot()
        {
            // The spot it holds stays under the finger.
            let view = held - on_screen.downscale(self.monitor.canvas.zoom());
            self.monitor.canvas.set_viewport_loc(view);
            return;
        }
        let pos = self.monitor.canvas.screen_to_canvas(on_screen);
        if let Some(finger) = self.fingers.iter_mut().find(|(s, _)| *s == event.slot()) {
            finger.1 = pos;
        }
        let under = self.surface_under(pos);
        let touch = self.seat.get_touch().unwrap();
        let motion = MotionEvent {
            slot: event.slot(),
            location: pos,
            time: event.time(),
        };
        touch.motion(self, under, &motion);
    }

    pub fn touch_up<I: InputBackend>(&mut self, event: I::TouchUpEvent) {
        if self
            .touch_pan
            .is_some_and(|(slot, ..)| slot == event.slot())
        {
            self.touch_pan = None;
            self.snap_view();
            return;
        }
        self.fingers.retain(|(s, _)| *s != event.slot());
        let touch = self.seat.get_touch().unwrap();
        let up = UpEvent {
            slot: event.slot(),
            serial: SERIAL_COUNTER.next_serial(),
            time: event.time(),
        };
        touch.up(self, &up);
    }

    /// All fingers are taken away from the programs (the touchscreen says so, or the lock).
    /// Smithay cancels only fingers with an event since the last frame: each gets one in place.
    pub fn touch_cancel(&mut self) {
        self.touch_pan = None;
        let touch = self.seat.get_touch().unwrap();
        for (slot, location) in std::mem::take(&mut self.fingers) {
            let time = InputTime::now();
            touch.motion(
                self,
                None,
                &MotionEvent {
                    slot,
                    location,
                    time,
                },
            );
        }
        touch.cancel(self);
    }
}
