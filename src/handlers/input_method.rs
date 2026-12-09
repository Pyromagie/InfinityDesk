//! Input methods (fcitx5, ibus; text-input and input-method): programs say where text is typed,
//! the input method turns keys into text (e.g. Japanese or Chinese) and shows its choices in a
//! popup at the text cursor.

use smithay::{
    desktop::{PopupKind, PopupManager, WindowSurfaceType, layer_map_for_output, utils},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        input_method::{InputMethodHandler, PopupSurface},
        text_input::TextInputActivation,
    },
};

use crate::{InfinityDesk, cluster::Rect, monitor::screen_size};

impl InputMethodHandler for InfinityDesk {
    fn new_popup(&mut self, surface: PopupSurface) {
        self.place_ime_popup(&surface);
        if let Err(err) = self.popups.track_popup(PopupKind::from(surface)) {
            tracing::warn!("Input method popup failed: {err}");
        }
    }

    fn popup_repositioned(&mut self, surface: PopupSurface) {
        self.place_ime_popup(&surface);
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
    }

    /// Popups are drawn relative to the window geometry (see `render.rs`), layer surfaces have none.
    fn parent_geometry(&self, parent: &WlSurface) -> Rect {
        (self.window_for_surface(parent))
            .map(|w| w.geometry())
            .unwrap_or_default()
    }
}

impl TextInputActivation for InfinityDesk {}

impl InfinityDesk {
    /// Puts the popup of the input method under the text cursor, inside what can be seen of the
    /// window or bar with the text. Also when the popup changes its size.
    pub fn place_ime_popup(&self, popup: &PopupSurface) {
        let Some(parent) = popup.get_parent() else {
            return;
        };
        let surface = &parent.surface;
        // Where the surface with the text is and what can be seen there, in the same units
        // (canvas pixels for windows, screen pixels for bars).
        let seen = if let Some(window) = self.window_for_surface(surface) {
            let loc = self.space.element_location(&window);
            let monitor = &self.monitor.list[self.monitor_of(&window)];
            let viewport = monitor.canvas.viewport().to_i32_round();
            loc.map(|loc| (loc - window.geometry().loc, viewport))
        } else {
            self.layer_output(surface).and_then(|output| {
                let map = layer_map_for_output(&output);
                let layer = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)?;
                let loc = map.layer_geometry(layer)?.loc;
                Some((loc, Rectangle::from_size(screen_size(&output))))
            })
        };
        let Some((origin, area)) = seen else {
            return;
        };
        let size = utils::bbox_from_surface_tree(popup.wl_surface(), (0, 0)).size;
        let cursor = popup.text_input_rectangle();
        popup.set_location(popup_location(cursor, size, origin, area));
    }
}

/// Where a popup of `size` goes relative to the surface at `origin`: under the text `cursor`
/// (relative to the surface), or above it if there is no room below but above; moved left if it
/// would stick out of `area` on the right.
fn popup_location(
    cursor: Rect,
    size: Size<i32, Logical>,
    origin: Point<i32, Logical>,
    area: Rect,
) -> Point<i32, Logical> {
    let right = area.loc.x + area.size.w - origin.x;
    let x = cursor.loc.x.min(right - size.w).max(area.loc.x - origin.x);
    let below = cursor.loc.y + cursor.size.h;
    let above = cursor.loc.y - size.h;
    let fits_below = origin.y + below + size.h <= area.loc.y + area.size.h;
    let fits_above = origin.y + above >= area.loc.y;
    let y = if !fits_below && fits_above {
        above
    } else {
        below
    };
    (x, y).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(cursor: (i32, i32), origin: (i32, i32)) -> (i32, i32) {
        let cursor = Rect::new(cursor.into(), (2, 20).into());
        let area = Rect::new((1000, 1000).into(), (1920, 1080).into());
        let p = popup_location(cursor, (300, 200).into(), origin.into(), area);
        (p.x, p.y)
    }

    #[test]
    fn popups_go_under_the_text_cursor() {
        assert_eq!(at((50, 100), (1200, 1100)), (50, 120));
    }

    #[test]
    fn popups_go_above_without_room_below() {
        // The surface ends at the bottom of the area: 1100 + 900 + 20 + 200 > 2080.
        assert_eq!(at((50, 900), (1200, 1100)), (50, 700));
        // Without room above either, under it after all.
        let cursor = Rect::new((50, 10).into(), (2, 1000).into());
        let area = Rect::from_size((1920, 1080).into());
        let p = popup_location(cursor, (300, 200).into(), (0, 0).into(), area);
        assert_eq!(p.y, 1010);
    }

    #[test]
    fn popups_stay_inside_on_the_left_and_right() {
        // Right edge of the area at 2920: the popup ends there.
        assert_eq!(at((1700, 100), (1000, 1100)), (1620, 120));
        // The surface starts left of the area: the popup starts at its left edge.
        assert_eq!(at((10, 100), (900, 1100)), (100, 120));
    }
}
