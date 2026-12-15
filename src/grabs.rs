//! Pointer drags: moving or resizing windows and clusters, selecting, panning the viewport.

use std::time::Instant;

use smithay::{
    backend::input::ButtonState,
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, CursorIcon, GestureHoldBeginEvent, GestureHoldEndEvent,
        GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent,
        GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
        MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
    },
    output::Output,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

use crate::{
    InfinityDesk,
    canvas::ease_out,
    cluster::{Rect, TOUCH_TOLERANCE, snap_delta, touching},
    input::{BTN_MIDDLE, ZOOM_SPEED},
    resize::{self, Edge, Follow},
    state::Resizing,
};

/// How far the cluster moves: pointer movement, kept inside the canvas, plus snapping (if `snap`).
fn cluster_delta(
    data: &InfinityDesk,
    members: &[DraggedWindow],
    pointer_delta: Point<i32, Logical>,
    snap: bool,
) -> Point<i32, Logical> {
    // Windows closed or hidden on the way no longer count.
    let initial: Vec<Rect> = (members.iter().filter(|m| data.is_shown(&m.window)))
        .map(|m| m.initial_geo)
        .collect();
    let Some(bbox) = initial.iter().copied().reduce(|a, b| a.merge(b)) else {
        return pointer_delta;
    };

    // The whole cluster stays inside the canvas.
    let target = bbox.loc + pointer_delta;
    let clamped = data.monitor.canvas.clamp_window_loc(target, bbox.size);
    let mut delta = pointer_delta + (clamped - target);
    if !snap {
        return delta;
    }

    // Snap to windows outside the cluster.
    let moved: Vec<Rect> = initial
        .iter()
        .map(|r| Rect::new(r.loc + delta, r.size))
        .collect();
    let others: Vec<Rect> = others(data, members).map(|(_, r)| r).collect();
    let threshold = (data.config.snap_threshold / data.monitor.canvas.zoom()).round() as i32;
    delta += snap_delta(&moved, &others, threshold, data.config.gaps);
    delta
}

/// All windows outside the dragged cluster, with their geometry.
fn others<'a>(
    data: &'a InfinityDesk,
    members: &'a [DraggedWindow],
) -> impl Iterator<Item = (Window, Rect)> + 'a {
    data.space
        .elements()
        .filter(|w| !members.iter().any(|m| &m.window == *w))
        .filter_map(|w| Some((w.clone(), data.space.element_geometry(w)?)))
}

/// Windows dragged faster than this (screen pixels per second) pass other windows without snapping.
const SNAP_MAX_SPEED: f64 = 1000.0;
/// Pointer movement (in screen pixels) that still counts as holding still.
const HOLD_TOLERANCE: f64 = 6.0;
/// Pointer movement (in screen pixels) after which it is decided what a resize changes.
const DECIDE_DISTANCE: f64 = 6.0;
/// How far (in screen pixels) a window bumps when it cannot change its size the way it is pulled.
const BUMP: f64 = 16.0;

/// A window being dragged along, with its starting position.
struct DraggedWindow {
    window: Window,
    initial_loc: Point<i32, Logical>,
    initial_geo: Rect,
}

/// Windows are never resized below this (or below what the client asks for).
pub const MIN_WINDOW_SIZE: i32 = 50;

/// Does a window change its size (and not just move) during a resize?
fn changes_size(follow: &[Follow; 2]) -> bool {
    follow
        .iter()
        .any(|f| matches!(f, Follow::Start | Follow::End))
}

/// Tells clients they are being resized interactively (some draw differently meanwhile).
fn set_resizing(windows: &[Window], follow: &[[Follow; 2]], on: bool) {
    for (window, f) in windows.iter().zip(follow) {
        if changes_size(f) {
            let toplevel = window.toplevel().unwrap();
            toplevel.with_pending_state(|s| match on {
                true => s.states.set(xdg_toplevel::State::Resizing),
                false => s.states.unset(xdg_toplevel::State::Resizing),
            });
            toplevel.send_pending_configure();
        }
    }
}

/// The smallest size a window may get.
fn min_size(window: &Window) -> Size<i32, Logical> {
    let surface = window.toplevel().unwrap().wl_surface();
    let min = with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .min_size
    });
    (min.w.max(MIN_WINDOW_SIZE), min.h.max(MIN_WINDOW_SIZE)).into()
}

/// Toggling the size of a window between half and full (see `resize::toggle`).
#[derive(Clone)]
pub struct Toggle {
    /// The window's cluster: where its windows are and how small they may get.
    pub windows: Vec<Window>,
    pub rects: Vec<Rect>,
    pub min: Vec<Size<i32, Logical>>,
    /// How each window follows (empty if the size cannot change).
    pub follow: Vec<[Follow; 2]>,
    /// The movement of the moving edges that toggles them.
    pub delta: Point<i32, Logical>,
    /// Per axis 1 if the edges move with the pointer, -1 against it (the other edge moves).
    pub sign: [i32; 2],
}

impl Toggle {
    /// The movement of the moving edges for a pointer movement.
    pub fn edges_moved(&self, pointer: Point<i32, Logical>) -> Point<i32, Logical> {
        (pointer.x * self.sign[0], pointer.y * self.sign[1]).into()
    }
}

impl InfinityDesk {
    /// Windows dragged from a monitor of size `from` to the current one go along with the pointer, from
    /// `old` to `new`, and take the current one's sizes: half stays half, full stays full.
    /// Windows with a size of their own (dialogs, undocked ones) keep it.
    fn take_to_monitor(
        &mut self,
        members: &mut [DraggedWindow],
        from: Size<i32, Logical>,
        old: Point<f64, Logical>,
        new: Point<f64, Logical>,
    ) {
        let rects: Vec<Rect> = (members.iter())
            .map(|m| self.target_rect(&m.window).unwrap_or(m.initial_geo))
            .collect();
        let to = self.monitor.canvas.area().size;
        let mut moved = resize::to_screen(&rects, old, from, to, self.config.gaps);
        if !(members.iter().zip(&moved)).all(|(m, r)| self.takes_size(&m.window, r.size)) {
            moved = rects.clone();
        }
        let shift = (new - old).to_i32_round();
        for ((m, old), mut rect) in members.iter_mut().zip(rects).zip(moved) {
            rect.loc += shift;
            m.initial_loc = rect.loc;
            m.initial_geo = rect;
            if rect.size != old.size && self.is_shown(&m.window) {
                self.resize_to(&m.window, rect, None);
                self.window_glides.remove(&m.window);
            }
        }
    }

    /// Whether a window follows the sizes of its screen and can take `size` on this one: half or
    /// full, and not smaller than it can get. (One that could not get small enough for another
    /// screen is neither there; scaled back up it would grow each time.)
    pub fn takes_size(&self, window: &Window, size: Size<i32, Logical>) -> bool {
        let toplevel = window.toplevel().unwrap();
        let min = min_size(window);
        let (screen, gap) = (self.monitor.canvas.area().size, self.config.gaps);
        let half_or_full = |len: i32, screen: i32| {
            [false, true]
                .map(|full| resize::window_len(screen, gap, full))
                .iter()
                .any(|l| (len - l).abs() <= TOUCH_TOLERANCE)
        };
        toplevel.parent().is_none()
            && self.rules(toplevel).dock
            && size.w >= min.w
            && size.h >= min.h
            && half_or_full(size.w, screen.w)
            && half_or_full(size.h, screen.h)
    }

    /// Plans toggling the size of `window` at `edges` (with `shift`: the rest of the cluster
    /// beyond the edges moves instead of the neighbors changing size).
    pub fn plan_toggle(&self, window: &Window, edges: [Edge; 2], shift: bool) -> Toggle {
        let (windows, rects) = self.cluster_rects(window);
        let dragged = windows.iter().position(|w| w == window).unwrap_or(0);
        let min: Vec<_> = windows.iter().map(min_size).collect();
        let monitor = &self.monitor.list[self.monitor_of(window)];
        let screen = monitor.canvas.area().size;
        let gap = self.config.gaps;
        let (follow, delta, sign) =
            resize::toggle(&rects, &min, dragged, edges, shift, screen, gap).unwrap_or_default();
        Toggle {
            windows,
            rects,
            min,
            follow,
            delta,
            sign,
        }
    }

    /// Decides a resize grabbed at `borders` once the pointer moved by `moved` (canvas pixels):
    /// the first window whose edges can change the way the pointer moves (between two windows,
    /// pulling decides which one), at a corner both axes or else one (see `resize::tries`; all
    /// borders with both axes come first). Lights up its moving edges.
    fn choose_resize(
        &mut self,
        borders: &[(Window, [Edge; 2])],
        shift: bool,
        moved: Point<f64, Logical>,
    ) -> Option<(Toggle, Point<i32, Logical>)> {
        for round in 0..3 {
            for (window, edges) in borders {
                let Some(&edges) = resize::tries(*edges, moved).get(round) else {
                    continue;
                };
                let toggle = self.plan_toggle(window, edges, shift);
                if !toggle.follow.is_empty() && resize::goes_along(toggle.delta, toggle.sign, moved)
                {
                    set_resizing(&toggle.windows, &toggle.follow, true);
                    self.resize_hint = (toggle.windows.iter().cloned())
                        .zip(toggle.follow.iter().copied())
                        .filter(|(w, _)| w == window)
                        .collect();
                    self.set_cursor_for(edges);
                    return Some((toggle, Point::default()));
                }
            }
        }
        None
    }

    /// Resizes the windows as planned in `toggle`, with the dragged edges moved by `delta`.
    /// They follow at once: a drag follows the pointer, a toggle glides in steps (`ResizeGlide`).
    pub fn apply_toggle(&mut self, toggle: &Toggle, delta: Point<i32, Logical>) {
        let new = resize::apply(&toggle.rects, &toggle.follow, &toggle.min, delta);
        for ((window, f), rect) in toggle.windows.iter().zip(&toggle.follow).zip(new) {
            // A window closed or hidden meanwhile stays gone.
            if !self.is_shown(window) {
                continue;
            }
            if changes_size(f) {
                let anchor_end = f.map(|f| f == Follow::Start);
                self.resizing
                    .insert(window.clone(), Resizing { rect, anchor_end });
                let toplevel = window.toplevel().unwrap();
                toplevel.with_pending_state(|s| s.size = Some(rect.size));
                toplevel.send_pending_configure();
                self.place_resized(window, false);
            } else if f.contains(&Follow::Shift) {
                self.space.relocate_element(window, rect.loc);
            }
        }
    }

    /// Lets the dragged edges of `toggle` glide from `from` to `to` (or jump, without
    /// animations): the windows get a new size every frame, like while dragging.
    pub fn glide_resize(
        &mut self,
        toggle: Toggle,
        from: Point<i32, Logical>,
        to: Point<i32, Logical>,
    ) {
        self.finish_resize_glide();
        if from == to || self.config.animation.is_zero() {
            self.apply_toggle(&toggle, to);
            return;
        }
        let start = Instant::now();
        self.resize_glide = Some(ResizeGlide {
            toggle,
            from,
            to,
            start,
        });
    }

    /// A gliding resize ends at once: before something else moves or resizes windows, which the
    /// next frame of the glide would undo.
    pub fn finish_resize_glide(&mut self) {
        if let Some(glide) = self.resize_glide.take() {
            self.apply_toggle(&glide.toggle, glide.to);
        }
    }

    /// One frame of a gliding resize, slowing down towards the end like the other animations.
    pub fn step_resize_glide(&mut self) {
        let Some(glide) = self.resize_glide.take() else {
            return;
        };
        let t = glide.start.elapsed().as_secs_f64() / self.config.animation.as_secs_f64();
        let way = (glide.to - glide.from).to_f64().upscale(ease_out(t));
        self.apply_toggle(&glide.toggle, glide.from + way.to_i32_round());
        if t < 1.0 {
            self.resize_glide = Some(glide);
        }
    }
}

/// A window's size gliding to half or full, its neighbors with it (see `glide_resize`).
pub struct ResizeGlide {
    pub toggle: Toggle,
    from: Point<i32, Logical>,
    to: Point<i32, Logical>,
    start: Instant,
}

enum DragKind {
    /// Windows are dragged across the canvas: a whole cluster, or one window pulled out of it.
    MoveWindows {
        /// What comes out of the cluster when held: the grabbed window, or all marked windows
        /// of the cluster if the grabbed one is marked.
        group: Vec<Window>,
        members: Vec<DraggedWindow>,
        /// Press time, while it is still undecided whether the whole cluster or just
        /// the group moves.
        pressed: Option<Instant>,
        /// Last pointer position and time, and the pointer speed (screen pixels per second).
        last: (Point<f64, Logical>, Instant),
        speed: f64,
        /// The monitor the pointer was on, and its size.
        monitor: (Option<Output>, Size<i32, Logical>),
        /// While the wheel is pressed the view moves instead, the windows stay on the canvas:
        /// pointer on the screen and view when it was pressed.
        pan: Option<(Point<f64, Logical>, Point<f64, Logical>)>,
        /// In the overview, the grabbed window until the pointer moves: let go before, it is
        /// chosen as with a plain click (Mod can stay held).
        click: Option<Window>,
    },
    /// A window's size changes between half and full; its cluster neighbors follow. Which
    /// window and edges is decided on the first movement (see `choose_resize`); then the edges
    /// follow the pointer (by `followed`) and glide to a size when let go.
    Resize {
        /// The grabbed borders (see `borders_under`); emptied if nothing could change.
        borders: Vec<(Window, [Edge; 2])>,
        shift: bool,
        chosen: Option<(Toggle, Point<i32, Logical>)>,
    },
    /// A selection box is dragged open (Mod+Shift on empty space); windows inside get marked.
    Select {
        /// Windows marked before, they stay marked.
        initial: Vec<Window>,
    },
    /// The canvas is moved underneath the screen.
    Pan {
        /// Pointer position on screen at the start.
        start_screen: Point<f64, Logical>,
        initial_viewport: Point<f64, Logical>,
    },
}

pub struct DragGrab {
    start_data: GrabStartData<InfinityDesk>,
    kind: DragKind,
}

impl DragGrab {
    /// Dragging a window moves its whole cluster; holding still first pulls its group out.
    pub fn move_window(
        state: &mut InfinityDesk,
        start_data: GrabStartData<InfinityDesk>,
        window: Window,
    ) -> Self {
        state.finish_resize_glide();
        let cluster = state.clusters.members(&window);
        // Moving ends any pending resize placement or glide of these windows.
        state.resizing.retain(|w, _| !cluster.contains(w));
        state.window_glides.retain(|w, _| !cluster.contains(w));
        let pressed = (cluster.len() > 1).then(Instant::now);
        let click = state.monitor.overview.is_some().then(|| window.clone());
        let group: Vec<Window> = if state.selected.contains(&window) {
            let marked = cluster.iter().filter(|w| state.selected.contains(w));
            marked.cloned().collect()
        } else {
            vec![window]
        };
        // Pulses around the group once it is unlocked (see `InfinityDesk::outlines`).
        state.pulse = pressed.map(|time| (group.clone(), time));
        let members = cluster
            .into_iter()
            .filter_map(|w| {
                Some(DraggedWindow {
                    initial_loc: state.space.element_location(&w)?,
                    initial_geo: state.space.element_geometry(&w)?,
                    window: w,
                })
            })
            .collect();
        let last = (start_data.location, Instant::now());
        Self {
            start_data,
            kind: DragKind::MoveWindows {
                last,
                group,
                members,
                pressed,
                speed: 0.0,
                monitor: state.monitor.output_and_size(),
                pan: None,
                click,
            },
        }
    }

    /// The windows come along when the pointer goes to another monitor.
    pub fn moves_windows(&self) -> bool {
        matches!(self.kind, DragKind::MoveWindows { .. })
    }

    /// Resizes a window at one of `borders` (see `borders_under`), following the pointer between
    /// half and full; with `shift`, the cluster beyond the edge moves instead of the neighbors
    /// changing size.
    pub fn resize(
        state: &mut InfinityDesk,
        start_data: GrabStartData<InfinityDesk>,
        borders: Vec<(Window, [Edge; 2])>,
        shift: bool,
    ) -> Self {
        state.finish_resize_glide();
        Self {
            start_data,
            kind: DragKind::Resize {
                borders,
                shift,
                chosen: None,
            },
        }
    }

    pub fn select(state: &InfinityDesk, start_data: GrabStartData<InfinityDesk>) -> Self {
        Self {
            start_data,
            kind: DragKind::Select {
                initial: state.selected.clone(),
            },
        }
    }

    pub fn pan(state: &InfinityDesk, start_data: GrabStartData<InfinityDesk>) -> Self {
        let start_screen = state.monitor.canvas.canvas_to_screen(start_data.location);
        Self {
            start_data,
            kind: DragKind::Pan {
                start_screen,
                initial_viewport: state.monitor.canvas.viewport_loc(),
            },
        }
    }
}

impl PointerGrab<InfinityDesk> for DragGrab {
    fn motion(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // No client receives pointer events while dragging.
        handle.motion(data, None, event);

        let mut pointer_delta = event.location - self.start_data.location;
        match &mut self.kind {
            DragKind::MoveWindows {
                group,
                members,
                pressed,
                last,
                speed,
                monitor,
                pan,
                click,
            } => {
                // Wheel pressed: as when dragging empty canvas (see `DragKind::Pan`).
                if let Some((start_screen, initial_viewport)) = *pan {
                    let canvas = &mut data.monitor.canvas;
                    let delta = (canvas.canvas_to_screen(event.location) - start_screen)
                        .downscale(canvas.zoom());
                    canvas.set_viewport_loc(initial_viewport - delta);
                    return;
                }
                // Smoothed pointer speed: windows passing by quickly do not snap. (Another
                // monitor shows another place: that jump is fast, too.)
                let (last_pos, last_time) = *last;
                let distance = (event.location - last_pos).upscale(data.monitor.canvas.zoom());
                // At least a millisecond: two events at once would divide by zero.
                let dt = last_time.elapsed().as_secs_f64().max(0.001);
                *speed = (*speed + distance.x.hypot(distance.y) / dt) / 2.0;
                *last = (event.location, Instant::now());
                if click.is_some() {
                    let moved = pointer_delta.x.hypot(pointer_delta.y) * data.monitor.canvas.zoom();
                    if moved < HOLD_TOLERANCE {
                        return;
                    }
                    *click = None;
                }

                // Decide on the first real movement: held still long enough -> just this window.
                if let Some(time) = *pressed {
                    let moved = pointer_delta.x.hypot(pointer_delta.y) * data.monitor.canvas.zoom();
                    if moved < HOLD_TOLERANCE {
                        return;
                    }
                    *pressed = None;
                    if time.elapsed() < data.config.hold_time {
                        data.pulse = None;
                    } else {
                        tracing::info!("{} window(s) pulled out of their cluster", group.len());
                        members.retain(|m| group.contains(&m.window));
                        data.clusters.detach(group);
                        for w in group.iter() {
                            data.emit("cluster.undock", &[w], None);
                        }
                        data.selected.clear();
                    }
                }

                if monitor.0 != data.monitor.output {
                    data.take_to_monitor(members, monitor.1, last_pos, event.location);
                    *monitor = data.monitor.output_and_size();
                    self.start_data.location = event.location;
                    pointer_delta = Point::default();
                }

                let snap = *speed < SNAP_MAX_SPEED;
                let delta = cluster_delta(data, members, pointer_delta.to_i32_round(), snap);
                // A window closed or hidden meanwhile stays gone.
                for m in members.iter() {
                    if !data.is_shown(&m.window) {
                        continue;
                    }
                    // Changing its size meanwhile (another monitor), it stays at the pointer.
                    if let Some(r) = data.resizing.get_mut(&m.window) {
                        r.rect.loc = m.initial_loc + delta;
                    }
                    data.space
                        .map_element(m.window.clone(), m.initial_loc + delta, false);
                }
            }
            DragKind::Resize {
                borders,
                shift,
                chosen,
            } => {
                if chosen.is_none() && !borders.is_empty() {
                    let moved = pointer_delta.upscale(data.monitor.canvas.zoom());
                    if moved.x.hypot(moved.y) < DECIDE_DISTANCE {
                        return;
                    }
                    *chosen = data.choose_resize(borders, *shift, pointer_delta);
                    if chosen.is_none() {
                        // Nothing can change that way: the window bumps and the pointer says no.
                        let way = moved.downscale(moved.x.hypot(moved.y));
                        let bump = way.upscale(BUMP / data.monitor.canvas.zoom());
                        let window = borders[0].0.clone();
                        data.window_glides.insert(window, (bump, Instant::now()));
                        data.resize_hint.clear();
                        data.cursor = CursorIcon::NotAllowed;
                        borders.clear();
                    }
                }
                if let Some((toggle, followed)) = chosen {
                    let moved = toggle.edges_moved(pointer_delta.to_i32_round());
                    *followed = resize::following(toggle.delta, moved);
                    data.apply_toggle(toggle, *followed);
                }
            }
            DragKind::Select { initial } => {
                let corners = [self.start_data.location, event.location];
                let selection_box = Rectangle::bounding_box(corners).to_i32_round();
                let inside = data.space.elements().filter(|w| {
                    let geo = data.space.element_geometry(w);
                    geo.is_some_and(|g| g.overlaps(selection_box)) && !initial.contains(w)
                });
                let mut selected: Vec<Window> = (initial.iter())
                    .filter(|w| data.is_shown(w))
                    .cloned()
                    .collect();
                selected.extend(inside.cloned());
                data.selected = selected;
                data.selection_box = Some(selection_box);
            }
            DragKind::Pan {
                start_screen,
                initial_viewport,
            } => {
                // Work in screen coordinates, because the canvas moves under the pointer.
                let screen_now = data.monitor.canvas.canvas_to_screen(event.location);
                let delta = (screen_now - *start_screen).downscale(data.monitor.canvas.zoom());
                data.monitor
                    .canvas
                    .set_viewport_loc(*initial_viewport - delta);
            }
        }
    }

    fn relative_motion(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        // Windows held: the wheel pressed moves the view.
        if let DragKind::MoveWindows { pan, .. } = &mut self.kind
            && event.button == BTN_MIDDLE
        {
            let view = (data.pointer_screen, data.monitor.canvas.viewport_loc());
            *pan = (event.state == ButtonState::Pressed).then_some(view);
        }
        if !handle.current_pressed().contains(&self.start_data.button) {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        details: AxisFrame,
    ) {
        // Windows held: scrolling zooms around the pointer, they stay under it.
        if let DragKind::MoveWindows { pan, .. } = &mut self.kind {
            if details.axis.1 != 0.0 {
                let factor = (-details.axis.1 * ZOOM_SPEED * data.config.zoom_speed).exp();
                let screen = data.pointer_screen;
                let canvas = &mut data.monitor.canvas;
                canvas.zoom_at(screen, factor);
                // A pan going on goes on from here.
                if pan.is_some() {
                    *pan = Some((screen, canvas.viewport_loc()));
                }
                let location = canvas.screen_to_canvas(screen);
                let serial = SERIAL_COUNTER.next_serial();
                let event = MotionEvent {
                    location,
                    serial,
                    time: details.time,
                };
                self.motion(data, handle, None, &event);
            }
            return;
        }
        handle.axis(data, details)
    }

    fn frame(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
    ) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event)
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event)
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event)
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event)
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event)
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event)
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event)
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut InfinityDesk,
        handle: &mut PointerInnerHandle<'_, InfinityDesk>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event)
    }

    fn start_data(&self) -> &GrabStartData<InfinityDesk> {
        &self.start_data
    }

    /// Button released: if the cluster now touches other windows, they get docked.
    fn unset(&mut self, data: &mut InfinityDesk) {
        data.selection_box = None;
        if let DragKind::Resize { chosen, .. } = &self.kind {
            data.set_resize_hint(Vec::new(), false);
            if let Some((toggle, followed)) = chosen {
                set_resizing(&toggle.windows, &toggle.follow, false);
                // On to the closer size: the other one once past half of the way.
                let to = resize::toggled(toggle.delta, *followed);
                data.glide_resize(toggle.clone(), *followed, to);
            }
        }
        if let DragKind::Pan { .. } = self.kind {
            data.snap_view();
        }
        let DragKind::MoveWindows {
            members,
            pressed,
            click,
            ..
        } = &self.kind
        else {
            return;
        };
        // (Unless the overview was left or the window went away meanwhile.)
        if let Some(window) =
            (click.as_ref()).filter(|w| data.monitor.overview.is_some() && data.is_shown(w))
        {
            data.pulse = None;
            data.choose_in_overview(window);
            return;
        }
        // Released without moving: no pulse anymore.
        if pressed.is_some() {
            data.pulse = None;
        } else if let Some((m, current)) = (members.iter())
            // The grabbed window may have closed meanwhile: how far the others went.
            .find_map(|m| Some((m, data.space.element_location(&m.window)?)))
        {
            // Released while moving fast: snap now.
            let delta = cluster_delta(data, members, current - m.initial_loc, true);
            for m in members {
                data.glide_window(&m.window, m.initial_loc + delta);
            }
        }
        let moved: Vec<(Window, Rect)> = members
            .iter()
            .filter_map(|m| Some((m.window.clone(), data.space.element_geometry(&m.window)?)))
            .collect();
        let others: Vec<(Window, Rect)> = others(data, members).collect();

        for (mw, mr) in &moved {
            for (ow, or) in &others {
                if touching(mr, or, data.config.gaps) {
                    tracing::info!("Docked");
                    data.clusters.join(mw, ow);
                    data.emit("cluster.dock", &[mw, ow], None);
                }
            }
        }
    }
}
