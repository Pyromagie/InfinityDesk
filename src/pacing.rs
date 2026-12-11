//! When programs' pictures may go on screen: a picture can wait until the one before it was
//! shown (fifo: Vulkan games with vsync) or until a time (commit-timing: video players). Smithay
//! holds such pictures back; InfinityDesk lets them through as it draws.

use std::{cell::Cell, time::Duration};

use smithay::{
    desktop::{Window, layer_map_for_output, utils::with_surfaces_surface_tree},
    input::pointer::CursorImageStatus,
    output::Output,
    reexports::wayland_server::{Client, Resource, protocol::wl_surface::WlSurface},
    utils::{Clock, Monotonic},
    wayland::seat::WaylandFocus,
    wayland::{
        commit_timing::CommitTimerBarrierStateUserData,
        compositor::{CompositorHandler, SurfaceData, with_states},
        fifo::FifoBarrierCachedState,
    },
};

use crate::state::{InfinityDesk, UNSEEN_FRAMES};

/// When a window's waiting pictures were last let through while out of sight.
struct FifoReleased(Cell<Option<Duration>>);

impl InfinityDesk {
    /// Before drawing a frame that is on screen in about `frame`: pictures timed for then or
    /// earlier go through. Whether others still wait for a later time.
    pub fn release_timed(&mut self, frame: Duration) -> bool {
        let target = Clock::<Monotonic>::new().now() + frame;
        let mut waiting = false;
        let mut released = Vec::new();
        self.each_surface(|surface, states| {
            let Some(timers) = states.data_map.get::<CommitTimerBarrierStateUserData>() else {
                return;
            };
            let mut timers = timers.lock().unwrap();
            if timers.signal_until(target) {
                released.push(surface.clone());
            }
            waiting |= timers.next_deadline().is_some();
        });
        self.take_held_back(released);
        waiting
    }

    /// After drawing `output` with `windows` on it (and whether each is in sight): pictures
    /// waiting for the one before to be shown go through. Out of sight, and for windows their
    /// program hid, only about once a second, as with frame callbacks.
    pub fn release_fifo(&mut self, output: &Output, time: Duration, windows: &[(Window, bool)]) {
        let mut roots: Vec<WlSurface> = Vec::new();
        for (window, seen) in windows {
            let surface = window.wl_surface();
            if *seen || surface.is_some_and(|s| unseen_due(&s, time)) {
                window.with_surfaces(|surface, _| roots.push(surface.clone()));
            }
        }
        let shown = |s: &WlSurface| {
            self.space
                .elements()
                .any(|w| w.wl_surface().as_deref() == Some(s))
        };
        for toplevel in self.xdg_shell_state.toplevel_surfaces() {
            let surface = toplevel.wl_surface();
            if !shown(surface) && unseen_due(surface, time) {
                roots.push(surface.clone());
            }
        }
        for layer in layer_map_for_output(output).layers() {
            layer.with_surfaces(|surface, _| roots.push(surface.clone()));
        }
        let lock = (self.monitor.position(output))
            .and_then(|i| self.monitor.list[i].lock_surface.as_ref());
        roots.extend(lock.map(|l| l.wl_surface().clone()));
        roots.extend(self.pointer_and_drag_icon());
        let mut released = Vec::new();
        for root in roots {
            with_surfaces_surface_tree(&root, |surface, states| {
                let mut cached = states.cached_state.get::<FifoBarrierCachedState>();
                if let Some(barrier) = cached.current().barrier.take() {
                    barrier.signal();
                    released.push(surface.clone());
                }
            });
        }
        self.take_held_back(released);
    }

    /// Every surface of programs that can hold pictures back.
    fn each_surface(&self, mut f: impl FnMut(&WlSurface, &SurfaceData)) {
        for toplevel in self.xdg_shell_state.toplevel_surfaces() {
            with_surfaces_surface_tree(toplevel.wl_surface(), &mut f);
        }
        // X11 windows, and popups.
        for window in self.space.elements() {
            window.with_surfaces(&mut f);
        }
        for output in self.monitor.outputs() {
            for layer in layer_map_for_output(output).layers() {
                layer.with_surfaces(&mut f);
            }
        }
        for lock in self
            .monitor
            .list
            .iter()
            .filter_map(|m| m.lock_surface.as_ref())
        {
            with_surfaces_surface_tree(lock.wl_surface(), &mut f);
        }
        for surface in self.pointer_and_drag_icon() {
            with_surfaces_surface_tree(&surface, &mut f);
        }
    }

    /// The pointer image a program drew, and the icon of a drag and drop.
    fn pointer_and_drag_icon(&self) -> Vec<WlSurface> {
        let mut surfaces = Vec::new();
        if let CursorImageStatus::Surface(surface) = &self.client_cursor {
            surfaces.push(surface.clone());
        }
        surfaces.extend(self.dnd_icon.as_ref().map(|(icon, _)| icon.clone()));
        surfaces
    }

    /// Pictures that were held back on `surfaces` are taken now.
    fn take_held_back(&mut self, surfaces: Vec<WlSurface>) {
        let mut clients: Vec<Client> = Vec::new();
        for client in surfaces.iter().filter_map(|s| s.client()) {
            if !clients.contains(&client) {
                clients.push(client);
            }
        }
        let dh = self.display_handle.clone();
        for client in &clients {
            self.client_compositor_state(client)
                .blocker_cleared(self, &dh);
        }
        if !clients.is_empty() {
            self.wake();
        }
    }
}

/// Out of sight: due again about once a second.
fn unseen_due(surface: &WlSurface, time: Duration) -> bool {
    with_states(surface, |states| {
        let last = states
            .data_map
            .get_or_insert(|| FifoReleased(Cell::new(None)));
        let due = (last.0.get()).is_none_or(|t| time.saturating_sub(t) >= UNSEEN_FRAMES);
        if due {
            last.0.set(Some(time));
        }
        due
    })
}
