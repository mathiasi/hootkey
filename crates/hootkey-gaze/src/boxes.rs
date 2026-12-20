// SPDX-License-Identifier: GPL-3.0-or-later
//! How a face's box follows its points between two searches, on both
//! systems: it keeps the relation to the points' centre and spread that it
//! had on the last frame that was searched (D-066, Spike N's `pair-track`).

#![forbid(unsafe_code)]

use crate::face::FaceBox;

/// The box as the points' centre and spread give it: the centre's offset
/// and the box's size, in units of the spread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relation {
    offset: [f32; 2],
    size: [f32; 2],
}

/// The points' centre, and their root-mean-square distance from it, at
/// least 1.
fn spread(points: &[[f32; 2]]) -> ([f32; 2], f32) {
    let n = points.len() as f32;
    let (sx, sy) = points
        .iter()
        .fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
    let c = [sx / n, sy / n];
    let ss: f32 = points
        .iter()
        .map(|p| (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2))
        .sum();
    (c, (ss / n).sqrt().max(1.0))
}

impl Relation {
    /// Of a box that a search gave to the points found in it.
    pub fn of(b: FaceBox, points: &[[f32; 2]]) -> Self {
        let (c, s) = spread(points);
        Self {
            offset: [
                (b.x + b.width / 2.0 - c[0]) / s,
                (b.y + b.height / 2.0 - c[1]) / s,
            ],
            size: [b.width / s, b.height / s],
        }
    }

    /// The box round these points.
    pub fn boxed(self, points: &[[f32; 2]]) -> FaceBox {
        let (c, s) = spread(points);
        let (w, h) = (self.size[0] * s, self.size[1] * s);
        FaceBox {
            x: c[0] + self.offset[0] * s - w / 2.0,
            y: c[1] + self.offset[1] * s - h / 2.0,
            width: w,
            height: h,
        }
    }
}

/// Whether a box is still enough in a frame of this size to be followed.
pub fn mostly_inside(b: &FaceBox, (w, h): (usize, usize)) -> bool {
    b.width > 16.0
        && b.x > -0.25 * b.width
        && b.y > -0.25 * b.height
        && b.x + 0.75 * b.width < w as f32
        && b.y + 0.75 * b.height < h as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: FaceBox = FaceBox {
        x: 90.0,
        y: 80.0,
        width: 100.0,
        height: 100.0,
    };

    fn near(a: FaceBox, b: FaceBox) -> bool {
        [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height]
            .iter()
            .all(|d| d.abs() < 1e-3)
    }

    #[test]
    fn a_box_follows_its_points() {
        let points = [[100.0, 100.0], [160.0, 110.0], [130.0, 170.0]];
        let r = Relation::of(AT, &points);
        assert!(near(r.boxed(&points), AT));
        // Moved by (20, -10), and then twice as large about the origin.
        let moved = points.map(|p| [p[0] + 20.0, p[1] - 10.0]);
        let there = FaceBox {
            x: 110.0,
            y: 70.0,
            ..AT
        };
        assert!(near(r.boxed(&moved), there));
        let larger = FaceBox {
            x: 180.0,
            y: 160.0,
            width: 200.0,
            height: 200.0,
        };
        assert!(near(r.boxed(&points.map(|p| p.map(|v| 2.0 * v))), larger));
    }

    #[test]
    fn a_box_a_quarter_out_of_the_frame_isnt_followed() {
        let at = |x: f32, y: f32| mostly_inside(&FaceBox { x, y, ..AT }, (640, 480));
        assert!(at(0.0, 0.0) && at(-24.0, -24.0) && at(564.0, 404.0));
        assert!(!at(-25.0, 0.0) && !at(0.0, -25.0));
        assert!(!at(565.0, 0.0) && !at(0.0, 405.0));
        let small = FaceBox { width: 16.0, ..AT };
        assert!(!mostly_inside(&small, (640, 480)));
    }
}
