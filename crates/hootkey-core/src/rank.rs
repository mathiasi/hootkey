// SPDX-License-Identifier: GPL-3.0-or-later
//! Which elements get the shortest labels.
//!
//! The brief: the shortest labels go to elements on the gazed monitor and
//! near the cursor. Until gaze arrives (M4), the target monitor is the one
//! with the cursor. Other monitors still get labels, just longer ones: a
//! wrong guess costs a keystroke, never a missing hint.

use crate::element::{Element, Source};
use crate::geometry::{GlobalPoint, Monitor, MonitorId};

/// Indices into `elements`, best first.
///
/// - Elements on `target` come first, then elements on other known monitors,
///   then elements whose monitor isn't in `monitors`.
/// - Within each group, the nearest to `cursor` (global coordinates) comes
///   first. Without a cursor, reading order: top to bottom, then left to right.
/// - At the same place, accessibility's elements come before vision's
///   (docs/PLAN.md, "Merge").
/// - Ties keep their input order.
pub fn rank(
    elements: &[Element],
    monitors: &[Monitor],
    target: MonitorId,
    cursor: Option<GlobalPoint>,
) -> Vec<usize> {
    let keys: Vec<(u8, f64, f64, u8)> = elements
        .iter()
        .map(|e| {
            let vision = u8::from(e.source == Source::Vision);
            let Some(m) = monitors.iter().find(|m| m.id == e.monitor) else {
                return (2, 0.0, 0.0, vision);
            };
            let group = u8::from(e.monitor != target);
            let at = m.to_global(e.click_point);
            match cursor {
                Some(c) => {
                    let (dx, dy) = (at.x - c.x, at.y - c.y);
                    (group, dx * dx + dy * dy, 0.0, vision)
                }
                None => (group, at.y, at.x, vision),
            }
        })
        .collect();
    let mut order: Vec<usize> = (0..elements.len()).collect();
    // A stable sort, so ties keep their input order.
    order.sort_by(|&a, &b| {
        let (ka, kb) = (keys[a], keys[b]);
        ka.0.cmp(&kb.0)
            .then_with(|| ka.1.total_cmp(&kb.1))
            .then_with(|| ka.2.total_cmp(&kb.2))
            .then_with(|| ka.3.cmp(&kb.3))
    });
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{Role, Source};
    use crate::geometry::{Point, Rect};

    const LEFT: MonitorId = MonitorId(6);
    const PRIMARY: MonitorId = MonitorId(5);
    const UNKNOWN: MonitorId = MonitorId(9);

    fn monitors() -> Vec<Monitor> {
        let m = |id, x, primary| Monitor {
            id,
            name: format!("DISPLAY{}", id.0),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary,
        };
        vec![m(LEFT, -2560.0, false), m(PRIMARY, 0.0, true)]
    }

    fn at(monitor: MonitorId, x: i32, y: i32) -> Element {
        Element {
            monitor,
            bounds: Rect::new(x - 5, y - 5, 10, 10),
            click_point: Point::new(x, y),
            source: Source::Accessibility,
            confidence: 1.0,
            role: Role::Button,
        }
    }

    #[test]
    fn the_target_monitor_comes_first_then_nearest_to_the_cursor() {
        let elements = [
            at(LEFT, 2550, 100),    // 0: right edge of LEFT, very near the cursor
            at(PRIMARY, 2000, 100), // 1: far on PRIMARY
            at(PRIMARY, 50, 100),   // 2: near on PRIMARY
        ];
        let cursor = Some(GlobalPoint::new(10.0, 100.0));
        assert_eq!(rank(&elements, &monitors(), PRIMARY, cursor), vec![2, 1, 0]);
    }

    #[test]
    fn other_monitors_are_ranked_by_global_distance_to_the_cursor() {
        let elements = [at(LEFT, 100, 100), at(LEFT, 2400, 100)];
        let cursor = Some(GlobalPoint::new(10.0, 100.0)); // on PRIMARY
        assert_eq!(rank(&elements, &monitors(), PRIMARY, cursor), vec![1, 0]);
    }

    #[test]
    fn without_a_cursor_it_is_reading_order() {
        let elements = [
            at(PRIMARY, 500, 300),
            at(PRIMARY, 900, 100),
            at(PRIMARY, 100, 100),
        ];
        assert_eq!(rank(&elements, &monitors(), PRIMARY, None), vec![2, 1, 0]);
    }

    #[test]
    fn unknown_monitors_go_last_and_ties_keep_input_order() {
        let elements = [at(UNKNOWN, 0, 0), at(PRIMARY, 10, 10), at(PRIMARY, 10, 10)];
        let cursor = Some(GlobalPoint::new(0.0, 0.0));
        assert_eq!(rank(&elements, &monitors(), PRIMARY, cursor), vec![1, 2, 0]);
    }

    #[test]
    fn at_the_same_distance_accessibility_comes_before_vision() {
        let seen = Element {
            source: Source::Vision,
            confidence: 0.7,
            ..at(PRIMARY, 100, 100)
        };
        let elements = [seen, at(PRIMARY, 100, 100), at(PRIMARY, 300, 100)];
        let cursor = Some(GlobalPoint::new(100.0, 100.0));
        assert_eq!(rank(&elements, &monitors(), PRIMARY, cursor), vec![1, 0, 2]);
        // Nearer still wins.
        let near = Element {
            click_point: Point::new(101, 100),
            ..seen
        };
        let elements = [at(PRIMARY, 110, 100), near];
        assert_eq!(rank(&elements, &monitors(), PRIMARY, cursor), vec![1, 0]);
    }

    #[test]
    fn no_elements_rank_to_nothing() {
        assert!(rank(&[], &monitors(), PRIMARY, None).is_empty());
    }
}
