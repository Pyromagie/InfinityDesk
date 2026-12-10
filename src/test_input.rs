//! Made-up mouse, keyboard, pen, touchscreen and monitor plugs for the end-to-end tests (`--headless` only): `infinitydesk msg
//! input '<event>'` acts like a real device.

use std::path::PathBuf;

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisRelativeDirection, AxisSource, ButtonState, Device,
        DeviceCapability, Event, InputBackend, InputEvent, InputTime, KeyState, KeyboardKeyEvent,
        Keycode, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, ProximityState,
        TabletToolAxisEvent, TabletToolButtonEvent, TabletToolCapabilities, TabletToolDescriptor,
        TabletToolEvent, TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState,
        TabletToolType, TouchCancelEvent, TouchDownEvent, TouchEvent, TouchFrameEvent,
        TouchMotionEvent, TouchSlot, TouchUpEvent, UnusedEvent,
    },
    utils::{Logical, Point},
};

use crate::InfinityDesk;

impl InfinityDesk {
    /// One or more events, separated by `;`:
    /// - `move <dx> <dy>` (pixels on the screen), `scroll <x> <y>` (notches)
    /// - `button <left|right> <down|up>`, `key <code> <down|up>` (linux/input-event-codes.h)
    /// - `pen <in|out|move|down|up|button-down|button-up> <x> <y>`: a pen on a tablet that covers
    ///   the screen, at x, y on the screen (`down` with half the pressure)
    /// - `touch <down|move|up> <finger> <x> <y>` (then `touch frame 0 0 0`), `touch cancel 0 0 0`: a
    ///   touchscreen over the screen
    /// - `plug <name>`, `unplug <name>`: a monitor is connected or disconnected
    pub fn test_input(&mut self, events: &str) -> Result<String, String> {
        for text in events.split(';') {
            match text.trim().split_once(' ') {
                Some(("plug", name)) => {
                    if self.monitor.outputs().any(|o| o.name() == name) {
                        return Err(format!("{name} is plugged in already"));
                    }
                    crate::headless::add_output(self, name.to_string());
                    continue;
                }
                Some(("unplug", name)) => {
                    let output = self.monitor.outputs().find(|o| o.name() == name).cloned();
                    self.remove_output(&output.ok_or("no such monitor")?);
                    continue;
                }
                _ => {}
            }
            let event = parse(text).ok_or_else(|| format!("unknown input: {text}"))?;
            self.process_input_event(event);
        }
        Ok(String::new())
    }
}

fn parse(text: &str) -> Option<InputEvent<TestInput>> {
    let words: Vec<&str> = text.split_whitespace().collect();
    // Real numbers only: NaN or infinity would stay in the pointer's place.
    let number = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
    let point = |x: &str, y: &str| Some(Point::from((number(x)?, number(y)?)));
    let down = |word: &str| match word {
        "down" => Some(true),
        "up" => Some(false),
        _ => None,
    };
    Some(match words[..] {
        ["move", x, y] => InputEvent::PointerMotion {
            event: Motion(point(x, y)?),
        },
        ["scroll", x, y] => InputEvent::PointerAxis {
            event: Scroll(point(x, y)?),
        },
        ["button", button, state] => InputEvent::PointerButton {
            event: Button {
                code: match button {
                    "left" => 0x110,
                    "right" => 0x111,
                    "middle" => 0x112,
                    _ => return None,
                },
                down: down(state)?,
            },
        },
        ["key", code, state] => InputEvent::Keyboard {
            event: Key {
                // Key codes are 16 bits (xkb adds 8 to them).
                code: code.parse::<u16>().ok()?.into(),
                down: down(state)?,
            },
        },
        ["pen", what, x, y] => {
            let event = Pen {
                what: what.to_string(),
                at: point(x, y)?,
            };
            match what {
                "in" | "out" => InputEvent::TabletToolProximity { event },
                "move" => InputEvent::TabletToolAxis { event },
                "down" | "up" => InputEvent::TabletToolTip { event },
                "button-down" | "button-up" => InputEvent::TabletToolButton { event },
                _ => return None,
            }
        }
        ["touch", what, slot, x, y] => {
            let event = Touch {
                slot: slot.parse().ok()?,
                at: point(x, y)?,
            };
            match what {
                "down" => InputEvent::TouchDown { event },
                "move" => InputEvent::TouchMotion { event },
                "up" => InputEvent::TouchUp { event },
                "frame" => InputEvent::TouchFrame { event },
                "cancel" => InputEvent::TouchCancel { event },
                _ => return None,
            }
        }
        _ => return None,
    })
}

struct TestInput;

impl InputBackend for TestInput {
    type Device = TestDevice;
    type KeyboardKeyEvent = Key;
    type PointerAxisEvent = Scroll;
    type PointerButtonEvent = Button;
    type PointerMotionEvent = Motion;
    type PointerMotionAbsoluteEvent = UnusedEvent;
    type GestureSwipeBeginEvent = UnusedEvent;
    type GestureSwipeUpdateEvent = UnusedEvent;
    type GestureSwipeEndEvent = UnusedEvent;
    type GesturePinchBeginEvent = UnusedEvent;
    type GesturePinchUpdateEvent = UnusedEvent;
    type GesturePinchEndEvent = UnusedEvent;
    type GestureHoldBeginEvent = UnusedEvent;
    type GestureHoldEndEvent = UnusedEvent;
    type TouchDownEvent = Touch;
    type TouchUpEvent = Touch;
    type TouchMotionEvent = Touch;
    type TouchCancelEvent = Touch;
    type TouchFrameEvent = Touch;
    type TabletToolAxisEvent = Pen;
    type TabletToolProximityEvent = Pen;
    type TabletToolTipEvent = Pen;
    type TabletToolButtonEvent = Pen;
    type SwitchToggleEvent = UnusedEvent;
    type SpecialEvent = ();
}

#[derive(PartialEq, Eq, Hash)]
struct TestDevice;

impl Device for TestDevice {
    fn id(&self) -> String {
        "test".into()
    }

    fn name(&self) -> String {
        "test".into()
    }

    fn has_capability(&self, capability: DeviceCapability) -> bool {
        matches!(
            capability,
            DeviceCapability::Keyboard | DeviceCapability::Pointer
        )
    }

    fn usb_id(&self) -> Option<(u32, u32)> {
        None
    }

    fn syspath(&self) -> Option<PathBuf> {
        None
    }
}

struct Motion(Point<f64, Logical>);
struct Scroll(Point<f64, Logical>);
struct Button {
    code: u32,
    down: bool,
}
struct Key {
    code: u32,
    down: bool,
}
struct Touch {
    slot: u32,
    at: Point<f64, Logical>,
}
struct Pen {
    what: String,
    at: Point<f64, Logical>,
}

macro_rules! event {
    ($($name:ident)*) => {$(
        impl Event<TestInput> for $name {
            fn time(&self) -> InputTime {
                InputTime::now()
            }

            fn device(&self) -> TestDevice {
                TestDevice
            }
        }
    )*};
}
event!(Motion Scroll Button Key Pen Touch);

impl PointerMotionEvent<TestInput> for Motion {
    fn delta_x(&self) -> f64 {
        self.0.x
    }

    fn delta_y(&self) -> f64 {
        self.0.y
    }

    fn delta_x_unaccel(&self) -> f64 {
        self.0.x
    }

    fn delta_y_unaccel(&self) -> f64 {
        self.0.y
    }
}

impl PointerAxisEvent<TestInput> for Scroll {
    fn amount(&self, _axis: Axis) -> Option<f64> {
        None
    }

    fn amount_v120(&self, axis: Axis) -> Option<f64> {
        Some(match axis {
            Axis::Horizontal => self.0.x * 120.0,
            Axis::Vertical => self.0.y * 120.0,
        })
    }

    fn source(&self) -> AxisSource {
        AxisSource::Wheel
    }

    fn relative_direction(&self, _axis: Axis) -> AxisRelativeDirection {
        AxisRelativeDirection::Identical
    }
}

impl PointerButtonEvent<TestInput> for Button {
    fn button_code(&self) -> u32 {
        self.code
    }

    fn state(&self) -> ButtonState {
        match self.down {
            true => ButtonState::Pressed,
            false => ButtonState::Released,
        }
    }
}

impl KeyboardKeyEvent<TestInput> for Key {
    fn key_code(&self) -> Keycode {
        // XKB counts 8 higher.
        (self.code + 8).into()
    }

    fn state(&self) -> KeyState {
        match self.down {
            true => KeyState::Pressed,
            false => KeyState::Released,
        }
    }

    fn count(&self) -> u32 {
        1
    }
}

impl AbsolutePositionEvent<TestInput> for Pen {
    fn x(&self) -> f64 {
        self.at.x
    }

    fn y(&self) -> f64 {
        self.at.y
    }

    // Already on the screen.
    fn x_transformed(&self, _width: i32) -> f64 {
        self.at.x
    }

    fn y_transformed(&self, _height: i32) -> f64 {
        self.at.y
    }
}

impl TabletToolEvent<TestInput> for Pen {
    fn tool(&self) -> TabletToolDescriptor {
        TabletToolDescriptor {
            tool_type: TabletToolType::Pen,
            hardware_serial: 1,
            hardware_id_wacom: 1,
            capabilities: TabletToolCapabilities::PRESSURE,
        }
    }

    fn delta_x(&self) -> f64 {
        0.0
    }

    fn delta_y(&self) -> f64 {
        0.0
    }

    fn distance(&self) -> f64 {
        0.0
    }

    fn distance_has_changed(&self) -> bool {
        false
    }

    fn pressure(&self) -> f64 {
        0.5
    }

    fn pressure_has_changed(&self) -> bool {
        self.what == "down"
    }

    fn slider_position(&self) -> f64 {
        0.0
    }

    fn slider_has_changed(&self) -> bool {
        false
    }

    fn tilt_x(&self) -> f64 {
        0.0
    }

    fn tilt_x_has_changed(&self) -> bool {
        false
    }

    fn tilt_y(&self) -> f64 {
        0.0
    }

    fn tilt_y_has_changed(&self) -> bool {
        false
    }

    fn rotation(&self) -> f64 {
        0.0
    }

    fn rotation_has_changed(&self) -> bool {
        false
    }

    fn wheel_delta(&self) -> f64 {
        0.0
    }

    fn wheel_delta_discrete(&self) -> i32 {
        0
    }

    fn wheel_has_changed(&self) -> bool {
        false
    }
}

impl TabletToolAxisEvent<TestInput> for Pen {}

impl TabletToolProximityEvent<TestInput> for Pen {
    fn state(&self) -> ProximityState {
        match self.what.as_str() {
            "in" => ProximityState::In,
            _ => ProximityState::Out,
        }
    }
}

impl TabletToolTipEvent<TestInput> for Pen {
    fn tip_state(&self) -> TabletToolTipState {
        match self.what.as_str() {
            "down" => TabletToolTipState::Down,
            _ => TabletToolTipState::Up,
        }
    }
}

/// The lower button on the pen (BTN_STYLUS).
impl TabletToolButtonEvent<TestInput> for Pen {
    fn button(&self) -> u32 {
        0x14b
    }

    fn seat_button_count(&self) -> u32 {
        1
    }

    fn button_state(&self) -> ButtonState {
        match self.what.as_str() {
            "button-down" => ButtonState::Pressed,
            _ => ButtonState::Released,
        }
    }
}

impl AbsolutePositionEvent<TestInput> for Touch {
    fn x(&self) -> f64 {
        self.at.x
    }

    fn y(&self) -> f64 {
        self.at.y
    }

    // Already on the screen.
    fn x_transformed(&self, _width: i32) -> f64 {
        self.at.x
    }

    fn y_transformed(&self, _height: i32) -> f64 {
        self.at.y
    }
}

impl TouchEvent<TestInput> for Touch {
    fn slot(&self) -> TouchSlot {
        Some(self.slot).into()
    }
}

impl TouchDownEvent<TestInput> for Touch {}
impl TouchMotionEvent<TestInput> for Touch {}
impl TouchUpEvent<TestInput> for Touch {}
impl TouchCancelEvent<TestInput> for Touch {}
impl TouchFrameEvent<TestInput> for Touch {}
