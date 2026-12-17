// SPDX-License-Identifier: GPL-3.0-or-later
//! Which window is on top where, on one monitor at one moment: enough to
//! tell whether what was seen at a point is of the window there now
//! (D-079). Numbers and frames only, never titles.

use crate::{Point, Rect};

/// A top-level window, by the system's number for it, and its frame in the
/// monitor's physical pixels, which may reach past the monitor's edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackedWindow {
    pub id: i64,
    pub frame: Rect,
}

/// The windows on one monitor at one moment, topmost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowStack(Vec<StackedWindow>);

impl WindowStack {
    /// `windows`, topmost first.
    pub fn new(windows: Vec<StackedWindow>) -> Self {
        Self(windows)
    }

    /// The topmost window whose frame has `p`, if any.
    pub fn top(&self, p: Point) -> Option<StackedWindow> {
        self.0.iter().find(|w| w.frame.contains(p)).copied()
    }

    /// Whether the same window is on top at `p` in both, with the same
    /// frame: one that moved or changed size shows something else there.
    pub fn same_at(&self, other: &Self, p: Point) -> bool {
        self.top(p) == other.top(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: StackedWindow = StackedWindow {
        id: 1,
        frame: Rect::new(0, 0, 1000, 800),
    };
    const MENU: StackedWindow = StackedWindow {
        id: 2,
        frame: Rect::new(100, 100, 200, 300),
    };

    fn stack(windows: &[StackedWindow]) -> WindowStack {
        WindowStack::new(windows.to_vec())
    }

    #[test]
    fn the_topmost_window_at_a_point_is_found() {
        let s = stack(&[MENU, APP]);
        assert_eq!(s.top(Point::new(150, 150)), Some(MENU));
        assert_eq!(s.top(Point::new(50, 50)), Some(APP));
        assert_eq!(s.top(Point::new(1000, 50)), None);
    }

    #[test]
    fn only_the_points_under_a_window_that_opened_differ() {
        let (before, after) = (stack(&[APP]), stack(&[MENU, APP]));
        assert!(!before.same_at(&after, Point::new(150, 150)));
        assert!(before.same_at(&after, Point::new(50, 50)));
        // Nothing there in either.
        assert!(before.same_at(&after, Point::new(2000, 50)));
    }

    #[test]
    fn a_window_that_moved_or_changed_size_is_not_the_same() {
        let moved = StackedWindow {
            frame: Rect::new(10, 0, 1000, 800),
            ..APP
        };
        let wider = StackedWindow {
            frame: Rect::new(0, 0, 1200, 800),
            ..APP
        };
        for other in [moved, wider] {
            assert!(!stack(&[APP]).same_at(&stack(&[other]), Point::new(500, 500)));
        }
        // What is behind it doesn't matter.
        assert!(stack(&[APP]).same_at(&stack(&[APP, MENU]), Point::new(150, 150)));
    }
}
