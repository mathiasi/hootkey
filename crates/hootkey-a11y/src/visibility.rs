// SPDX-License-Identifier: GPL-3.0-or-later
//! Which top-level windows can be seen at all, judged from their rectangles
//! in z-order. Only those are walked (D-013).

use crate::geom::{ScreenRect, uncovered};

/// A visible piece narrower or lower than this doesn't count: a window
/// peeking out by a pixel or two has nothing to click there.
pub const MIN_VISIBLE_PX: i64 = 4;

pub fn counts_as_visible(piece: &ScreenRect) -> bool {
    piece.width() >= MIN_VISIBLE_PX && piece.height() >= MIN_VISIBLE_PX
}

/// Whether `on`, what the screen's edge leaves of `bounds`, is worth a click:
/// not a pixel or two of it, unless it is no larger itself.
pub fn enough_left(bounds: &ScreenRect, on: &ScreenRect) -> bool {
    on.width() >= bounds.width().min(MIN_VISIBLE_PX)
        && on.height() >= bounds.height().min(MIN_VISIBLE_PX)
}

/// The parts of `windows[index]` inside `area` that the windows above it
/// (lower indices) don't cover.
pub fn visible_pieces(windows: &[ScreenRect], index: usize, area: &ScreenRect) -> Vec<ScreenRect> {
    let Some(clipped) = windows.get(index).and_then(|w| w.intersect(area)) else {
        return Vec::new();
    };
    let mut pieces = uncovered(clipped, &windows[..index]);
    pieces.retain(counts_as_visible);
    pieces
}

/// For each window, topmost first: whether some part of it is on a
/// monitor and not covered by the windows above it. A window on a monitor
/// that has since been unplugged is outside every monitor, so it is not.
pub fn visible_windows(windows: &[ScreenRect], monitors: &[ScreenRect]) -> Vec<bool> {
    (0..windows.len())
        .map(|i| {
            monitors
                .iter()
                .any(|m| !visible_pieces(windows, i, m).is_empty())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: ScreenRect = ScreenRect::new(0, 0, 2560, 1600);
    const LEFT: ScreenRect = ScreenRect::new(-2560, 0, 0, 1440);

    fn r(l: i32, t: i32, rt: i32, b: i32) -> ScreenRect {
        ScreenRect::new(l, t, rt, b)
    }

    #[test]
    fn a_window_under_a_maximised_one_is_hidden() {
        let windows = [r(-8, -8, 2568, 1608), r(100, 100, 900, 700)];
        assert_eq!(visible_windows(&windows, &[PANEL]), vec![true, false]);
    }

    #[test]
    fn a_window_peeking_out_is_visible() {
        let windows = [r(0, 0, 1000, 1600), r(900, 100, 1500, 700)];
        assert_eq!(visible_windows(&windows, &[PANEL]), vec![true, true]);
    }

    #[test]
    fn a_two_pixel_sliver_is_not_visible() {
        let windows = [r(0, 0, 1000, 1600), r(500, 100, 1002, 700)];
        assert_eq!(visible_windows(&windows, &[PANEL]), vec![true, false]);
    }

    #[test]
    fn a_window_covered_by_two_others_together_is_hidden() {
        let windows = [
            r(0, 0, 1280, 1600),
            r(1280, 0, 2560, 1600),
            r(600, 300, 1800, 900),
        ];
        assert_eq!(visible_windows(&windows, &[PANEL]), vec![true, true, false]);
    }

    #[test]
    fn a_window_on_an_unplugged_monitor_is_hidden() {
        // It sat on the left monitor, which is gone.
        let windows = [r(-2000, 100, -1000, 800)];
        assert_eq!(visible_windows(&windows, &[PANEL]), vec![false]);
        assert_eq!(visible_windows(&windows, &[LEFT, PANEL]), vec![true]);
    }

    #[test]
    fn a_window_across_two_monitors_is_visible_on_either() {
        // Covered on the panel, uncovered on the left monitor.
        let windows = [r(0, 0, 2560, 1600), r(-500, 100, 500, 800)];
        assert_eq!(visible_windows(&windows, &[LEFT, PANEL]), vec![true, true]);
        let pieces = visible_pieces(&windows, 1, &PANEL);
        assert!(pieces.is_empty());
    }

    #[test]
    fn a_pixel_or_two_at_the_screens_edge_isnt_enough_unless_that_is_all() {
        let screen = ScreenRect::new(0, 0, 1920, 1080);
        let left = |l, t, r, b| {
            let bounds = ScreenRect::new(l, t, r, b);
            enough_left(&bounds, &bounds.intersect(&screen).unwrap())
        };
        assert!(!left(1917, 100, 2400, 130), "a row 3 px in");
        assert!(left(1916, 100, 2400, 130), "4 px in");
        assert!(!left(100, 1078, 200, 1100));
        // A splitter 2 px high that goes on to the next screen.
        assert!(left(1500, 100, 2400, 102));
        assert!(left(1917, 100, 1919, 130), "all of it");
    }
}
