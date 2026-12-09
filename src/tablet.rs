//! Graphics tablets. A program that understands pens (Krita, GIMP and most GTK and Qt programs)
//! gets the pen with pressure and tilt; for all others the pen is the mouse: the tip is the left
//! button, the pen's buttons right and middle. Either way the pointer follows the pen (on the
//! monitor it is on), and InfinityDesk's own clicks work with it (borders, Mod+drag, menus).

use smithay::{
    backend::input::{
        ButtonState, Device, DeviceCapability, Event, InputBackend, InputTime, ProximityState,
        TabletToolButtonEvent, TabletToolEvent, TabletToolProximityEvent, TabletToolTipEvent,
        TabletToolTipState,
    },
    input::tablet::{
        TabletDescriptor, TabletSeatTrait,
        tool::{
            AxisFrame, ButtonEvent, DownEvent, GrabStartData, MotionEvent, ProximityInEvent,
            ProximityOutEvent, TabletToolGrab, TabletToolHandle, TabletToolInnerHandle, UpEvent,
        },
    },
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{IsAlive, Logical, Point, SERIAL_COUNTER},
};

use crate::{InfinityDesk, input::BTN_LEFT};

/// The program under the pen, with its place on the canvas.
type Under = Option<(WlSurface, Point<f64, Logical>)>;

/// The pen's buttons as the mouse: the lower one right, the upper one middle.
const BUTTONS: [(u32, u32); 2] = [(0x14b, 0x111), (0x14c, 0x112)];

impl InfinityDesk {
    /// The pen comes near the tablet or leaves it.
    pub fn pen_proximity<I: InputBackend>(&mut self, event: I::TabletToolProximityEvent) {
        let seat = self.seat.tablet_seat();
        let desc = TabletDescriptor::from(&event.device());
        let dh = self.display_handle.clone();
        let tablet = (seat.get_tablet(&desc)).unwrap_or_else(|| seat.add_wp_tablet(&dh, &desc));
        if seat.get_tool(&event.tool()).is_none() {
            seat.add_wp_tool_with_grab(self, &dh, &event.tool(), || Box::new(PenGrab));
        }
        let (time, serial) = (event.time(), SERIAL_COUNTER.next_serial());
        match event.state() {
            ProximityState::In => {
                let (location, focus) = self.pen_point(&event, time);
                let Some(tool) = seat.get_tool(&event.tool()) else {
                    return;
                };
                let axis = Some(axis_frame(&event));
                tool.proximity_in(
                    self,
                    focus,
                    tablet,
                    &ProximityInEvent {
                        location,
                        axis,
                        serial,
                        time,
                    },
                );
                tool.frame(self, time);
            }
            ProximityState::Out => {
                self.pen_held = None;
                let Some(tool) = seat.get_tool(&event.tool()) else {
                    return;
                };
                tool.proximity_out(self, &ProximityOutEvent { serial, time });
                tool.frame(self, time);
            }
        }
    }

    /// The pointer follows the pen. Returns where the pen is on the canvas, and the program
    /// under it if that understands pens (and InfinityDesk is not dragging something).
    fn pen_point<I: InputBackend>(
        &mut self,
        event: &impl TabletToolEvent<I>,
        time: InputTime,
    ) -> (Point<f64, Logical>, Under) {
        let canvas = &self.monitor.canvas;
        let pos = canvas.screen_to_canvas(event.position_transformed(canvas.screen_size()));
        let under = self.pointer_moved(pos, time);
        if let Some(held) = (self.pen_held.clone()).filter(|(s, _)| s.alive()) {
            return (pos, Some(held));
        }
        let tool = self.seat.tablet_seat().get_tool(&event.tool());
        let grabbed = self.seat.get_pointer().unwrap().is_grabbed();
        let takes =
            |(surface, _): &(WlSurface, _)| tool.as_ref().is_some_and(|t| takes_pens(t, surface));
        (pos, under.filter(|u| !grabbed && takes(u)))
    }

    /// The pen moves (or its pressure, tilt and the like change).
    pub fn pen_moved<I: InputBackend>(
        &mut self,
        event: &impl TabletToolEvent<I>,
        time: InputTime,
    ) -> Option<(TabletToolHandle<Self>, Under)> {
        let (location, focus) = self.pen_point(event, time);
        let tool = self.seat.tablet_seat().get_tool(&event.tool())?;
        tool.axis(self, axis_frame(event));
        let serial = SERIAL_COUNTER.next_serial();
        tool.motion(
            self,
            focus.clone(),
            &MotionEvent {
                location,
                serial,
                time,
            },
        );
        tool.frame(self, time);
        Some((tool, focus))
    }

    /// The tip touches the tablet or lifts.
    pub fn pen_tip<I: InputBackend>(&mut self, event: I::TabletToolTipEvent) {
        let time = event.time();
        // The tip often comes with a new position, without a motion of its own.
        let Some((tool, focus)) = self.pen_moved(&event, time) else {
            return;
        };
        let serial = SERIAL_COUNTER.next_serial();
        match event.tip_state() {
            TabletToolTipState::Down if focus.is_some() => {
                // InfinityDesk's own clicks first (focus, borders, Mod+drag).
                if !self.button_with(BTN_LEFT, ButtonState::Pressed, time, false) {
                    self.pen_held = focus;
                    tool.down(self, &DownEvent { serial, time });
                }
            }
            TabletToolTipState::Down => self.pointer_button(BTN_LEFT, ButtonState::Pressed, time),
            TabletToolTipState::Up => {
                let program = self.pen_held.take().is_some();
                if program {
                    tool.up(self, &UpEvent { serial, time });
                }
                self.button_with(BTN_LEFT, ButtonState::Released, time, !program);
            }
        }
        tool.frame(self, time);
    }

    /// A button on the pen.
    pub fn pen_button<I: InputBackend>(&mut self, event: I::TabletToolButtonEvent) {
        let Some(tool) = self.seat.tablet_seat().get_tool(&event.tool()) else {
            return;
        };
        let time = event.time();
        let pointer = self.seat.get_pointer().unwrap();
        let on_program = (pointer.current_focus()).is_some_and(|s| takes_pens(&tool, &s));
        if self.pen_held.is_some() || (on_program && !pointer.is_grabbed()) {
            let serial = SERIAL_COUNTER.next_serial();
            let (button, state) = (event.button(), event.button_state());
            tool.button(
                self,
                &ButtonEvent {
                    serial,
                    button,
                    state,
                    time,
                },
            );
            tool.frame(self, time);
        } else if let Some(&(_, mouse)) = BUTTONS.iter().find(|(pen, _)| *pen == event.button()) {
            self.pointer_button(mouse, event.button_state(), time);
        }
    }

    /// A tablet is unplugged; once none is left, its pens go too.
    pub fn tablet_removed(&mut self, device: &impl Device) {
        if device.has_capability(DeviceCapability::TabletTool) {
            let seat = self.seat.tablet_seat();
            seat.remove_tablet(&TabletDescriptor::from(device));
            if seat.count_tablets() == 0 {
                seat.clear_tools();
            }
        }
    }
}

/// Smithay's default for a pen, without its own grab while the tip is down: at rev 33323a9 that
/// one takes the same lock twice (`TabletToolInnerHandle::set_grab`) and InfinityDesk freezes.
/// `pen_held` keeps the pen on the program instead.
struct PenGrab;

impl TabletToolGrab<InfinityDesk> for PenGrab {
    fn start_data(&self) -> &GrabStartData<InfinityDesk> {
        unreachable!("only asked of a grab that was set")
    }

    fn proximity_in(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &ProximityInEvent,
    ) {
        handle.proximity_in(data, focus, event);
    }

    fn proximity_out(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        event: &ProximityOutEvent,
    ) {
        handle.proximity_out(data, event);
    }

    fn motion(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, focus, event);
    }

    fn down(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        event: &DownEvent,
    ) {
        handle.down(data, event);
    }

    fn up(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        event: &UpEvent,
    ) {
        handle.up(data, event);
    }

    fn button(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
    }

    fn axis(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        frame: AxisFrame,
    ) {
        handle.axis(data, frame);
    }

    fn frame(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut TabletToolInnerHandle<'_, InfinityDesk>,
        time: InputTime,
    ) {
        handle.frame(data, time);
    }

    fn unset(&mut self, _data: &mut InfinityDesk) {}
}

/// Whether the program of `surface` understands pens (it asked for this pen).
fn takes_pens(tool: &TabletToolHandle<InfinityDesk>, surface: &WlSurface) -> bool {
    (surface.client()).is_some_and(|c| tool.client_tools(&c).next().is_some())
}

/// Pressure, tilt and the like, where they changed.
fn axis_frame<I: InputBackend>(event: &impl TabletToolEvent<I>) -> AxisFrame {
    AxisFrame {
        pressure: event.pressure_has_changed().then(|| event.pressure()),
        distance: event.distance_has_changed().then(|| event.distance()),
        tilt: event.tilt_has_changed().then(|| event.tilt()),
        rotation: event.rotation_has_changed().then(|| event.rotation()),
        slider: event.slider_has_changed().then(|| event.slider_position()),
        wheel: (event.wheel_has_changed())
            .then(|| (event.wheel_delta(), event.wheel_delta_discrete())),
    }
}
