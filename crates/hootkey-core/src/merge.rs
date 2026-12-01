// SPDX-License-Identifier: GPL-3.0-or-later
//! Which vision boxes may become hints next to accessibility's elements
//! (docs/PLAN.md, "Merge"). A box is dropped if
//! - its confidence is below the threshold for showing one,
//! - its click point is in no gap,
//! - its click point is on an area accessibility knows, or
//! - it overlaps one by an IoU of at least `max_known_iou`.
//!
//! The rest are kept most confident first, at most `max_per_monitor`.

use crate::{Point, Rect};

/// An area a click point can be in: a monitor's gaps, as rectangles, or as
/// a mask where that is cheaper to have.
pub trait Area {
    fn contains(&self, p: Point) -> bool;
}

impl Area for [Rect] {
    fn contains(&self, p: Point) -> bool {
        self.iter().any(|r| r.contains(p))
    }
}

impl Area for Vec<Rect> {
    fn contains(&self, p: Point) -> bool {
        Area::contains(self.as_slice(), p)
    }
}

/// A box from vision, in the monitor's physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisionBox {
    pub bounds: Rect,
    pub click_point: Point,
    pub confidence: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MergeRules {
    /// The least confidence a box needs to be shown.
    pub min_confidence: f32,
    /// A box this close to a known area is the same thing again.
    pub max_known_iou: f32,
    pub max_per_monitor: usize,
}

impl Default for MergeRules {
    /// The plan's starting values; the bench tunes them.
    fn default() -> Self {
        Self {
            min_confidence: 0.5,
            max_known_iou: 0.5,
            max_per_monitor: 200,
        }
    }
}

/// The indices of the boxes to show, most confident first (in input order
/// on a tie). `known` is what accessibility accounts for on this monitor,
/// with covered parts already cut away.
pub fn keep_vision<G: Area + ?Sized>(
    boxes: &[VisionBox],
    gaps: &G,
    known: &[Rect],
    rules: &MergeRules,
) -> Vec<usize> {
    let mut kept: Vec<usize> = boxes
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            b.confidence >= rules.min_confidence
                && gaps.contains(b.click_point)
                && !known
                    .iter()
                    .any(|k| k.contains(b.click_point) || k.iou(&b.bounds) >= rules.max_known_iou)
        })
        .map(|(i, _)| i)
        .collect();
    kept.sort_by(|&a, &b| boxes[b].confidence.total_cmp(&boxes[a].confidence));
    kept.truncate(rules.max_per_monitor);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vb(x: i32, y: i32, w: u32, h: u32, confidence: f32) -> VisionBox {
        let bounds = Rect::new(x, y, w, h);
        VisionBox {
            bounds,
            click_point: bounds.center(),
            confidence,
        }
    }

    const GAPS: [Rect; 1] = [Rect::new(0, 0, 500, 500)];

    #[test]
    fn a_box_in_a_gap_is_kept() {
        let got = keep_vision(
            &[vb(10, 10, 20, 20, 0.8)],
            &GAPS[..],
            &[],
            &MergeRules::default(),
        );
        assert_eq!(got, vec![0]);
    }

    #[test]
    fn a_box_outside_every_gap_is_dropped() {
        let got = keep_vision(
            &[vb(600, 10, 20, 20, 0.8)],
            &GAPS[..],
            &[],
            &MergeRules::default(),
        );
        assert!(got.is_empty());
    }

    #[test]
    fn a_box_on_something_known_is_dropped() {
        let known = [Rect::new(0, 0, 40, 40)];
        let got = keep_vision(
            &[vb(10, 10, 20, 20, 0.8)],
            &GAPS[..],
            &known,
            &MergeRules::default(),
        );
        assert!(got.is_empty());
    }

    #[test]
    fn a_box_mostly_over_something_known_is_dropped_even_if_its_middle_is_not() {
        // The known element is the box's left half, up to its middle.
        let known = [Rect::new(20, 10, 20, 20)];
        let b = vb(20, 10, 40, 20, 0.8);
        assert!(!known[0].contains(b.click_point));
        assert!(known[0].iou(&b.bounds) >= 0.5);
        assert!(keep_vision(&[b], &GAPS[..], &known, &MergeRules::default()).is_empty());
    }

    #[test]
    fn weak_boxes_are_dropped_and_the_rest_sorted_and_capped() {
        let boxes = [
            vb(0, 0, 10, 10, 0.6),
            vb(20, 0, 10, 10, 0.4),
            vb(40, 0, 10, 10, 0.9),
            vb(60, 0, 10, 10, 0.6),
        ];
        let rules = MergeRules {
            max_per_monitor: 2,
            ..MergeRules::default()
        };
        assert_eq!(keep_vision(&boxes, &GAPS[..], &[], &rules), vec![2, 0]);
    }
}
