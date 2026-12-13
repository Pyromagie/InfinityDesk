//! The monitors. All show the same canvas, each with a view (viewport and zoom) of its own.

use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    time::{Duration, Instant},
};

use smithay::{
    backend::input::InputTime,
    desktop::{Window, WindowSurfaceType, layer_map_for_output},
    input::pointer::{ClickGrab, RelativeMotionEvent},
    output::Output,
    reexports::calloop::timer::{TimeoutAction, Timer},
    reexports::wayland_server::{backend::GlobalId, protocol::wl_surface::WlSurface},
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        compositor::RegionAttributes,
        compositor::{TraversalAction, with_surface_tree_downward},
        fractional_scale::with_fractional_scale,
        session_lock::LockSurface,
        shell::wlr_layer::Layer,
    },
};

use crate::{
    InfinityDesk,
    arrange::{Fullscreen, LayoutMenu},
    canvas::{Canvas, View},
    cluster::Rect,
    config::GridOverWallpaper,
    grabs::DragGrab,
    handlers::Hold,
    navigate::Overview,
};

/// The refresh rate of a monitor that has none of its own (nested, headless, or one saying
/// 0 Hz): 60 Hz, in millihertz like Wayland.
pub const FALLBACK_REFRESH: i32 = 60_000;
/// One frame at `FALLBACK_REFRESH`.
pub const FALLBACK_FRAME: Duration =
    Duration::from_nanos(1_000_000_000_000 / FALLBACK_REFRESH as u64);
/// How long a disconnected monitor stays known to programs that may still ask for it.
const GLOBAL_GRACE: Duration = Duration::from_secs(10);
/// Over a wallpaper, the grid stays this long after the view stopped moving, then fades out.
const GRID_HOLD: Duration = Duration::from_millis(500);
/// The longest step of a fade: after an idle time without frames, it starts from the beginning.
const GRID_MAX_STEP: Duration = Duration::from_millis(33);

pub struct Monitor {
    /// `None`: no monitor is connected, this one only keeps the view until there is one.
    pub output: Option<Output>,
    /// The canvas and this monitor's viewport.
    pub canvas: Canvas,
    /// The fullscreen window (Mod+F).
    pub fullscreen: Option<Fullscreen>,
    /// The open overview (Mod+Tab).
    pub overview: Option<Overview>,
    /// The open template menu (Mod+R).
    pub layout_menu: Option<LayoutMenu>,
    /// What is shown while the screen is locked.
    pub lock_surface: Option<LockSurface>,
    pub grid: GridFade,
    /// How programs find it.
    global: Option<GlobalId>,
}

/// Whether a wallpaper (a surface on the background layer) covers the whole screen of `output`.
pub fn has_wallpaper(output: &Output, canvas: &Canvas) -> bool {
    let map = layer_map_for_output(output);
    let screen = Rectangle::from_size(canvas.screen_size());
    (map.layers_on(Layer::Background)).any(|l| {
        map.layer_geometry(l)
            .is_some_and(|g| g.contains_rect(screen))
    })
}

/// How much of the grid shows (0 to 1). Over a wallpaper it can show only while the view moves
/// (`GridOverWallpaper`), fading in and out.
#[derive(Default)]
pub struct GridFade {
    pub alpha: f32,
    target: f32,
    /// The view at the last step, to notice it moving.
    view: Option<View>,
    /// Shown until then (the view moved).
    until: Option<Instant>,
    last_step: Option<Instant>,
}

impl GridFade {
    /// Moves on to this frame. `fade`: how long fading in or out takes.
    pub fn step(&mut self, view: View, wallpaper: bool, mode: GridOverWallpaper, fade: Duration) {
        let now = Instant::now();
        let hides = wallpaper && mode == GridOverWallpaper::Moving;
        if self.view.replace(view).is_some_and(|v| v != view) && hides {
            self.until = Some(now + GRID_HOLD);
        }
        let moving = self.until.is_some_and(|until| now < until);
        self.target = match mode {
            _ if !wallpaper => 1.0,
            GridOverWallpaper::Always => 1.0,
            GridOverWallpaper::Never => 0.0,
            GridOverWallpaper::Moving => moving as u8 as f32,
        };
        let step = match self.last_step.replace(now) {
            // The first frame shows it as it should be.
            None => 1.0,
            _ if fade.is_zero() => 1.0,
            Some(last) => (now - last).min(GRID_MAX_STEP).as_secs_f32() / fade.as_secs_f32(),
        };
        self.alpha = match self.target > self.alpha {
            true => (self.alpha + step).min(self.target),
            false => (self.alpha - step).max(self.target),
        };
    }

    /// Still fading, or shown for a while yet: frames must keep coming.
    pub fn busy(&self) -> bool {
        self.alpha != self.target || self.until.is_some_and(|until| Instant::now() < until)
    }
}

impl Monitor {
    fn new(canvas: Canvas) -> Self {
        Self {
            output: None,
            canvas,
            fullscreen: None,
            overview: None,
            layout_menu: None,
            lock_surface: None,
            grid: GridFade::default(),
            global: None,
        }
    }
}

/// All monitors (at least one). Stands for the current one, the one the pointer is on: keys,
/// gestures and new windows act there.
pub struct Monitors {
    pub list: Vec<Monitor>,
    current: usize,
    /// The views of disconnected monitors (by name), should they come back.
    views: HashMap<String, View>,
}

impl Deref for Monitors {
    type Target = Monitor;

    fn deref(&self) -> &Monitor {
        &self.list[self.current]
    }
}

impl DerefMut for Monitors {
    fn deref_mut(&mut self) -> &mut Monitor {
        &mut self.list[self.current]
    }
}

impl Monitors {
    /// No monitor yet; the view starts in the middle of the canvas, leaving room in every
    /// direction.
    pub fn new(canvas_size: Size<i32, Logical>) -> Self {
        let mut canvas = Canvas::new(canvas_size);
        let size = canvas_size.to_f64();
        canvas.center_viewport_on((size.w / 2.0, size.h / 2.0).into());
        Self {
            list: vec![Monitor::new(canvas)],
            current: 0,
            views: HashMap::new(),
        }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    /// The current monitor's output and size.
    pub fn output_and_size(&self) -> (Option<Output>, Size<i32, Logical>) {
        (self.output.clone(), self.canvas.screen_size())
    }

    pub fn outputs(&self) -> impl Iterator<Item = &Output> {
        self.list.iter().filter_map(|m| m.output.as_ref())
    }

    pub fn position(&self, output: &Output) -> Option<usize> {
        (self.list.iter()).position(|m| m.output.as_ref() == Some(output))
    }
}

impl InfinityDesk {
    /// Runs `f` with monitor `i` as the current one.
    pub fn on_monitor<R>(&mut self, i: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        let current = std::mem::replace(&mut self.monitor.current, i);
        let result = f(self);
        self.monitor.current = current;
        result
    }

    /// The monitor that shows a place on the canvas: the current one if it does (also if none
    /// does), else the first one.
    pub fn monitor_showing(&self, rect: Rect) -> usize {
        let shows = |m: &Monitor| m.canvas.viewport().overlaps(rect.to_f64());
        let current = self.monitor.current;
        match shows(&self.monitor) {
            true => current,
            false => (self.monitor.list.iter().position(shows)).unwrap_or(current),
        }
    }

    /// The monitor a window belongs to (see `monitor_showing`): it decides the window's sizes
    /// and scale.
    pub fn monitor_of(&self, window: &Window) -> usize {
        let rect = self.target_rect(window);
        rect.map_or(self.monitor.current, |r| self.monitor_showing(r))
    }

    /// The monitor a window is fullscreen on.
    pub fn fullscreen_monitor(&self, window: &Window) -> Option<usize> {
        let is = |m: &Monitor| m.fullscreen.as_ref().is_some_and(|f| &f.window == window);
        self.monitor.list.iter().position(is)
    }

    /// The output showing a layer surface (a bar, launcher or wallpaper).
    pub fn layer_output(&self, surface: &WlSurface) -> Option<Output> {
        let shows = |o: &&Output| {
            let map = layer_map_for_output(o);
            (map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)).is_some()
        };
        self.monitor.outputs().find(shows).cloned()
    }

    /// A monitor was connected. Its view starts where it was when it was disconnected, else
    /// beside the first one's, as the monitors stand.
    pub fn add_output(&mut self, output: Output) {
        let global = output.create_global::<Self>(&self.display_handle);
        let first = self.monitor.list[0].output.clone();
        if first.is_some() {
            let canvas = Canvas::new(self.monitor.canvas.size());
            self.monitor.list.push(Monitor::new(canvas));
        }
        let new = self.monitor.list.last_mut().unwrap();
        new.output = Some(output.clone());
        new.global = Some(global);
        new.canvas.set_screen_size(screen_size(&output));
        self.arrange_outputs();
        if let Some(first) = first {
            let (loc, zoom) = match self.monitor.views.remove(&output.name()) {
                Some(view) => view,
                None => {
                    let offset = output.current_location() - first.current_location();
                    let loc = self.monitor.list[0].canvas.target().0;
                    (loc + offset.to_f64(), 1.0)
                }
            };
            let canvas = &mut self.monitor.list.last_mut().unwrap().canvas;
            canvas.set_view(loc, zoom);
        }
        self.output_changed(&output);
    }

    /// A monitor was disconnected. What it showed stays on the canvas; the other monitors' views
    /// stay as they are. The view of the last one is kept for the next one connected.
    pub fn remove_output(&mut self, output: &Output) {
        let Some(i) = self.monitor.position(output) else {
            return;
        };
        self.on_monitor(i, |state| state.end_fullscreen());
        // Bars and wallpapers there close; their programs open them where they belong now.
        for layer in layer_map_for_output(output).layers() {
            layer.layer_surface().send_close();
        }
        self.fail_copies(Some(output));
        self.fail_gamma(output);
        self.forget_output_power(output);
        output.leave_all();
        // Removed only a while later: programs that have not yet seen it go may be about to use
        // it, which would be an error for them then (as niri does).
        if let Some(global) = self.monitor.list[i].global.take() {
            self.display_handle.disable_global::<Self>(global.clone());
            let timer = Timer::from_duration(GLOBAL_GRACE);
            let inserted = self.loop_handle.insert_source(timer, move |_, _, state| {
                state.display_handle.remove_global::<Self>(global.clone());
                TimeoutAction::Drop
            });
            if let Err(err) = inserted {
                tracing::warn!("A monitor's leftovers stay: {}", err.error);
            }
        }
        if self.monitor.list.len() == 1 {
            self.monitor.list[0].output = None;
            self.monitor.list[0].lock_surface = None;
            self.refocus();
        } else {
            let gone = self.monitor.list.remove(i);
            (self.monitor.views).insert(output.name(), gone.canvas.target());
            let current = self.monitor.current;
            self.monitor.current = current.saturating_sub((i <= current) as usize);
            if i == current {
                self.refocus();
                self.pointer_moved(self.monitor.canvas.viewport_center(), InputTime::now());
            }
            self.arrange_outputs();
        }
        for window in self.space.elements() {
            self.update_scale(window);
        }
        // Maybe only this one had to be drawn locked yet.
        self.confirm_lock();
        self.emit("output.changed", &[], None);
    }

    /// The monitors stand where the config says, the others to the right of them side by side,
    /// in the order they were connected.
    fn arrange_outputs(&mut self) {
        let place = |output: &Output, loc: Point<i32, Logical>| {
            if output.current_location() != loc {
                output.change_current_state(None, None, None, Some(loc));
            }
            loc.x + screen_size(output).w
        };
        let position = |o: &Output| self.config.output(&o.name()).position;
        let mut x = (self.monitor.outputs())
            .filter_map(|o| Some(place(o, position(o)?.into())))
            .max()
            .unwrap_or(0);
        for output in self.monitor.outputs().filter(|o| position(o).is_none()) {
            x = place(output, (x, 0).into());
        }
    }

    /// A mouse or touchpad moves the pointer by `delta`, also onto another monitor beside the
    /// current one: there it is at another place of the canvas. A window being dragged comes
    /// along; other drags stay on their monitor.
    pub fn move_pointer(
        &mut self,
        mut delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        time: InputTime,
    ) {
        let pointer = self.seat.get_pointer().unwrap();
        // Games and 3D programs get the plain movement, and may hold the pointer (not while
        // windows are dragged).
        let pos = pointer.current_location();
        let under = self.surface_under(pos);
        let relative = RelativeMotionEvent {
            delta,
            delta_unaccel: unaccel,
            time,
        };
        pointer.relative_motion(self, under.clone(), &relative);
        let dragging = pointer.with_grab(|_, grab| grab.is::<DragGrab>());
        let hold = (under.as_ref())
            .filter(|_| dragging != Some(true))
            .and_then(|(surface, loc)| {
                Some((surface, *loc, self.pointer_hold(surface, pos - *loc)?))
            });
        match hold {
            Some((_, _, Hold::Locked)) => return pointer.frame(self),
            Some((surface, loc, Hold::Confined(region))) => {
                // Along both axes if it can, else along one, else not at all.
                let stays_in = |d: Point<f64, Logical>| {
                    let p = self
                        .monitor
                        .canvas
                        .screen_to_canvas(self.pointer_screen + d);
                    let inside = |r: &RegionAttributes| r.contains((p - loc).to_i32_round());
                    (self.surface_under(p)).is_some_and(|(s, _)| &s == surface)
                        && region.as_ref().is_none_or(inside)
                };
                let tries = [delta, (delta.x, 0.0).into(), (0.0, delta.y).into()];
                delta = tries.into_iter().find(|d| stays_in(*d)).unwrap_or_default();
            }
            None => {}
        }
        let stays = pointer.with_grab(|_, grab| match grab.downcast_ref::<DragGrab>() {
            Some(drag) => !drag.moves_windows(),
            // A button held on a program.
            None => grab.is::<ClickGrab<Self>>(),
        });
        let rects: Vec<Rect> = (self.monitor.list.iter())
            .map(|m| {
                let loc = m.output.as_ref().map(|o| o.current_location());
                Rect::new(loc.unwrap_or_default(), m.canvas.screen_size())
            })
            .collect();
        let pos = self.pointer_screen + delta;
        let current = self.monitor.current;
        let pos = match across(&rects, current, pos) {
            Some((i, pos)) if i == current || !stays.unwrap_or(false) => {
                if i != current {
                    self.monitor.current = i;
                    // The screen lock on the monitor with the pointer has the keyboard.
                    self.refocus();
                    self.emit("output.focus", &[], None);
                }
                pos
            }
            _ => {
                let max = rects[current].size.to_f64() - Size::from((1.0, 1.0));
                let clamp = |v: f64, max: f64| v.min(max).max(0.0);
                (clamp(pos.x, max.w), clamp(pos.y, max.h)).into()
            }
        };
        self.pointer_moved(self.monitor.canvas.screen_to_canvas(pos), time);
    }

    /// A monitor changed its size or scale (nested window resized, monitor settings): bars,
    /// the view and a fullscreen window follow, and apps learn the new scale.
    pub fn output_changed(&mut self, output: &Output) {
        let Some(i) = self.monitor.position(output) else {
            return;
        };
        self.arrange_outputs();
        let area = {
            let mut map = layer_map_for_output(output);
            map.arrange();
            map.non_exclusive_zone()
        };
        self.on_monitor(i, |state| {
            state.monitor.canvas.set_screen(screen_size(output), area);
            state.fit_fullscreen();
        });
        self.size_lock_surface(i);
        for layer in layer_map_for_output(output).layers() {
            set_scale(layer.wl_surface(), output);
        }
        for window in self.space.elements() {
            self.update_scale(window);
        }
        self.emit("output.changed", &[], None);
    }

    /// Tells a window the scale of its monitor.
    pub fn update_scale(&self, window: &Window) {
        if let Some(output) = &self.monitor.list[self.monitor_of(window)].output {
            set_scale(window.toplevel().unwrap().wl_surface(), output);
        }
    }

    /// Makes monitor `i` the current one; the pointer goes to its middle. Not during a drag.
    pub fn focus_monitor(&mut self, i: usize) {
        if i == self.monitor.current || self.seat.get_pointer().unwrap().is_grabbed() {
            return;
        }
        self.monitor.current = i;
        self.refocus();
        self.emit("output.focus", &[], None);
        let middle = self.monitor.canvas.viewport_center();
        self.pointer_moved(middle, InputTime::now());
    }

    /// If `rect` is not on the current monitor but completely on another one, that one becomes
    /// the current one (a window fullscreen there no longer covers it).
    pub fn go_to_monitor_showing(&mut self, rect: Rect) {
        let shows = |m: &Monitor| m.canvas.target_visible().contains_rect(rect.to_f64());
        if shows(&self.monitor) {
            return;
        }
        if let Some(i) = self.monitor.list.iter().position(shows) {
            self.focus_monitor(i);
            // Refused (something is being dragged): the fullscreen window here stays too.
            if self.monitor.current != i {
                return;
            }
            let covered = |f: &Fullscreen| self.target_rect(&f.window) != Some(rect);
            if self.monitor.fullscreen.as_ref().is_some_and(covered) {
                self.end_fullscreen();
            }
        }
    }
}

/// The monitor under `pos` (a position on monitor `current`, maybe beyond its edges), and the
/// position on it. `None`: there is none.
fn across(
    rects: &[Rect],
    current: usize,
    pos: Point<f64, Logical>,
) -> Option<(usize, Point<f64, Logical>)> {
    let pos = pos + rects[current].loc.to_f64();
    // The current one first, should monitors overlap.
    (std::iter::once(current).chain(0..rects.len()))
        .find(|&i| rects[i].to_f64().contains(pos))
        .map(|i| (i, pos - rects[i].loc.to_f64()))
}

/// The screen's size in logical pixels: its resolution, turned and divided by its scale.
pub fn screen_size(output: &Output) -> Size<i32, Logical> {
    let mode = output.current_mode().unwrap();
    let scale = output.current_scale().fractional_scale();
    let size = output.current_transform().transform_size(mode.size);
    size.to_f64().to_logical(scale).to_i32_round()
}

/// Tells a surface and its subsurfaces the scale to draw at.
fn set_scale(surface: &WlSurface, output: &Output) {
    let scale = output.current_scale().fractional_scale();
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| with_fractional_scale(states, |f| f.set_preferred_scale(scale)),
        |_, _, _| true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use GridOverWallpaper::*;

    #[test]
    fn the_pointer_crosses_where_monitors_touch() {
        // A small monitor to the right of the first one, 100 px lower, and one above.
        let rect = |x, y, w, h| Rect::new((x, y).into(), (w, h).into());
        let rects = [
            rect(0, 0, 1920, 1080),
            rect(1920, 100, 1280, 720),
            rect(0, -1080, 1920, 1080),
        ];
        let from = |i, x: f64, y: f64| across(&rects, i, (x, y).into());
        assert_eq!(from(0, 1919.0, 500.0), Some((0, (1919.0, 500.0).into())));
        assert_eq!(from(0, 1925.0, 500.0), Some((1, (5.0, 400.0).into())));
        assert_eq!(from(1, -5.0, 400.0), Some((0, (1915.0, 500.0).into())));
        assert_eq!(from(0, 300.0, -1.0), Some((2, (300.0, 1079.0).into())));
        // Beside the small monitor there is nothing.
        assert_eq!(from(0, 1925.0, 50.0), None);
        assert_eq!(from(1, 5.0, -50.0), None);
        // Overlapping (mirrored) monitors: it stays.
        let same = [rects[0], rects[0]];
        assert_eq!(
            across(&same, 1, (5.0, 5.0).into()),
            Some((1, (5.0, 5.0).into()))
        );
    }

    /// Without fading (`Duration::ZERO`), the grid's alpha after each view in turn.
    fn alphas(views: &[f64], wallpaper: bool, mode: GridOverWallpaper) -> Vec<f32> {
        let mut grid = GridFade::default();
        let alpha = |x: f64, grid: &mut GridFade| {
            grid.step(((x, 0.0).into(), 1.0), wallpaper, mode, Duration::ZERO);
            grid.alpha
        };
        views.iter().map(|&x| alpha(x, &mut grid)).collect()
    }

    #[test]
    fn grid_shows_over_a_wallpaper_only_while_the_view_moves() {
        assert_eq!(
            alphas(&[0.0, 0.0, 10.0, 10.0], true, Moving),
            [0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(alphas(&[0.0, 10.0], true, Never), [0.0, 0.0]);
        assert_eq!(alphas(&[0.0, 0.0], true, Always), [1.0, 1.0]);
        assert_eq!(alphas(&[0.0, 0.0], false, Moving), [1.0, 1.0]);
    }

    #[test]
    fn grid_fades_out_after_the_view_stopped() {
        let mut grid = GridFade::default();
        let view = |x: f64| ((x, 0.0).into(), 1.0);
        grid.step(view(0.0), true, Moving, Duration::ZERO);
        grid.step(view(10.0), true, Moving, Duration::ZERO);
        assert!(grid.busy());
        grid.until = Some(Instant::now()); // as if GRID_HOLD were over
        grid.step(view(10.0), true, Moving, Duration::ZERO);
        assert_eq!(grid.alpha, 0.0);
        assert!(!grid.busy());
    }
}
