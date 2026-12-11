//! Without a screen (`--headless`), for tests: made-up outputs (1920×1080, or the size from the
//! config), `headless` and, with `--headless 2`, also `headless-2` and so on. Nothing is drawn,
//! and programs get their frame callbacks 60 times a second as on a real screen. Tests look and
//! steer through `infinitydesk msg` (see `tests/headless.rs`).

use smithay::{
    backend::input::InputTime,
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            EventLoop,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
    },
    utils::{Clock, Monotonic, Transform},
    wayland::presentation::Refresh,
};

use crate::{
    InfinityDesk,
    monitor::{FALLBACK_FRAME, FALLBACK_REFRESH},
};

pub fn init_headless(
    event_loop: &mut EventLoop<InfinityDesk>,
    state: &mut InfinityDesk,
    count: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    for i in 1..=count {
        let name = match i {
            1 => "headless".to_string(),
            _ => format!("headless-{i}"),
        };
        add_output(state, name);
    }

    state.headless = true;
    // The pointer starts in the middle of the first screen.
    state.pointer_moved(state.monitor.canvas.viewport_center(), InputTime::now());

    // What a frame does, without drawing it.
    let frame = FALLBACK_FRAME;
    event_loop
        .handle()
        .insert_source(Timer::immediate(), move |_, _, state| {
            state.step_animations();
            state.release_timed(frame);
            let outputs: Vec<Output> = match state.screens_off {
                true => Vec::new(),
                false => (state.monitor.outputs())
                    .filter(|o| !state.powered_off.contains(o))
                    .cloned()
                    .collect(),
            };
            for output in &outputs {
                state.lock_shown(output);
                // As if it were on the screen now.
                let mut feedback = state.presentation_feedback(output, None);
                let now = Clock::<Monotonic>::new().now();
                feedback.presented(now, Refresh::fixed(frame), 0, Kind::empty());
                state.send_frames(output);
            }
            TimeoutAction::ToDuration(frame)
        })?;
    Ok(())
}

pub fn add_output(state: &mut InfinityDesk, name: String) {
    // The size is fixed from the start, so tests know it; the scale can change.
    let settings = state.config.output(&name);
    let size = (settings.mode).map_or((1920, 1080), |m| (m.width, m.height));
    let mode = Mode {
        size: size.into(),
        refresh: FALLBACK_REFRESH,
    };
    let output = Output::new(
        name,
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "InfinityDesk".into(),
            model: "Headless".into(),
            serial_number: "Unknown".into(),
        },
    );
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Fractional(settings.scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.add_output(output);
}
