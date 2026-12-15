//! Arranging windows on the screen: fullscreen (Mod+F) and layout templates (Mod+R), plus the
//! template menu. The template geometry itself lives in `layout.rs`.

use smithay::{
    desktop::Window,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    utils::{IsAlive, Logical, Point, Size},
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

use crate::{
    InfinityDesk,
    cluster::{Rect, TOUCH_TOLERANCE, dock_spot, insert_spot, touching},
    config::Rules,
    grabs::MIN_WINDOW_SIZE,
    handlers::asked_fullscreen,
    layout,
    monitor::Monitor,
    navigate::Dir,
    render::{OUTLINE_WIDTH, Outline},
    resize,
    state::{Resizing, new_size},
};

const MENU_COLOR: [f32; 4] = [0.15, 0.15, 0.18, 1.0];
const SLOT_COLOR: [f32; 4] = [0.33, 0.33, 0.39, 1.0];
/// The template "half | half" (see `layout::TEMPLATES`).
const HALF_HALF: usize = 1;
/// Templates with fewer slots than the cluster has windows cannot be chosen.
const SLOT_DISABLED_COLOR: [f32; 4] = [0.2, 0.2, 0.23, 1.0];
/// The arrows of the placement menu: their size and distance from the screen edge (screen pixels),
/// a dark disc with a light arrow (premultiplied).
const ARROW: i32 = 64;
const ARROW_MARGIN: i32 = 12;
const ARROW_BACK: [f32; 4] = [0.08, 0.08, 0.1, 0.9];
const ARROW_FORE: [f32; 4] = [0.95, 0.95, 0.97, 1.0];
/// How much of the accent color fills the spot a new window would get.
const PREVIEW_ALPHA: f32 = 0.25;

/// Where the placement menu puts a new window, and the windows that move for it (with their
/// place now) and how far.
type InsertPlan = (Rect, Point<i32, Logical>, Vec<(Window, Rect)>);

/// A fullscreen window and what to restore when it leaves fullscreen.
pub struct Fullscreen {
    pub window: Window,
    /// Its place on the canvas before.
    rect: Rect,
    /// The view before (viewport position and zoom).
    view: (Point<f64, Logical>, f64),
}

/// The open template menu.
pub struct LayoutMenu {
    /// The active window; its cluster gets arranged.
    pub window: Window,
    /// Template and slot under the pointer.
    pub hover: Option<(usize, usize)>,
}

/// Slots of the last applied template that no window took. New windows fill them in order.
pub struct FreeSlots {
    /// A window of the template and where its slot was, so the slots move along with the cluster.
    anchor: Window,
    anchor_loc: Point<i32, Logical>,
    slots: Vec<Rect>,
}

impl InfinityDesk {
    /// Mod+F: the window covers the screen, on top of everything; again: back to its place.
    pub fn toggle_fullscreen(&mut self, window: &Window) {
        if !self.end_fullscreen_of(window) {
            self.start_fullscreen(window);
        }
    }

    /// Ends fullscreen if `window` is the one; false if it is not.
    pub fn end_fullscreen_of(&mut self, window: &Window) -> bool {
        let monitor = self.fullscreen_monitor(window);
        if let Some(i) = monitor {
            self.on_monitor(i, |state| state.end_fullscreen());
        }
        monitor.is_some()
    }

    /// The window takes the size of the monitor it is on and the view goes there at 1:1. The
    /// canvas underneath stays as it is; the window's neighbors are just covered meanwhile.
    pub fn start_fullscreen(&mut self, window: &Window) {
        self.finish_resize_glide();
        let Some(rect) = self.space.element_geometry(window) else {
            return;
        };
        let i = self.monitor_of(window);
        self.on_monitor(i, |state| {
            state.end_fullscreen();
            // A template menu would stay open hidden behind it, taking the keys.
            state.monitor.layout_menu = None;
            let view = state.monitor.canvas.target();
            state.monitor.fullscreen = Some(Fullscreen {
                window: window.clone(),
                rect,
                view,
            });
            state.fit_fullscreen();
        });
        self.focus_window(window);
        self.emit("window.fullscreen", &[window], Some(true));
    }

    /// Sizes the fullscreen window to the screen (also when the screen changes size).
    pub fn fit_fullscreen(&mut self) {
        let Some(window) = self.monitor.fullscreen.as_ref().map(|f| f.window.clone()) else {
            return;
        };
        let Some(rect) = self.space.element_geometry(&window) else {
            return;
        };
        // All of the screen, over the bars too.
        let screen = self.monitor.canvas.screen_size();
        self.glide_view(|c| c.set_view(rect.loc.to_f64(), 1.0));
        let target = Rect::new(self.monitor.canvas.target().0.to_i32_round(), screen);
        self.resize_to(&window, target, Some(true));
    }

    /// Puts the fullscreen window (if any) back to its place and restores the view.
    pub fn end_fullscreen(&mut self) {
        let Some(Fullscreen { window, rect, view }) = self.monitor.fullscreen.take() else {
            return;
        };
        self.glide_view(|c| c.set_view(view.0, view.1));
        if window.alive() {
            self.resize_to(&window, rect, Some(false));
            self.emit("window.fullscreen", &[&window], Some(false));
        }
    }

    /// The size of monitor `i` changes, or the part of it bars leave free (`area`). The windows
    /// there follow: half stays half and full stays full, and what was in the top-left corner
    /// stays there. Clusters that cannot (dialogs, undocked windows, one that would get too
    /// small) keep their sizes, only their middle moves along.
    pub fn change_screen(&mut self, i: usize, size: Size<i32, Logical>, area: Rect) {
        self.finish_resize_glide();
        let clusters: Vec<Vec<Window>> = (self.all_clusters().into_iter())
            .filter(|(_, bbox)| self.monitor_showing(*bbox) == i)
            .map(|(geos, _)| geos.into_iter().map(|(w, _)| w).collect())
            .collect();
        let opening = match i == self.monitor.current() {
            true => self.unplaced.clone(),
            false => Vec::new(),
        };
        self.on_monitor(i, |state| {
            let monitor: &mut Monitor = &mut state.monitor;
            let from = monitor.canvas.area();
            // Behind a fullscreen window, the view it goes back to counts.
            let corner = match &mut monitor.fullscreen {
                Some(f) => {
                    let corner = monitor.canvas.visible_in(f.view).loc;
                    f.view.0 = corner - area.loc.to_f64().downscale(f.view.1);
                    corner
                }
                None => monitor.canvas.target_visible().loc,
            };
            monitor.canvas.set_screen(size, area);
            // Not if there is no room for windows (no size yet, or bars that take everything).
            let gap = state.config.gaps;
            let room = |s: Size<i32, Logical>| {
                resize::window_len(s.w.min(s.h), gap, false) >= MIN_WINDOW_SIZE
            };
            if from.size != area.size && room(from.size) && room(area.size) {
                // Windows in the corner of the screen lie one gap from it.
                let fixed = corner + Point::from((gap, gap)).to_f64();
                for windows in clusters {
                    state.fit_cluster(windows, fixed, from.size, area.size);
                }
                for window in opening {
                    state.fit_opening(&window, fixed, from.size, area.size);
                }
            }
            state.fit_fullscreen();
        });
    }

    /// Gives a cluster the sizes of a screen of size `to` instead of `from`, with the distances
    /// around `fixed` in proportion (see `change_screen`).
    fn fit_cluster(
        &mut self,
        windows: Vec<Window>,
        fixed: Point<f64, Logical>,
        from: Size<i32, Logical>,
        to: Size<i32, Logical>,
    ) {
        let gap = self.config.gaps;
        let (windows, old): (Vec<Window>, Vec<Rect>) = (windows.into_iter())
            .filter_map(|w| Some((w.clone(), self.placed_rect(&w)?)))
            .unzip();
        let bbox = |rects: &[Rect]| rects.iter().copied().reduce(|a, b| a.merge(b));
        let mut new = resize::to_screen(&old, fixed, from, to, gap);
        let (Some(old_box), Some(new_box)) = (bbox(&old), bbox(&new)) else {
            return;
        };
        if (windows.iter().zip(&new)).all(|(w, r)| self.takes_size(w, r.size)) {
            // Free slots of its template as well.
            if let Some(free) = (self.free_slots.as_mut()).filter(|f| windows.contains(&f.anchor)) {
                let anchor = free.anchor_loc.to_f64();
                free.slots = resize::to_screen(&free.slots, anchor, from, to, gap);
            }
        } else {
            let middle = |r: Rect| r.loc + r.size.downscale(2).to_point();
            let shift = middle(new_box) - middle(old_box);
            new = (old.iter().map(|r| Rect::new(r.loc + shift, r.size))).collect();
        }
        // Never off the canvas.
        let Some(new_box) = bbox(&new) else {
            return;
        };
        let inside = (self.monitor.canvas).clamp_window_loc(new_box.loc, new_box.size);
        for ((window, old), mut rect) in windows.into_iter().zip(old).zip(new) {
            rect.loc += inside - new_box.loc;
            match &mut self.monitor.fullscreen {
                Some(f) if f.window == window => f.rect = rect,
                _ if rect.size != old.size => self.resize_to(&window, rect, None),
                _ => {
                    let geo = self.space.element_geometry(&window);
                    let geos = geo.map(|geo| (window, geo)).into_iter().collect();
                    self.shift_windows(geos, rect.loc - old.loc);
                }
            }
        }
    }

    /// The same for a window that is not shown yet but was already asked for a size.
    fn fit_opening(
        &mut self,
        window: &Window,
        fixed: Point<f64, Logical>,
        from: Size<i32, Logical>,
        to: Size<i32, Logical>,
    ) {
        let toplevel = window.toplevel().unwrap();
        let Some(size) = toplevel.with_pending_state(|s| s.size) else {
            return;
        };
        let slot = self.resizing.get_mut(window);
        let old = Rect::new(
            slot.as_ref().map_or(fixed.to_i32_round(), |s| s.rect.loc),
            size,
        );
        let new = resize::to_screen(&[old], fixed, from, to, self.config.gaps)[0];
        if let Some(slot) = slot {
            slot.rect = new;
        }
        toplevel.with_pending_state(|s| s.size = Some(new.size));
        toplevel.send_pending_configure();
    }

    /// Asks a window for a new size and puts it at `rect` (see `place_resized`).
    pub fn resize_to(&mut self, window: &Window, rect: Rect, fullscreen: Option<bool>) {
        let anchor_end = [false; 2];
        self.resizing
            .insert(window.clone(), Resizing { rect, anchor_end });
        let toplevel = window.toplevel().unwrap();
        toplevel.with_pending_state(|s| {
            s.size = Some(rect.size);
            match fullscreen {
                Some(true) => s.states.set(xdg_toplevel::State::Fullscreen),
                Some(false) => s.states.unset(xdg_toplevel::State::Fullscreen),
                None => false,
            };
        });
        toplevel.send_pending_configure();
        self.place_resized(window, true);
    }

    /// Mod+R: opens the template menu for the cluster of `window`, or closes it.
    pub fn toggle_layout_menu(&mut self, window: Option<Window>) {
        if self.monitor.layout_menu.take().is_some() {
            return;
        }
        self.end_fullscreen();
        self.monitor.layout_menu = window.map(|window| LayoutMenu {
            window,
            hover: None,
        });
    }

    /// Number of windows in the cluster the menu was opened for.
    fn menu_cluster_len(&self) -> usize {
        (self.monitor.layout_menu.as_ref()).map_or(0, |m| self.clusters.members(&m.window).len())
    }

    /// Chooses a template in the open menu, with the active window into `slot` (or wherever it
    /// fits best). Templates with too few slots do nothing.
    pub fn choose_template(&mut self, template: usize, slot: Option<usize>) {
        let enough = layout::TEMPLATES[template].len() >= self.menu_cluster_len();
        if let Some(menu) = self.monitor.layout_menu.take_if(|_| enough) {
            self.apply_template(&menu.window, template, slot);
        }
    }

    /// Arranges the cluster of `window` in `template` so that it fills exactly one screen
    /// (with gaps), starting at the cluster's top-left corner, and shows it at 1:1.
    fn apply_template(&mut self, window: &Window, template: usize, slot: Option<usize>) {
        let (windows, rects): (Vec<Window>, Vec<Rect>) = (self.clusters.members(window))
            .into_iter()
            .filter_map(|w| Some((w.clone(), self.space.element_geometry(&w)?)))
            .unzip();
        let Some(bbox) = rects.iter().copied().reduce(|a, b| a.merge(b)) else {
            return;
        };
        let screen = self.monitor.canvas.area().size;
        let gap = self.config.gaps;
        // The screen starts one gap before the cluster's top-left corner.
        let loc = bbox.loc - Point::from((gap, gap));
        let area = Rect::new(self.monitor.canvas.clamp_window_loc(loc, screen), screen);
        let slots = layout::slots(template, area, gap);
        let active = windows.iter().position(|w| w == window).unwrap_or(0);
        let slot_of = layout::assign(&rects, active, slot, &slots);

        // The cluster is docked anew: windows whose slots touch.
        for w in &windows {
            self.clusters.remove(w);
        }
        for (i, a) in windows.iter().enumerate() {
            for (j, b) in windows.iter().enumerate().skip(i + 1) {
                if touching(&slots[slot_of[i]], &slots[slot_of[j]], gap) {
                    self.clusters.join(a, b);
                }
            }
        }
        for (w, &s) in windows.iter().zip(&slot_of) {
            self.resize_to(w, slots[s], None);
        }
        self.push_others_aside(&windows, area);
        self.free_slots = Some(FreeSlots {
            anchor: window.clone(),
            anchor_loc: slots[slot_of[active]].loc,
            slots: (slots.iter().enumerate())
                .filter(|(s, _)| !slot_of.contains(s))
                .map(|(_, r)| *r)
                .collect(),
        });
        self.glide_view(|c| c.focus_on(area));
        self.focus_window(window);
    }

    /// Clusters other than the one of `own` that are in the way of `area` move aside (see
    /// `layout::push_aside`). Dialogs float and stay.
    fn push_others_aside(&mut self, own: &[Window], area: Rect) {
        let others: Vec<_> = (self.all_clusters().into_iter())
            .filter(|(geos, _)| !geos.iter().any(|(w, _)| own.contains(w)))
            .filter(|(geos, _)| {
                geos.iter()
                    .any(|(w, _)| w.toplevel().unwrap().parent().is_none())
            })
            .collect();
        let boxes: Vec<Rect> = others.iter().map(|(_, bbox)| *bbox).collect();
        let shifts = layout::push_aside(area, &boxes, self.config.gaps);
        for ((geos, bbox), shift) in others.into_iter().zip(shifts) {
            // Never off the canvas.
            let to = self
                .monitor
                .canvas
                .clamp_window_loc(bbox.loc + shift, bbox.size);
            self.shift_windows(geos, to - bbox.loc);
        }
    }

    /// Does a new window ask on which side of the active window it goes (the placement menu)?
    /// Main windows that would dock next to the active window on this monitor do, unless they
    /// have a fixed size (splash screens, like Steam's while it loads) or open fullscreen.
    pub fn asks_placement(&self, window: &Window, rules: &Rules) -> bool {
        let active = self.active.as_ref().and_then(|a| self.placed_rect(a));
        self.config.ask_placement
            && rules.dock
            && !rules.open_fullscreen
            && window.toplevel().unwrap().parent().is_none()
            && !asked_fullscreen(window)
            && !fixed_size(window)
            && self.fullscreen_window().is_none()
            && active.is_some_and(|r| self.monitor_showing(r) == self.monitor.current())
    }

    /// The choice in the placement menu for the window that asks: on side `dir` of the active
    /// window (the windows of its cluster beyond that side move on, other clusters aside), or
    /// (`None`, or no room there) where it would go without the menu. The next one asks then.
    pub fn choose_place(&mut self, dir: Option<Dir>) {
        if self.asking.is_empty() {
            return;
        }
        let window = self.asking.remove(0);
        self.ask_hover = None;
        let Some(size) = new_size(&window) else {
            return;
        };
        let plan = dir.and_then(|dir| self.insert_plan(dir, size));
        let Some((spot, shift, moving)) = plan else {
            let spot = self.spot_next_to_active(&window, size);
            return self.open_window(window, size, spot);
        };
        let area = (moving.iter())
            .map(|(_, r)| Rect::new(r.loc + shift, r.size))
            .fold(spot, |a, b| a.merge(b));
        self.shift_windows(moving, shift);
        self.open_window(window.clone(), size, Some(spot));
        // After docking, so clusters pushed next to it do not dock to it.
        self.push_others_aside(&self.clusters.members(&window), area);
    }

    /// Where the placement menu puts a new window of `size` on side `dir` of the active window,
    /// and which windows of its cluster move how far for it (see `cluster::insert_spot`). All
    /// within the canvas.
    fn insert_plan(&self, dir: Dir, size: Size<i32, Logical>) -> Option<InsertPlan> {
        let active = self.active.as_ref()?;
        let (windows, rects) = self.cluster_rects(active);
        let step = match dir {
            Dir::Left => (-1, 0),
            Dir::Right => (1, 0),
            Dir::Up => (0, -1),
            Dir::Down => (0, 1),
        };
        let a = self.placed_rect(active)?;
        let (spot, shift, moving) = insert_spot(&a, step, size, &rects, self.config.gaps)?;
        let moving: Vec<_> = (moving.into_iter())
            .map(|i| (windows[i].clone(), rects[i]))
            .collect();
        let canvas = Rect::from_size(self.monitor.canvas.size());
        let inside = canvas.contains_rect(spot)
            && (moving.iter()).all(|(_, r)| canvas.contains_rect(Rect::new(r.loc + shift, r.size)));
        inside.then_some((spot, shift, moving))
    }

    /// The arrows of the placement menu on the screen, while a window asks: in the middle of
    /// each side of the active window (kept on the screen).
    pub fn place_arrows(&self) -> Vec<(Dir, Rect)> {
        let active = self.active.as_ref().filter(|_| !self.asking.is_empty());
        let Some(geo) = active.and_then(|a| self.placed_rect(a)) else {
            return Vec::new();
        };
        let r = self.screen_rect(geo);
        let screen = self.monitor.canvas.screen_size();
        let half = ARROW / 2;
        let keep = |v: i32, max: i32| v.clamp(half + ARROW_MARGIN, max - half - ARROW_MARGIN);
        let (cx, cy) = (r.loc.x + r.size.w / 2, r.loc.y + r.size.h / 2);
        let arrow = |dir, (x, y): (i32, i32)| {
            let loc = (keep(x, screen.w) - half, keep(y, screen.h) - half);
            (dir, Rect::new(loc.into(), (ARROW, ARROW).into()))
        };
        vec![
            arrow(Dir::Left, (r.loc.x, cy)),
            arrow(Dir::Right, (r.loc.x + r.size.w, cy)),
            arrow(Dir::Up, (cx, r.loc.y)),
            arrow(Dir::Down, (cx, r.loc.y + r.size.h)),
        ]
    }

    /// The arrow of the placement menu at a point on the screen.
    pub fn arrow_at(&self, on_screen: Point<f64, Logical>) -> Option<Dir> {
        let half = ARROW as f64 / 2.0;
        (self.place_arrows().into_iter())
            .find(|(_, r)| {
                let middle = r.loc.to_f64() + Point::from((half, half));
                let d = on_screen - middle;
                d.x * d.x + d.y * d.y <= half * half
            })
            .map(|(dir, _)| dir)
    }

    /// What the placement menu draws (front to back): the arrows, where the new window would go
    /// for the arrow under the pointer, a frame around the active window.
    pub fn place_menu_outlines(&self) -> Vec<Outline> {
        let arrows = self.place_arrows();
        let (Some(active), false) = (self.active.as_ref(), arrows.is_empty()) else {
            return Vec::new();
        };
        let accent = self.config.accent;
        let radius = self.config.corner_radius as f64 * self.monitor.canvas.zoom();
        let outline = |rect: Rect, width: i32, color| Outline {
            rect,
            grow: -width,
            width,
            radius,
            color,
            window: None,
            arrow: None,
        };
        let mut outlines: Vec<Outline> = (arrows.into_iter())
            .map(|(dir, rect)| {
                let hover = self.ask_hover == Some(dir);
                let (x, y) = match dir {
                    Dir::Left => (-1.0, 0.0),
                    Dir::Right => (1.0, 0.0),
                    Dir::Up => (0.0, -1.0),
                    Dir::Down => (0.0, 1.0),
                };
                Outline {
                    radius: 0.0,
                    color: if hover { accent } else { ARROW_BACK },
                    arrow: Some(([x, y], if hover { ARROW_BACK } else { ARROW_FORE })),
                    ..outline(rect, ARROW, accent)
                }
            })
            .collect();
        let size = self.asking.first().and_then(new_size);
        let preview = (self.ask_hover.zip(size)).and_then(|(d, s)| self.insert_plan(d, s));
        if let Some((spot, ..)) = preview {
            let rect = self.screen_rect(spot);
            let fill = accent.map(|c| c * PREVIEW_ALPHA);
            outlines.push(outline(rect, OUTLINE_WIDTH, accent));
            outlines.push(outline(rect, rect.size.w.max(rect.size.h), fill));
        }
        if let Some(geo) = self.placed_rect(active) {
            outlines.push(outline(self.screen_rect(geo), OUTLINE_WIDTH, accent));
        }
        outlines
    }

    /// A free template slot for a new window: the first one that is on the screen. Slots that
    /// another window covers by now are dropped.
    pub fn take_free_slot(&mut self) -> Option<Rect> {
        let free = self.free_slots.as_mut()?;
        let Some(anchor) = self.space.element_geometry(&free.anchor) else {
            self.free_slots = None;
            return None;
        };
        // Windows being resized count with the size they are about to get.
        let target = |w: &Window| {
            (self.resizing.get(w).map(|r| r.rect)).or_else(|| self.space.element_geometry(w))
        };
        let anchor = target(&free.anchor).unwrap_or(anchor);
        let shift = anchor.loc - free.anchor_loc;
        let covered = |slot: &Rect| {
            (self.space.elements().filter_map(target)).any(|r| {
                r.intersection(*slot)
                    .is_some_and(|i| i.size.w > TOUCH_TOLERANCE && i.size.h > TOUCH_TOLERANCE)
            })
        };
        let viewport = self.monitor.canvas.visible().to_i32_round();
        free.slots
            .retain(|r| !covered(&Rect::new(r.loc + shift, r.size)));
        let i = (free.slots.iter())
            .position(|r| viewport.contains_rect(Rect::new(r.loc + shift, r.size)))?;
        let slot = free.slots.remove(i);
        Some(Rect::new(slot.loc + shift, slot.size))
    }

    /// A new window that got `slot` went away before it was placed: the slot is free again.
    pub fn give_back_slot(&mut self, slot: Rect) {
        let anchor = (self.free_slots.as_ref()).and_then(|f| self.target_rect(&f.anchor));
        if let (Some(free), Some(anchor)) = (&mut self.free_slots, anchor) {
            let shift = anchor.loc - free.anchor_loc;
            free.slots.insert(0, Rect::new(slot.loc - shift, slot.size));
        }
    }

    /// The window that free slots move along with is gone: they are forgotten.
    pub fn forget_slot_anchor(&mut self, window: &Window) {
        if self
            .free_slots
            .as_ref()
            .is_some_and(|f| &f.anchor == window)
        {
            self.free_slots = None;
        }
    }

    /// Two windows swapped places: free slots move along with the anchor's place, not with it.
    pub fn swap_slot_anchor(&mut self, a: &Window, b: &Window) {
        if let Some(free) = &mut self.free_slots {
            if &free.anchor == a {
                free.anchor = b.clone();
            } else if &free.anchor == b {
                free.anchor = a.clone();
            }
        }
    }

    /// Where a new window docks next to the active window (see `cluster::dock_spot`). Dialogs
    /// stay free, in the middle of the screen.
    pub fn spot_next_to_active(&self, window: &Window, size: Size<i32, Logical>) -> Option<Rect> {
        if window.toplevel().unwrap().parent().is_some() {
            return None;
        }
        let active = self.placed_rect(self.active.as_ref()?)?;
        // The active window is on another monitor: the new one belongs on the current one.
        if self.monitor_showing(active) != self.monitor.current() {
            return None;
        }
        let others: Vec<Rect> = (self.space.elements())
            .filter_map(|w| self.placed_rect(w))
            .collect();
        let canvas = Rect::from_size(self.monitor.canvas.size());
        let visible = self.monitor.canvas.visible().to_i32_round();
        dock_spot(&active, size, &others, &visible, &canvas, self.config.gaps)
    }

    /// Where a new window goes that docks nowhere: the left half of the screen, around the
    /// middle of the view. New windows also get its size.
    pub fn free_slot(&self) -> Rect {
        let screen = self.monitor.canvas.area().size;
        let area = Rect::new(self.monitor.canvas.centered_in_viewport(screen), screen);
        layout::slots(HALF_HALF, area, self.config.gaps)[0]
    }

    /// The same, but a fullscreen window counts at its place before (new windows dock there).
    fn placed_rect(&self, window: &Window) -> Option<Rect> {
        match &self.monitor.fullscreen {
            Some(f) if &f.window == window => Some(f.rect),
            _ => self.target_rect(window),
        }
    }

    /// Where a window is, or is about to be while it changes its size.
    pub fn target_rect(&self, window: &Window) -> Option<Rect> {
        (self.resizing.get(window).map(|r| r.rect)).or_else(|| self.space.element_geometry(window))
    }

    /// A new window that got a template slot or a spot next to the active window: docks to
    /// the windows around it.
    pub fn dock_into_slot(&mut self, window: &Window, slot: Rect) {
        let neighbors: Vec<Window> = (self.space.elements())
            .filter(|w| *w != window)
            .filter(|w| {
                let geo = self.placed_rect(w);
                geo.is_some_and(|r| touching(&r, &slot, self.config.gaps))
            })
            .cloned()
            .collect();
        for n in neighbors {
            self.clusters.join(window, &n);
            self.emit("cluster.dock", &[window, &n], None);
        }
    }

    /// Solid rectangles drawn on top of everything (screen coordinates, front to back): the
    /// template menu.
    pub fn menu_bars(&self) -> Vec<(Rect, [f32; 4])> {
        let Some(menu) = &self.monitor.layout_menu else {
            return Vec::new();
        };
        let screen = self.monitor.canvas.screen_size();
        let needed = self.clusters.members(&menu.window).len();
        let mut bars = Vec::new();
        for (t, slots) in layout::menu_slots(screen).into_iter().enumerate() {
            let enabled = slots.len() >= needed;
            for (s, r) in slots.into_iter().enumerate() {
                let color = match (enabled, menu.hover) {
                    (false, _) => SLOT_DISABLED_COLOR,
                    (true, Some(hover)) if hover == (t, s) => self.config.accent,
                    _ => SLOT_COLOR,
                };
                bars.push((r, color));
            }
        }
        bars.push((layout::menu_panel(screen), MENU_COLOR));
        bars
    }
}

/// A window that cannot change its size (min and max size the same), like a splash screen.
fn fixed_size(window: &Window) -> bool {
    let surface = window.toplevel().unwrap().wl_surface();
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let s = cached.current();
        s.min_size.w > 0 && s.min_size.h > 0 && s.min_size == s.max_size
    })
}
