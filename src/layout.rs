//! Layout templates (Mod+R): a cluster is arranged so that it fills exactly one screen, e.g.
//! half | half, or a half and two quarters.
//!
//! This module is pure logic without Wayland: the templates, where their slots lie, which window
//! goes into which slot, and where the menu shows them.

use smithay::utils::{Logical, Point, Size};

use crate::cluster::Rect;

/// A slot of a template in twelfths of the screen: `[left, top, right, bottom]`.
type Slot = [i32; 4];

/// The templates in menu order (keys 1–5), all in the 2×2 grid of window sizes. Slots are in
/// reading order; free slots are filled by new windows in this order.
pub const TEMPLATES: &[&[Slot]] = &[
    &[[0, 0, 12, 12]],                                             // whole screen
    &[[0, 0, 6, 12], [6, 0, 12, 12]],                              // half | half
    &[[0, 0, 6, 12], [6, 0, 12, 6], [6, 6, 12, 12]],               // half | two quarters
    &[[0, 0, 6, 6], [6, 0, 12, 12], [0, 6, 6, 12]],                // two quarters | half
    &[[0, 0, 6, 6], [6, 0, 12, 6], [0, 6, 6, 12], [6, 6, 12, 12]], // four quarters
];

/// The slots of `template` within `area`, `gap` apart from each other and from the area's edges.
pub fn slots(template: usize, area: Rect, gap: i32) -> Vec<Rect> {
    let x = |t: i32| area.loc.x + t * (area.size.w - gap) / 12;
    let y = |t: i32| area.loc.y + t * (area.size.h - gap) / 12;
    (TEMPLATES[template].iter())
        .map(|&[l, t, r, b]| {
            let (left, top) = (x(l) + gap, y(t) + gap);
            Rect::new((left, top).into(), (x(r) - left, y(b) - top).into())
        })
        .collect()
}

/// How far each of the `clusters` (bounding boxes) moves to make room for `area`: a cluster in
/// the way moves right or down, whichever is shorter, until its windows lie `gap` beyond the edge
/// (like the windows in `area`). A moved cluster pushes the clusters in its way along.
pub fn push_aside(area: Rect, clusters: &[Rect], gap: i32) -> Vec<Point<i32, Logical>> {
    let mut shift = vec![Point::default(); clusters.len()];
    let at = |shift: &[Point<i32, Logical>], j: usize| {
        Rect::new(clusters[j].loc + shift[j], clusters[j].size)
    };
    // Each round, a cluster can push the next one in a chain.
    for _ in 0..=clusters.len() {
        let mut changed = false;
        for i in 0..clusters.len() {
            let r = at(&shift, i);
            let moved = (0..clusters.len()).filter(|&j| j != i && shift[j] != Point::default());
            let mut blockers = std::iter::once(area).chain(moved.map(|j| at(&shift, j)));
            let in_way = |b: &Rect| {
                let grown = Rect::new(
                    b.loc - Point::from((gap, gap)),
                    b.size + Size::from((2 * gap, 2 * gap)),
                );
                grown.overlaps(r)
            };
            if let Some(b) = blockers.find(in_way) {
                let right = b.loc.x + b.size.w + gap - r.loc.x;
                let down = b.loc.y + b.size.h + gap - r.loc.y;
                shift[i] += Point::from(if right <= down { (right, 0) } else { (0, down) });
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    shift
}

/// Which slot each window goes into: `active` into `active_slot` (if given), every other window
/// into the free slot closest to where it lies within the cluster now. Needs at least as many
/// slots as windows.
pub fn assign(
    windows: &[Rect],
    active: usize,
    active_slot: Option<usize>,
    slots: &[Rect],
) -> Vec<usize> {
    // Compare positions relative to the cluster and to the template (0..1 on both axes).
    let center = |r: &Rect, area: Rect| {
        let x = (r.loc.x - area.loc.x) as f64 + r.size.w as f64 / 2.0;
        let y = (r.loc.y - area.loc.y) as f64 + r.size.h as f64 / 2.0;
        (x / area.size.w.max(1) as f64, y / area.size.h.max(1) as f64)
    };
    let bbox = |rects: &[Rect]| rects.iter().copied().reduce(|a, b| a.merge(b));
    let (Some(cluster), Some(template)) = (bbox(windows), bbox(slots)) else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    for (w, wr) in windows.iter().enumerate() {
        for (s, sr) in slots.iter().enumerate() {
            let (a, b) = (center(wr, cluster), center(sr, template));
            pairs.push(((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2), w, s));
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut slot_of = vec![usize::MAX; windows.len()];
    let mut taken = vec![false; slots.len()];
    if let Some(s) = active_slot {
        slot_of[active] = s;
        taken[s] = true;
    }
    for (_, w, s) in pairs {
        if slot_of[w] == usize::MAX && !taken[s] {
            slot_of[w] = s;
            taken[s] = true;
        }
    }
    slot_of
}

/// Width of a template picture in the menu (its height follows the screen's shape).
const THUMB_WIDTH: i32 = 240;
/// Space between the pictures and around them.
const MENU_GAP: i32 = 24;
const MENU_COLUMNS: i32 = 5;
/// Gap between the slots within a picture.
const SLOT_GAP: i32 = 4;

/// The size of a template picture: narrower on a narrow screen, so the menu fits.
fn thumb_size(screen: Size<i32, Logical>) -> (i32, i32) {
    let fitting = (screen.w - (MENU_COLUMNS + 1) * MENU_GAP) / MENU_COLUMNS;
    let w = THUMB_WIDTH.min(fitting).max(1);
    (w, w * screen.h / screen.w.max(1))
}

/// The menu panel on the screen, centered.
pub fn menu_panel(screen: Size<i32, Logical>) -> Rect {
    let (thumb_w, thumb_h) = thumb_size(screen);
    let rows = (TEMPLATES.len() as i32 + MENU_COLUMNS - 1) / MENU_COLUMNS;
    let w = MENU_COLUMNS * (thumb_w + MENU_GAP) + MENU_GAP;
    let h = rows * (thumb_h + MENU_GAP) + MENU_GAP;
    Rect::new(
        ((screen.w - w) / 2, (screen.h - h) / 2).into(),
        (w, h).into(),
    )
}

/// Where each slot of each template is drawn in the menu (screen coordinates).
pub fn menu_slots(screen: Size<i32, Logical>) -> Vec<Vec<Rect>> {
    let panel = menu_panel(screen);
    let (thumb_w, thumb_h) = thumb_size(screen);
    (0..TEMPLATES.len())
        .map(|i| {
            let (col, row) = (i as i32 % MENU_COLUMNS, i as i32 / MENU_COLUMNS);
            let thumb = Rect::new(
                (
                    panel.loc.x + MENU_GAP + col * (thumb_w + MENU_GAP),
                    panel.loc.y + MENU_GAP + row * (thumb_h + MENU_GAP),
                )
                    .into(),
                (thumb_w, thumb_h).into(),
            );
            slots(i, thumb, SLOT_GAP)
        })
        .collect()
}

/// The template and slot under a screen point in the menu.
pub fn menu_hit(screen: Size<i32, Logical>, pos: Point<f64, Logical>) -> Option<(usize, usize)> {
    let menu = menu_slots(screen);
    menu.iter().enumerate().find_map(|(t, slots)| {
        let s = slots.iter().position(|r| r.to_f64().contains(pos))?;
        Some((t, s))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn slots_tile_the_area_without_gaps() {
        let area = rect(100, 50, 3440, 1440);
        for t in 0..TEMPLATES.len() {
            let s = slots(t, area, 0);
            let total: i32 = s.iter().map(|r| r.size.w * r.size.h).sum();
            assert_eq!(total, 3440 * 1440, "template {t}");
            for (i, a) in s.iter().enumerate() {
                assert!(area.contains_rect(*a));
                assert!(s[i + 1..].iter().all(|b| !a.overlaps(*b)), "template {t}");
            }
        }
        // Halves of an odd width still meet exactly.
        let s = slots(1, rect(0, 0, 1001, 600), 0);
        assert_eq!(s[0], rect(0, 0, 500, 600));
        assert_eq!(s[1], rect(500, 0, 501, 600));
    }

    #[test]
    fn slots_keep_the_gap() {
        // Half | two quarters on 3440×1440 with 16 px gaps: 16 px around and between the slots.
        let s = slots(2, rect(0, 0, 3440, 1440), 16);
        assert_eq!(s[0], rect(16, 16, 1696, 1408));
        assert_eq!(s[1], rect(1728, 16, 1696, 696));
        assert_eq!(s[2], rect(1728, 728, 1696, 696));
    }

    #[test]
    fn clusters_in_the_way_move_aside() {
        let area = rect(0, 0, 1000, 600);
        let clusters = [
            rect(900, 100, 400, 300), // A: into the area from the right, right is shorter
            rect(1300, 100, 300, 300), // B: in the way of A once A moved
            rect(100, 500, 300, 400), // C: into the area from below, down is shorter
            rect(3000, 3000, 100, 100), // D: far away
        ];
        let shift = push_aside(area, &clusters, 16);
        assert_eq!(shift[0], (116, 0).into()); // A at 1016: 16 px beyond the area
        assert_eq!(shift[1], (132, 0).into()); // B at 1432: 16 px beyond A
        assert_eq!(shift[2], (0, 116).into());
        assert_eq!(shift[3], (0, 0).into());
    }

    #[test]
    fn windows_go_to_the_closest_slot() {
        // Half | two quarters, cluster: left window, right top, right bottom (shuffled order).
        let s = slots(2, rect(0, 0, 1200, 600), 0);
        let windows = [
            rect(500, 300, 500, 300),
            rect(0, 0, 500, 600),
            rect(500, 0, 500, 300),
        ];
        assert_eq!(assign(&windows, 1, None, &s), vec![2, 0, 1]);
    }

    #[test]
    fn the_active_window_goes_where_it_was_clicked() {
        let s = slots(1, rect(0, 0, 1200, 600), 0);
        // Left window active, but put into the right half: the other one takes the left half.
        let windows = [rect(0, 0, 500, 600), rect(500, 0, 500, 600)];
        assert_eq!(assign(&windows, 0, Some(1), &s), vec![1, 0]);
        // A single window in a template with more slots: the rest stays free.
        assert_eq!(
            assign(
                &windows[..1],
                0,
                Some(2),
                &slots(2, rect(0, 0, 1200, 600), 0)
            ),
            vec![2]
        );
    }

    #[test]
    fn the_menu_fits_on_narrow_screens() {
        assert_eq!(menu_panel((3440, 1440).into()).size.w, 1344);
        for (w, h) in [(1280, 800), (960, 540)] {
            let screen = Rect::from_size((w, h).into());
            let menu = menu_slots(screen.size).concat();
            assert!(menu.iter().all(|s| screen.contains_rect(*s)), "{w}x{h}");
        }
    }

    #[test]
    fn menu_hit_finds_template_and_slot() {
        let screen = (3440, 1440).into();
        let menu = menu_slots(screen);
        assert_eq!(menu.len(), TEMPLATES.len());
        assert!(
            menu.iter()
                .flatten()
                .all(|r| menu_panel(screen).contains_rect(*r))
        );
        // The middle of the second slot of the fourth template.
        let r = menu[3][1];
        let pos = (r.loc.x as f64 + r.size.w as f64 / 2.0, r.loc.y as f64 + 5.0).into();
        assert_eq!(menu_hit(screen, pos), Some((3, 1)));
        // The gap between two slots and the panel corner hit nothing.
        let gap = (r.loc.x as f64 - 2.0, r.loc.y as f64 + 5.0).into();
        assert_eq!(menu_hit(screen, gap), None);
        assert_eq!(menu_hit(screen, menu_panel(screen).loc.to_f64()), None);
    }
}
