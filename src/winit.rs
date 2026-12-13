//! Nested backend: InfinityDesk runs as a window inside the current session.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smithay::{
    backend::{
        renderer::damage::OutputDamageTracker,
        winit::{self, WinitEvent},
    },
    input::pointer::{CursorIcon, CursorImageStatus},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            EventLoop,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
    },
    utils::{Clock, IsAlive, Monotonic, Transform},
    wayland::presentation::Refresh,
};

use crate::{
    InfinityDesk,
    cursor::drawn_pointer,
    monitor::{FALLBACK_FRAME, FALLBACK_REFRESH},
    render::{Scene, bar_elements, desk_elements, dnd_icon_elements, lock_elements},
    screencopy::make_copies,
};

pub fn init_winit(
    event_loop: &mut EventLoop<InfinityDesk>,
    state: &mut InfinityDesk,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut backend, winit) = winit::init()?;

    let mode = Mode {
        size: backend.window_size(),
        refresh: FALLBACK_REFRESH,
    };

    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "InfinityDesk".into(),
            model: "Winit".into(),
            serial_number: "Unknown".into(),
        },
    );
    // Nested, only the scale from the config counts: the host decides size and orientation.
    let scale = state.config.output(&output.name()).scale;
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        Some(Scale::Fractional(scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.add_output(output.clone());

    let mut damage_tracker = OutputDamageTracker::from_output(&output);
    let mut scene = Scene::new(backend.renderer());
    // Shared with the timer that looks again when nothing changed (see `Redraw`).
    let shared = Rc::new(RefCell::new(backend));
    let look_again_planned = Rc::new(Cell::new(false));
    let handle = event_loop.handle();
    let mut bar_buffers = Vec::new();
    // The back buffer has no age before the first frame, or after drawing a screenshot (asking
    // EGL then logs an error).
    let mut age_unknown = true;
    // Pointer image currently shown by the host.
    let mut cursor = Some(CursorIcon::Default);

    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| match event {
            WinitEvent::Resized { size, .. } => {
                output.change_current_state(
                    Some(Mode {
                        size,
                        refresh: FALLBACK_REFRESH,
                    }),
                    None,
                    None,
                    None,
                );
                state.output_changed(&output);
            }
            WinitEvent::Input(event) => state.process_input_event(event),
            WinitEvent::Redraw => {
                let mut backend = shared.borrow_mut();
                // Only redraw what changed since this back buffer was last used.
                let age = match age_unknown {
                    true => 0,
                    false => backend.buffer_age().unwrap_or(0),
                };
                age_unknown = false;
                state.step_animations();
                // The nested window looks again after each frame anyway.
                state.release_timed(FALLBACK_FRAME);
                let bars = state.bars();
                let outlines = state.outlines();
                let offsets = state.window_offsets();
                if state.redraw_all {
                    state.redraw_all = false;
                    damage_tracker = OutputDamageTracker::from_output(&output);
                }
                // Ours (resize arrows), else what the app asks for: the host draws named ones,
                // hides it for us, and a pointer the app drew is drawn here.
                let ours = state.cursor;
                let (wanted, drawn) = match &state.client_cursor {
                    _ if ours != CursorIcon::Default => (Some(ours), None),
                    CursorImageStatus::Named(icon) => (Some(*icon), None),
                    CursorImageStatus::Hidden => (None, None),
                    CursorImageStatus::Surface(s) if s.alive() => (None, Some(s.clone())),
                    CursorImageStatus::Surface(_) => (Some(ours), None),
                };
                if wanted != cursor {
                    cursor = wanted;
                    backend.window().set_cursor_visible(cursor.is_some());
                    if let Some(icon) = cursor {
                        backend.window().set_cursor(icon.into());
                    }
                }
                let mut elements = Vec::new();
                let mut drawn_cursor = 0;
                let damage = match backend.bind() {
                    Ok((renderer, mut framebuffer)) => {
                        let scale = output.current_scale().fractional_scale();
                        if let Some(surface) = &drawn {
                            elements =
                                drawn_pointer(renderer, surface, state.pointer_screen, scale);
                            drawn_cursor = elements.len();
                        }
                        if state.lock.is_some() {
                            elements.extend(lock_elements(renderer, &output, state.lock_surface()));
                        } else {
                            let icon = state.dnd_icon.as_ref();
                            let pointer = state.pointer_screen;
                            elements.extend(dnd_icon_elements(renderer, icon, pointer, scale));
                            if let Some(look) = state.notice_look(scale) {
                                let size = state.monitor.canvas.screen_size();
                                elements.extend(state.notice.elements(renderer, look, size));
                            }
                            elements.extend(bar_elements(&mut bar_buffers, &bars, scale));
                            elements.extend(desk_elements(
                                renderer,
                                &output,
                                &state.space,
                                &state.monitor.canvas,
                                &mut scene,
                                &state.config,
                                state.upper_layers(),
                                &offsets,
                                &outlines,
                                state.fullscreen_window(),
                                state.monitor.grid.alpha,
                            ));
                        }
                        damage_tracker
                            .render_output(
                                renderer,
                                &mut framebuffer,
                                age,
                                &elements,
                                state.background(),
                            )
                            .map(|result| (result.damage.cloned(), result.states))
                            .inspect_err(|err| tracing::error!("rendering failed: {err:?}"))
                            .ok()
                    }
                    Err(err) => {
                        tracing::error!("binding the back buffer failed: {err:?}");
                        None
                    }
                };
                let changed = matches!(damage, Some((Some(_), _)));
                let shown = match damage {
                    Some((Some(damage), states)) => {
                        let mut feedback = state.presentation_feedback(&output, Some(&states));
                        let shown = (backend.submit(Some(&damage)))
                            .inspect_err(|err| {
                                tracing::warn!("submitting the frame failed: {err:?}")
                            })
                            .is_ok();
                        // The host shows it with its next frame; when exactly, it does not say.
                        if shown {
                            let now = Clock::<Monotonic>::new().now();
                            feedback.presented(now, Refresh::Unknown, 0, Kind::Vsync);
                        }
                        shown
                    }
                    // Nothing changed: nothing to show.
                    Some((None, _)) => true,
                    None => false,
                };
                match shown {
                    true => state.lock_shown(&output),
                    // The next frame must not count as unchanged.
                    false => state.redraw_all = true,
                }
                // The host draws the pointer (screenshots are without it), except one the app drew.
                let background = state.background();
                // After a copy the window's back buffer is no longer current: its age is unknown.
                age_unknown = make_copies(
                    &mut state.screencopies,
                    backend.renderer(),
                    &output,
                    &elements,
                    drawn_cursor,
                    background,
                    changed,
                );
                state.send_frames(&output);
                if changed {
                    // Showing the frame waits for the host's next one, so this does not spin.
                    backend.window().request_redraw();
                } else if !look_again_planned.get() {
                    // Nothing changed: look again after about one frame instead of right away,
                    // like the standalone session. Otherwise the loop spins, and programs get
                    // more frame callbacks than frames (niri does the same).
                    look_again_planned.set(true);
                    let (shared, planned) = (shared.clone(), look_again_planned.clone());
                    let timer = Timer::from_duration(FALLBACK_FRAME);
                    let inserted = handle.insert_source(timer, move |_, _, _| {
                        planned.set(false);
                        shared.borrow().window().request_redraw();
                        TimeoutAction::Drop
                    });
                    if inserted.is_err() {
                        look_again_planned.set(false);
                        backend.window().request_redraw();
                    }
                }
            }
            WinitEvent::CloseRequested => state.loop_signal.stop(),
            _ => (),
        })?;

    Ok(())
}
