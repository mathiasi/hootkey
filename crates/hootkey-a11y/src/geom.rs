// SPDX-License-Identifier: GPL-3.0-or-later
//! Rectangles in global screen units, as window and accessibility APIs
//! report them, and cutting them up to find what is still visible.

use hootkey_core::{Point, Rect};

/// A rectangle in the OS's global desktop space: physical pixels on Windows,
/// points on the Mac.
/// `right` and `bottom` are exclusive. An empty one has `right <= left` or
/// `bottom <= top`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub fn width(&self) -> i64 {
        (i64::from(self.right) - i64::from(self.left)).max(0)
    }

    pub fn height(&self) -> i64 {
        (i64::from(self.bottom) - i64::from(self.top)).max(0)
    }

    pub fn area(&self) -> i64 {
        self.width() * self.height()
    }

    pub fn same_size(&self, other: &ScreenRect) -> bool {
        self.width() == other.width() && self.height() == other.height()
    }

    /// `now` has the same size somewhere else.
    pub fn moved_to(&self, now: &ScreenRect) -> bool {
        self.same_size(now) && self != now
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// The pixel at the centre, rounded towards the top-left, also left of or
    /// above the primary monitor: so it is inside, however thin this is.
    pub fn center(&self) -> (i32, i32) {
        let mid = |a: i32, b: i32| (i64::from(a) + i64::from(b)).div_euclid(2) as i32;
        (mid(self.left, self.right), mid(self.top, self.bottom))
    }

    pub fn intersect(&self, other: &ScreenRect) -> Option<ScreenRect> {
        let r = ScreenRect::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        (!r.is_empty()).then_some(r)
    }

    pub fn overlaps(&self, other: &ScreenRect) -> bool {
        self.intersect(other).is_some()
    }

    pub fn offset(&self, dx: i32, dy: i32) -> ScreenRect {
        ScreenRect::new(
            self.left.saturating_add(dx),
            self.top.saturating_add(dy),
            self.right.saturating_add(dx),
            self.bottom.saturating_add(dy),
        )
    }

    /// Pushes the parts of `self` that `cut` doesn't cover onto `out`: up to
    /// four rectangles (a band above, one below, and the two sides between).
    pub fn subtract_into(&self, cut: &ScreenRect, out: &mut Vec<ScreenRect>) {
        let Some(c) = self.intersect(cut) else {
            if !self.is_empty() {
                out.push(*self);
            }
            return;
        };
        let parts = [
            ScreenRect::new(self.left, self.top, self.right, c.top),
            ScreenRect::new(self.left, c.bottom, self.right, self.bottom),
            ScreenRect::new(self.left, c.top, c.left, c.bottom),
            ScreenRect::new(c.right, c.top, self.right, c.bottom),
        ];
        out.extend(parts.into_iter().filter(|p| !p.is_empty()));
    }

    /// This rectangle relative to `origin`, as a monitor-local [`Rect`].
    pub fn to_local(&self, origin: (i32, i32)) -> Rect {
        let x = i64::from(self.left) - i64::from(origin.0);
        let y = i64::from(self.top) - i64::from(origin.1);
        Rect::new(
            clamp_i32(x),
            clamp_i32(y),
            u32::try_from(self.width()).unwrap_or(u32::MAX),
            u32::try_from(self.height()).unwrap_or(u32::MAX),
        )
    }
}

/// A global point relative to `origin`, as a monitor-local [`Point`].
pub fn to_local_point(x: i32, y: i32, origin: (i32, i32)) -> Point {
    Point::new(
        clamp_i32(i64::from(x) - i64::from(origin.0)),
        clamp_i32(i64::from(y) - i64::from(origin.1)),
    )
}

fn clamp_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// Splitting stops once there are this many pieces: only the largest are
/// kept, so a window behind a pile of others costs a bounded amount of work.
pub const MAX_PIECES: usize = 64;

/// What is left of `area` after cutting away every rectangle in `covers`.
/// Past [`MAX_PIECES`] pieces, the smallest are dropped.
pub fn uncovered<'a>(
    area: ScreenRect,
    covers: impl IntoIterator<Item = &'a ScreenRect>,
) -> Vec<ScreenRect> {
    let mut pieces = if area.is_empty() {
        Vec::new()
    } else {
        vec![area]
    };
    let mut next = Vec::new();
    for cut in covers {
        if pieces.is_empty() {
            break;
        }
        if !pieces.iter().any(|p| p.overlaps(cut)) {
            continue;
        }
        next.clear();
        for p in &pieces {
            p.subtract_into(cut, &mut next);
        }
        if next.len() > MAX_PIECES {
            next.sort_unstable_by_key(|p| std::cmp::Reverse(p.area()));
            next.truncate(MAX_PIECES);
        }
        std::mem::swap(&mut pieces, &mut next);
    }
    pieces
}

/// The largest of `pieces`, the first one on a tie.
pub fn largest(pieces: &[ScreenRect]) -> Option<ScreenRect> {
    pieces
        .iter()
        .copied()
        .reduce(|best, p| if p.area() > best.area() { p } else { best })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rt: i32, b: i32) -> ScreenRect {
        ScreenRect::new(l, t, rt, b)
    }

    fn total(pieces: &[ScreenRect]) -> i64 {
        pieces.iter().map(ScreenRect::area).sum()
    }

    #[test]
    fn intersect_of_touching_rects_is_none() {
        assert_eq!(r(0, 0, 10, 10).intersect(&r(10, 0, 20, 10)), None);
    }

    #[test]
    fn subtracting_a_hole_leaves_four_pieces_around_it() {
        let mut out = Vec::new();
        r(0, 0, 10, 10).subtract_into(&r(3, 3, 6, 6), &mut out);
        assert_eq!(out.len(), 4);
        assert_eq!(total(&out), 100 - 9);
        // The pieces don't overlap each other.
        for (i, a) in out.iter().enumerate() {
            for b in &out[i + 1..] {
                assert!(!a.overlaps(b));
            }
        }
    }

    #[test]
    fn subtracting_a_cover_leaves_nothing() {
        let mut out = Vec::new();
        r(2, 2, 8, 8).subtract_into(&r(0, 0, 10, 10), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn subtracting_a_disjoint_rect_keeps_the_rect() {
        let mut out = Vec::new();
        r(0, 0, 5, 5).subtract_into(&r(5, 5, 9, 9), &mut out);
        assert_eq!(out, vec![r(0, 0, 5, 5)]);
    }

    #[test]
    fn uncovered_by_two_halves_is_empty() {
        let covers = [r(0, 0, 5, 10), r(5, 0, 10, 10)];
        assert!(uncovered(r(0, 0, 10, 10), &covers).is_empty());
    }

    #[test]
    fn uncovered_strip_is_what_the_covers_leave() {
        let covers = [r(0, 0, 10, 4), r(0, 6, 10, 10)];
        assert_eq!(uncovered(r(0, 0, 10, 10), &covers), vec![r(0, 4, 10, 6)]);
    }

    #[test]
    fn uncovered_keeps_at_most_max_pieces() {
        // A grid of 1-px holes splits the area into many pieces.
        let holes: Vec<ScreenRect> = (0..20)
            .flat_map(|i| (0..20).map(move |j| r(i * 5, j * 5, i * 5 + 1, j * 5 + 1)))
            .collect();
        let pieces = uncovered(r(0, 0, 100, 100), &holes);
        assert!(pieces.len() <= MAX_PIECES);
        assert!(!pieces.is_empty());
    }

    #[test]
    fn largest_picks_the_biggest_piece() {
        let pieces = [r(0, 0, 2, 2), r(0, 0, 5, 5), r(0, 0, 3, 3)];
        assert_eq!(largest(&pieces), Some(r(0, 0, 5, 5)));
        assert_eq!(largest(&[]), None);
    }

    #[test]
    fn center_and_local_coordinates() {
        let rect = r(-2560, 100, -2460, 140);
        assert_eq!(rect.center(), (-2510, 120));
        for thin in [r(-1, -1, 0, 0), r(-3, -4, 0, -1), r(0, 0, 1, 1)] {
            let (x, y) = thin.center();
            assert!(thin.contains(x, y), "{thin:?}");
        }
        assert_eq!(rect.to_local((-2560, 0)), Rect::new(0, 100, 100, 40));
        assert_eq!(to_local_point(-2510, 120, (-2560, 0)), Point::new(50, 120));
    }

    #[test]
    fn offset_saturates() {
        let rect = r(i32::MAX - 1, 0, i32::MAX, 1).offset(10, 0);
        assert_eq!(rect.right, i32::MAX);
    }
}
