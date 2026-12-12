//! The huge, bounded canvas and the viewport (the "camera").
//!
//! Coordinates: (0, 0) is the top-left corner of the canvas, everything in logical pixels.
//! The viewport is the part of the canvas currently shown on screen. With zoom < 1 it is larger
//! than the screen: zoom 0.5 shows twice the width and height.
//!
//! This module is pure logic without Wayland, so it is easy to test.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point, Rectangle, Size};

/// A view: the viewport's top-left corner and the zoom.
pub type View = (Point<f64, Logical>, f64);

/// The least zoom ever (the canvas fits a screen at far more than this).
const MIN_ZOOM: f64 = 0.001;

#[derive(Debug, Clone)]
pub struct Canvas {
    size: Size<i32, Logical>,
    screen: Size<i32, Logical>,
    /// The part of the screen that no bar reserves (screen coordinates). Windows are laid out
    /// in it; the viewport is still the whole screen, with the canvas behind the bars too.
    area: Rectangle<i32, Logical>,
    /// Top-left corner of the viewport in canvas coordinates (as shown right now).
    viewport_loc: Point<f64, Logical>,
    /// 1.0 = windows at their real size; smaller = zoomed out.
    zoom: f64,
    /// The view on its way somewhere a command sent it (see `glide`).
    glide: Option<Glide>,
}

#[derive(Debug, Clone)]
struct Glide {
    from: View,
    to: View,
    start: Instant,
    duration: Duration,
}

impl Canvas {
    pub fn new(size: Size<i32, Logical>) -> Self {
        Self {
            size,
            screen: (0, 0).into(),
            area: Rectangle::default(),
            viewport_loc: (0.0, 0.0).into(),
            zoom: 1.0,
            glide: None,
        }
    }

    pub fn size(&self) -> Size<i32, Logical> {
        self.size
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    pub fn screen_size(&self) -> Size<i32, Logical> {
        self.screen
    }

    pub fn area(&self) -> Rectangle<i32, Logical> {
        self.area
    }

    pub fn viewport_loc(&self) -> Point<f64, Logical> {
        self.viewport_loc
    }

    pub fn viewport(&self) -> Rectangle<f64, Logical> {
        let size = (
            self.screen.w as f64 / self.zoom,
            self.screen.h as f64 / self.zoom,
        );
        Rectangle::new(self.viewport_loc, size.into())
    }

    /// The part of the viewport that no bar covers, in canvas coordinates.
    pub fn visible(&self) -> Rectangle<f64, Logical> {
        self.visible_in(self.view())
    }

    fn visible_in(&self, (loc, zoom): View) -> Rectangle<f64, Logical> {
        let area = self.area.to_f64();
        Rectangle::new(loc + area.loc.downscale(zoom), area.size.downscale(zoom))
    }

    /// Where the view has to be so the visible part starts at `loc`.
    fn set_visible_loc(&mut self, loc: Point<f64, Logical>) {
        self.set_viewport_loc(loc - self.area.loc.to_f64().downscale(self.zoom));
    }

    pub fn view(&self) -> View {
        (self.viewport_loc, self.zoom)
    }

    pub fn gliding(&self) -> bool {
        self.glide.is_some()
    }

    /// Where the view is going: the end of a glide, else where it is.
    pub fn target(&self) -> View {
        self.glide.as_ref().map_or(self.view(), |g| g.to)
    }

    /// The visible part at the end of a glide, else as it is.
    pub fn target_visible(&self) -> Rectangle<f64, Logical> {
        self.visible_in(self.target())
    }

    /// Changes the view with `change` (worked out from where it is going) and lets it glide
    /// there in `duration` from where it is shown now, instead of jumping (see `step`). Every
    /// other change (the user pans or zooms) stops a glide where it is.
    pub fn glide(&mut self, duration: Duration, change: impl FnOnce(&mut Self)) {
        let shown = self.view();
        self.put(self.target());
        self.glide = None;
        change(self);
        let to = self.view();
        if !duration.is_zero() && to != shown {
            self.put(shown);
            let start = Instant::now();
            self.glide = Some(Glide {
                from: shown,
                to,
                start,
                duration,
            });
        }
    }

    /// Before each frame: a glide moves the view on (slowing down towards its end). False if
    /// the view is not gliding.
    pub fn step(&mut self) -> bool {
        let Some(glide) = self.glide.clone() else {
            return false;
        };
        let t = glide.start.elapsed().as_secs_f64() / glide.duration.as_secs_f64();
        if t >= 1.0 {
            self.glide = None;
            self.put(glide.to);
        } else {
            self.put(between(glide.from, glide.to, ease_out(t)));
        }
        true
    }

    /// Shows `view` (kept within bounds) without stopping a glide.
    fn put(&mut self, (loc, zoom): View) {
        self.zoom = zoom.clamp(self.min_zoom(), 1.0);
        self.move_to(loc);
    }

    pub fn viewport_center(&self) -> Point<f64, Logical> {
        let vp = self.visible();
        vp.loc + Point::from((vp.size.w / 2.0, vp.size.h / 2.0))
    }

    /// The screen was resized; the viewport keeps its center. No bar reserves anything yet.
    pub fn set_screen_size(&mut self, size: Size<i32, Logical>) {
        self.set_screen(size, Rectangle::from_size(size));
    }

    /// The same, with the part of the new screen that bars leave free.
    pub fn set_screen(&mut self, size: Size<i32, Logical>, area: Rectangle<i32, Logical>) {
        let center = self.viewport_center();
        self.screen = size;
        self.area = area;
        self.zoom = self.zoom.clamp(self.min_zoom(), 1.0);
        self.center_viewport_on(center);
    }

    /// A bar came, went or changed its size: what was at the top-left corner of the free part
    /// stays there.
    pub fn set_area(&mut self, area: Rectangle<i32, Logical>) {
        // A glide arrives first, so it does not stop halfway.
        self.put(self.target());
        let corner = self.visible().loc;
        self.area = area;
        self.zoom = self.zoom.clamp(self.min_zoom(), 1.0);
        self.set_visible_loc(corner);
    }

    /// The canvas got a new size (config); the viewport keeps its center as far as it can.
    pub fn set_size(&mut self, size: Size<i32, Logical>) {
        let center = self.viewport_center();
        self.size = size;
        self.zoom = self.zoom.clamp(self.min_zoom(), 1.0);
        self.center_viewport_on(center);
    }

    /// Moves the viewport; its visible part stays inside the canvas (or centered on it when
    /// zoomed out further than the canvas) and on whole pixels.
    pub fn set_viewport_loc(&mut self, loc: Point<f64, Logical>) {
        self.glide = None;
        self.move_to(loc);
    }

    fn move_to(&mut self, loc: Point<f64, Logical>) {
        let free = self.visible_in((loc, self.zoom));
        let off = free.loc - loc;
        self.viewport_loc = (
            (clamp_axis(free.loc.x, free.size.w, self.size.w as f64) - off.x).round(),
            (clamp_axis(free.loc.y, free.size.h, self.size.h as f64) - off.y).round(),
        )
            .into();
    }

    /// Centers the viewport on a canvas point.
    pub fn center_viewport_on(&mut self, point: Point<f64, Logical>) {
        let vp = self.visible().size;
        self.set_visible_loc(point - Point::from((vp.w / 2.0, vp.h / 2.0)));
    }

    /// Zooms by `factor`, keeping the canvas point under `screen` in place.
    /// Never closer than 1:1, never further out than the whole canvas fitting on screen.
    pub fn zoom_at(&mut self, screen: Point<f64, Logical>, factor: f64) {
        // A pinch reporting a scale of 0 (or nothing sensible) changes nothing.
        if factor.is_nan() || factor <= 0.0 {
            return;
        }
        let anchor = self.screen_to_canvas(screen);
        self.zoom = (self.zoom * factor).clamp(self.min_zoom(), 1.0);
        self.set_viewport_loc(anchor - screen.downscale(self.zoom));
    }

    /// Pans the viewport just far enough that `rect`, with `margin` around it, is completely on
    /// the screen (if it is larger than the screen, its top-left corner).
    pub fn reveal(&mut self, rect: Rectangle<i32, Logical>, margin: i32) {
        let rect = Rectangle::new(
            rect.loc - Point::from((margin, margin)),
            rect.size + Size::from((2 * margin, 2 * margin)),
        );
        let vp = self.visible();
        let axis = |start: f64, len: f64, r_start: i32, r_len: i32| {
            let (r_start, r_len) = (r_start as f64, r_len as f64);
            if r_start < start || r_len > len {
                r_start
            } else {
                start.max(r_start + r_len - len)
            }
        };
        self.set_visible_loc(
            (
                axis(vp.loc.x, vp.size.w, rect.loc.x, rect.size.w),
                axis(vp.loc.y, vp.size.h, rect.loc.y, rect.size.h),
            )
                .into(),
        );
    }

    /// At 1:1, the view snaps to the closest place (per axis, within a tenth of the screen) where
    /// one of the windows `rects` sits exactly in the screen's 2×2 grid (its top-left corner one
    /// `gap` from the screen edge, in steps of half a screen) and is still on the screen. Further
    /// away, or zoomed out, it stays.
    pub fn snap_to_grid(&mut self, rects: &[Rectangle<i32, Logical>], gap: i32) {
        if self.zoom != 1.0 {
            return;
        }
        let screen = [self.area.size.w, self.area.size.h];
        let corner = self.visible().loc;
        let mut loc = [corner.x, corner.y];
        for axis in [0, 1] {
            let step = ((screen[axis] - gap) / 2) as f64;
            let distance = |to: &f64| (to - loc[axis]).abs();
            let closest = (rects.iter())
                .filter_map(|r| {
                    let (start, len) = ([r.loc.x, r.loc.y][axis], [r.size.w, r.size.h][axis]);
                    let origin = (start - gap) as f64;
                    let to = origin + ((loc[axis] - origin) / step).round() * step;
                    let on_screen =
                        to < (start + len) as f64 && to + screen[axis] as f64 > start as f64;
                    on_screen.then_some(to)
                })
                .min_by(|a, b| distance(a).total_cmp(&distance(b)));
            if let Some(to) = closest.filter(|to| distance(to) <= screen[axis] as f64 / 10.0) {
                loc[axis] = to;
            }
        }
        self.set_visible_loc((loc[0], loc[1]).into());
    }

    /// Goes back to a view saved earlier (`viewport_loc` and `zoom`).
    pub fn set_view(&mut self, loc: Point<f64, Logical>, zoom: f64) {
        self.zoom = zoom.clamp(self.min_zoom(), 1.0);
        self.set_viewport_loc(loc);
    }

    /// Shows `rect` (e.g. a cluster) with its top-left corner in the top-left corner of the
    /// screen: at 1:1 if it fits, otherwise zoomed out just enough to fit.
    pub fn focus_on(&mut self, rect: Rectangle<i32, Logical>) {
        let w = self.area.size.w as f64 / rect.size.w.max(1) as f64;
        let h = self.area.size.h as f64 / rect.size.h.max(1) as f64;
        self.zoom = w.min(h).clamp(self.min_zoom(), 1.0);
        self.set_visible_loc(rect.loc.to_f64());
    }

    /// Shows `rect` in the middle of the screen: at 1:1 if it fits, otherwise zoomed out just
    /// enough to fit.
    pub fn show(&mut self, rect: Rectangle<i32, Logical>) {
        let w = self.area.size.w as f64 / rect.size.w.max(1) as f64;
        let h = self.area.size.h as f64 / rect.size.h.max(1) as f64;
        self.zoom = w.min(h).clamp(self.min_zoom(), 1.0);
        let middle = rect.loc.to_f64() + rect.size.to_f64().downscale(2.0).to_point();
        self.center_viewport_on(middle);
    }

    /// Zoom at which the whole canvas fits on the screen.
    fn min_zoom(&self) -> f64 {
        let w = self.area.size.w as f64 / self.size.w as f64;
        let h = self.area.size.h as f64 / self.size.h as f64;
        // Not 0 before the first screen size, or positions on the screen would mean nothing.
        w.min(h).clamp(MIN_ZOOM, 1.0)
    }

    pub fn canvas_to_screen(&self, canvas: Point<f64, Logical>) -> Point<f64, Logical> {
        (canvas - self.viewport_loc).upscale(self.zoom)
    }

    pub fn screen_to_canvas(&self, screen: Point<f64, Logical>) -> Point<f64, Logical> {
        self.viewport_loc + screen.downscale(self.zoom)
    }

    /// Adjusts a window position so the window lies completely inside the canvas.
    pub fn clamp_window_loc(
        &self,
        loc: Point<i32, Logical>,
        window_size: Size<i32, Logical>,
    ) -> Point<i32, Logical> {
        (
            clamp_axis(loc.x as f64, window_size.w as f64, self.size.w as f64) as i32,
            clamp_axis(loc.y as f64, window_size.h as f64, self.size.h as f64) as i32,
        )
            .into()
    }

    /// Position at which a window of the given size is centered in the viewport.
    pub fn centered_in_viewport(&self, window_size: Size<i32, Logical>) -> Point<i32, Logical> {
        let c = self.viewport_center();
        let loc = Point::from((
            c.x - window_size.w as f64 / 2.0,
            c.y - window_size.h as f64 / 2.0,
        ))
        .to_i32_round();
        self.clamp_window_loc(loc, window_size)
    }
}

/// How far a glide is after the share `t` of its time (0 to 1, clamped): fast at first, slowing
/// down to the end (cubic ease-out).
pub fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// The view at `t` (0 to 1) on the way from `from` to `to`. The shown area grows or shrinks
/// evenly, so a zoom does not swing sideways.
fn between(from: View, to: View, t: f64) -> View {
    let lerp = |a: f64, b: f64| a + (b - a) * t;
    let loc = (lerp(from.0.x, to.0.x), lerp(from.0.y, to.0.y));
    (loc.into(), 1.0 / lerp(1.0 / from.1, 1.0 / to.1))
}

/// Keeps an object of length `len` at position `pos` within `0..max`.
/// If the object is larger than the area, it is centered on it.
fn clamp_axis(pos: f64, len: f64, max: f64) -> f64 {
    if len >= max {
        (max - len) / 2.0
    } else {
        pos.clamp(0.0, max - len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Canvas {
        let mut c = Canvas::new((10_000, 6_000).into());
        c.set_screen_size((1920, 1080).into());
        c
    }

    #[test]
    fn glides_slow_down_and_end_where_they_should() {
        assert_eq!(
            [ease_out(0.0), ease_out(1.0), ease_out(2.0)],
            [0.0, 1.0, 1.0]
        );
        assert_eq!(ease_out(0.5), 0.875, "most of the way in the first half");
    }

    #[test]
    fn zoom_stays_a_real_number() {
        // Before the first screen size, and with a pinch that reports nothing sensible.
        let mut c = Canvas::new((10_000, 6_000).into());
        c.zoom_at((0.0, 0.0).into(), 0.0);
        assert!(c.zoom() > 0.0);
        let mut c = canvas();
        for factor in [0.0, f64::NAN, -1.0] {
            c.zoom_at((100.0, 100.0).into(), factor);
            assert_eq!(c.zoom(), 1.0, "{factor}");
        }
        assert!(c.screen_to_canvas((5.0, 5.0).into()).x.is_finite());
    }

    #[test]
    fn viewport_stays_inside_canvas() {
        let mut c = canvas();
        c.set_viewport_loc((-500.0, -500.0).into());
        assert_eq!(c.viewport_loc(), (0.0, 0.0).into());
        c.set_viewport_loc((99_999.0, 99_999.0).into());
        assert_eq!(
            c.viewport_loc(),
            ((10_000 - 1920) as f64, (6_000 - 1080) as f64).into()
        );
    }

    #[test]
    fn view_glides_to_its_target() {
        let mut c = canvas();
        c.set_viewport_loc((1_000.0, 1_000.0).into());
        let slow = Duration::from_secs(60);
        c.glide(slow, |c| c.set_viewport_loc((2_000.0, 1_000.0).into()));
        // Still where it was, on its way.
        assert_eq!(c.view(), ((1_000.0, 1_000.0).into(), 1.0));
        assert_eq!(c.target(), ((2_000.0, 1_000.0).into(), 1.0));
        // A second command starts from where the first one goes.
        c.glide(slow, |c| {
            c.reveal(Rectangle::new((3_900, 1_100).into(), (200, 200).into()), 0)
        });
        assert_eq!(c.target().0, (2_180.0, 1_000.0).into());
        // The user takes over: the glide stops where the view is.
        c.set_viewport_loc((1_500.0, 1_000.0).into());
        assert_eq!(c.target(), c.view());
        assert!(!c.step());

        // Without a duration it jumps; a short glide arrives.
        c.glide(Duration::ZERO, |c| {
            c.set_viewport_loc((500.0, 500.0).into())
        });
        assert_eq!(c.view().0, (500.0, 500.0).into());
        c.glide(Duration::from_millis(1), |c| {
            c.show(Rectangle::from_size((3_840, 2_160).into()))
        });
        std::thread::sleep(Duration::from_millis(2));
        assert!(c.step());
        assert_eq!(c.view(), ((0.0, 0.0).into(), 0.5));
        assert!(!c.step());
    }

    #[test]
    fn zooming_glide_changes_the_shown_area_evenly() {
        let from = ((0.0, 0.0).into(), 1.0);
        let to = ((1_000.0, 500.0).into(), 0.25);
        // Halfway, the shown area is halfway between 1 and 4 times the screen.
        let (loc, zoom) = between(from, to, 0.5);
        assert_eq!(loc, (500.0, 250.0).into());
        assert_eq!(zoom, 1.0 / 2.5);
        assert_eq!(between(from, to, 1.0), to);
    }

    #[test]
    fn view_snaps_into_the_grid_when_almost_there() {
        // 1920×1080 with 16 px gaps: steps of 952 × 532, snapping within 192 × 108.
        let window = Rectangle::new((3016, 2016).into(), (936, 1048).into());
        let full = Rectangle::new((3016, 2016).into(), (1888, 1048).into());
        let mut c = canvas();
        // Half a screen further (a full window's right half on the screen) and 50 px off;
        // 60 px too high.
        c.set_viewport_loc((4002.0, 1940.0).into());
        c.snap_to_grid(&[full], 16);
        assert_eq!(c.viewport_loc(), (3952.0, 2000.0).into());
        // A half window would be off the screen there: no place.
        c.set_viewport_loc((4002.0, 2000.0).into());
        c.snap_to_grid(&[window], 16);
        assert_eq!(c.viewport_loc(), (4002.0, 2000.0).into());
        // Too far on both axes: it stays.
        c.set_viewport_loc((3300.0, 2200.0).into());
        c.snap_to_grid(&[window], 16);
        assert_eq!(c.viewport_loc(), (3300.0, 2200.0).into());
        // Of two windows, the closer place wins.
        let other = Rectangle::new((3416, 2016).into(), (936, 1048).into());
        c.set_viewport_loc((3390.0, 2000.0).into());
        c.snap_to_grid(&[window, other], 16);
        assert_eq!(c.viewport_loc(), (3400.0, 2000.0).into());
        // Zoomed out: never.
        c.zoom_at((0.0, 0.0).into(), 0.5);
        let before = c.viewport_loc();
        c.snap_to_grid(&[window], 16);
        assert_eq!(c.viewport_loc(), before);
    }

    #[test]
    fn show_centers_and_fits() {
        let mut c = canvas();
        // Fits at 1:1: centered on it.
        c.show(Rectangle::new((3000, 2000).into(), (1000, 500).into()));
        assert_eq!(c.zoom(), 1.0);
        assert_eq!(c.viewport_center(), (3500.0, 2250.0).into());
        // Twice the screen width: zoomed out to fit.
        c.show(Rectangle::new((1000, 1000).into(), (3840, 1000).into()));
        assert_eq!(c.zoom(), 0.5);
        assert_eq!(c.viewport_center(), (2920.0, 1500.0).into());
    }

    #[test]
    fn resize_keeps_center() {
        let mut c = canvas();
        c.center_viewport_on((5_000.0, 3_000.0).into());
        c.set_screen_size((800, 600).into());
        assert_eq!(c.viewport_center(), (5_000.0, 3_000.0).into());
    }

    #[test]
    fn a_bar_moves_the_layout_into_the_free_part() {
        let mut c = Canvas::new((10_000, 6_000).into());
        c.set_screen_size((1920, 1080).into());
        c.set_viewport_loc((1_000.0, 1_000.0).into());
        // A bar at the top: what was in the corner moves down below it.
        let area = Rectangle::new((0, 40).into(), (1920, 1040).into());
        c.set_area(area);
        assert_eq!(c.viewport_loc(), (1_000.0, 960.0).into());
        assert_eq!(c.visible().loc, (1_000.0, 1_000.0).into());
        c.focus_on(Rectangle::new((2_000, 2_000).into(), (500, 500).into()));
        assert_eq!(c.visible().loc, (2_000.0, 2_000.0).into());
        // The top edge of the canvas can be brought out from under the bar.
        c.set_viewport_loc((0.0, -500.0).into());
        assert_eq!(c.viewport_loc(), (0.0, -40.0).into());
    }

    #[test]
    fn center_viewport() {
        let mut c = canvas();
        c.center_viewport_on((5_000.0, 3_000.0).into());
        assert_eq!(c.viewport_center(), (5_000.0, 3_000.0).into());
    }

    #[test]
    fn screen_canvas_conversion() {
        let mut c = canvas();
        c.set_viewport_loc((1_000.0, 2_000.0).into());
        let p = (1_010.0, 2_020.0).into();
        assert_eq!(c.canvas_to_screen(p), (10.0, 20.0).into());
        assert_eq!(c.screen_to_canvas((10.0, 20.0).into()), p);
    }

    #[test]
    fn zoom_keeps_point_under_pointer() {
        let mut c = canvas();
        c.set_viewport_loc((1_000.0, 1_000.0).into());
        let pointer = (960.0, 540.0).into();
        let before = c.screen_to_canvas(pointer);
        c.zoom_at(pointer, 0.5);
        assert_eq!(c.zoom(), 0.5);
        assert_eq!(c.screen_to_canvas(pointer), before);
        assert_eq!(c.canvas_to_screen(before), pointer);
    }

    #[test]
    fn zoom_limits() {
        let mut c = canvas();
        c.zoom_at((0.0, 0.0).into(), 10.0);
        assert_eq!(c.zoom(), 1.0);
        // Whole canvas fits: limited by the height, 1080 / 6000.
        c.zoom_at((0.0, 0.0).into(), 0.0001);
        assert_eq!(c.zoom(), 0.18);
        assert_eq!(c.viewport().size.h, 6_000.0);
    }

    #[test]
    fn focus_on_a_cluster_that_fits() {
        let mut c = canvas();
        c.zoom_at((0.0, 0.0).into(), 0.5);
        c.focus_on(Rectangle::new((3_000, 2_000).into(), (1_200, 800).into()));
        assert_eq!(c.zoom(), 1.0);
        assert_eq!(c.viewport_loc(), (3_000.0, 2_000.0).into());
    }

    #[test]
    fn focus_on_a_cluster_too_large_zooms_out() {
        let mut c = canvas();
        // Twice the screen width, the height fits: zoom 0.5, top-left corner on the screen corner.
        c.focus_on(Rectangle::new((3_000, 2_000).into(), (3_840, 900).into()));
        assert_eq!(c.zoom(), 0.5);
        assert_eq!(c.viewport_loc(), (3_000.0, 2_000.0).into());
        assert_eq!(
            c.canvas_to_screen((3_000.0, 2_000.0).into()),
            (0.0, 0.0).into()
        );
        // Too tall instead: limited by the height.
        c.focus_on(Rectangle::new((3_000, 2_000).into(), (1_000, 2_160).into()));
        assert_eq!(c.zoom(), 0.5);
    }

    #[test]
    fn smaller_canvas_keeps_the_viewport_inside() {
        let mut c = canvas();
        c.zoom_at((0.0, 0.0).into(), 0.18);
        c.set_viewport_loc((8_000.0, 5_000.0).into());
        c.set_size((5_000, 3_000).into());
        // Zoom limited to the whole (smaller) canvas: it fits the height and is centered
        // horizontally (the screen is wider than the canvas).
        assert_eq!(c.zoom(), 1080.0 / 3000.0);
        let vp = c.viewport();
        assert_eq!((vp.loc.y, vp.size.h), (0.0, 3_000.0));
        assert!((vp.loc.x + vp.size.w / 2.0 - 2_500.0).abs() < 1.0, "{vp:?}");
        // Zoomed in again, the viewport stays inside the canvas.
        c.zoom_at((960.0, 540.0).into(), 10.0);
        let vp = c.viewport();
        assert!(vp.loc.x >= 0.0 && vp.loc.x + vp.size.w <= 5_000.0, "{vp:?}");
    }

    #[test]
    fn reveal_pans_just_enough() {
        let mut c = canvas();
        c.set_viewport_loc((1_000.0, 1_000.0).into());
        // Already visible: nothing moves.
        c.reveal(Rectangle::new((1_100, 1_100).into(), (500, 400).into()), 0);
        assert_eq!(c.viewport_loc(), (1_000.0, 1_000.0).into());
        // Sticking out on the right: the right edge lands on the screen edge.
        c.reveal(Rectangle::new((2_700, 1_100).into(), (500, 400).into()), 0);
        assert_eq!(c.viewport_loc(), (3_200.0 - 1_920.0, 1_000.0).into());
        // Above the screen: its top edge lands on the screen's top edge.
        c.reveal(Rectangle::new((1_500, 600).into(), (500, 400).into()), 0);
        assert_eq!(c.viewport_loc(), (3_200.0 - 1_920.0, 600.0).into());
        // With a margin, it keeps that much space to the screen edge.
        c.reveal(Rectangle::new((1_500, 400).into(), (500, 400).into()), 16);
        assert_eq!(c.viewport_loc(), (3_200.0 - 1_920.0, 384.0).into());
    }

    #[test]
    fn saved_view_comes_back() {
        let mut c = canvas();
        c.zoom_at((300.0, 200.0).into(), 0.5);
        let (loc, zoom) = (c.viewport_loc(), c.zoom());
        c.focus_on(Rectangle::new((3_000, 2_000).into(), (1_920, 1_080).into()));
        c.set_view(loc, zoom);
        assert_eq!((c.viewport_loc(), c.zoom()), (loc, zoom));
    }

    #[test]
    fn window_stays_inside_canvas() {
        let c = canvas();
        let size = (800, 600).into();
        assert_eq!(
            c.clamp_window_loc((-50, 9_999).into(), size),
            (0, 6_000 - 600).into()
        );
    }

    #[test]
    fn new_window_centered() {
        let mut c = canvas();
        c.set_viewport_loc((1_000.0, 1_000.0).into());
        let loc = c.centered_in_viewport((800, 600).into());
        assert_eq!(loc, (1_000 + 960 - 400, 1_000 + 540 - 300).into());
    }

    #[test]
    fn screen_larger_than_canvas_centers_it() {
        let mut c = Canvas::new((1_000, 1_000).into());
        c.set_screen_size((1920, 1080).into());
        c.set_viewport_loc((300.0, 300.0).into());
        assert_eq!(c.viewport_loc(), (-460.0, -40.0).into());
    }
}
