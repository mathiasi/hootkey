// SPDX-License-Identifier: GPL-3.0-or-later
//! What a frame changed, and what a read should copy. Platform-free, so the
//! backends' rules are tested here.

#![forbid(unsafe_code)]

use hootkey_core::space::{Image, Space};
use hootkey_core::{Point, Rect};

/// Pixels a frame moved from `from` to `to`, as Desktop Duplication reports
/// them (for example a scroll or a dragged window).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move<S: Space = Image> {
    pub from: Point<S>,
    pub to: Rect<S>,
}

/// `area` inside a `size` image, or `None` if none of it is.
pub fn clip<S: Space>(area: &Rect<S>, size: (u32, u32)) -> Option<Rect<S>> {
    area.intersection(&Rect::at(0, 0, size.0, size.1))
}

/// What a frame changed, into `out`: each move at both ends, then the dirty
/// rects, clipped to the screen. Move rects count as dirty so the tile cache
/// can't keep a stale tile (PLAN.md, Capture; this replaces D-007).
pub fn changed<S: Space>(
    moves: &[Move<S>],
    dirty: &[Rect<S>],
    size: (u32, u32),
    out: &mut Vec<Rect<S>>,
) {
    out.clear();
    for m in moves {
        let from = Rect::at(m.from.x, m.from.y, m.to.w, m.to.h);
        out.extend(clip(&m.to, size));
        out.extend(clip(&from, size));
    }
    out.extend(dirty.iter().filter_map(|r| clip(r, size)));
}

/// The share of the screen above which a read copies the whole image and
/// cuts the areas out on the CPU. A copy's cost follows its size (Spike G:
/// about 1 ms, plus about 1.5 ms per million pixels on NVIDIA), and tiles
/// overlap, so all 84 tiles of a 2560×1440 monitor copy half again as many
/// pixels as the whole image, and took longer. Spike G measured 1, 4 and 16
/// tiles, all of them and the whole image, not where the two cross. Three
/// quarters is 43 of a 2560×1440 monitor's 84 tiles and 21 of the laptop
/// panel's 40: "most tiles" (D-034), short of where the copies cost the same.
pub const WHOLE_IMAGE_SHARE: f64 = 0.75;

/// Whether reading `areas` of a `size` image should copy the whole image.
pub fn whole_image_pays(areas: &[Rect<Image>], size: (u32, u32)) -> bool {
    let screen = u64::from(size.0) * u64::from(size.1);
    let wanted: u64 = areas.iter().map(Rect::area).sum();
    screen > 0 && wanted as f64 >= screen as f64 * WHOLE_IMAGE_SHARE
}

/// A dirty rect the system gave in fractions of a pixel, as the whole pixels
/// it touches and `by` more on each side, clipped to the image. At points,
/// macOS's dirty rects miss a pixel at their edges, where the window
/// server's scaling spreads a change into the next point (D-050).
pub fn grown((x, y, w, h): (f64, f64, f64, f64), by: u32, size: (u32, u32)) -> Option<Rect<Image>> {
    // Also false for a NaN, which has no pixels.
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let by = f64::from(by);
    // `as` saturates, so a rect far outside clips like any other.
    let (left, top) = ((x.floor() - by) as i32, (y.floor() - by) as i32);
    let (right, bottom) = (((x + w).ceil() + by) as i32, ((y + h).ceil() + by) as i32);
    let all = Rect::at(left, top, right.abs_diff(left), bottom.abs_diff(top));
    clip(&all, size)
}

/// The box around `areas`, or `None` if there are none.
pub fn around(areas: &[Rect<Image>]) -> Option<Rect<Image>> {
    let mut areas = areas.iter().filter(|a| a.w > 0 && a.h > 0);
    let first = areas.next()?;
    let edges = |r: &Rect<Image>| {
        (
            r.x,
            r.y,
            r.x.saturating_add_unsigned(r.w),
            r.y.saturating_add_unsigned(r.h),
        )
    };
    let (left, top, right, bottom) = areas.fold(edges(first), |a, r| {
        let b = edges(r);
        (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
    });
    Some(Rect::at(
        left,
        top,
        right.abs_diff(left),
        bottom.abs_diff(top),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (u32, u32) = (2560, 1440);

    #[test]
    fn a_move_is_dirty_at_both_ends() {
        let m = Move::<Image> {
            from: Point::at(100, 200),
            to: Rect::at(100, 150, 400, 300),
        };
        let mut out = Vec::new();
        changed(&[m], &[Rect::at(0, 0, 10, 10)], SCREEN, &mut out);
        assert_eq!(
            out,
            vec![
                Rect::at(100, 150, 400, 300),
                Rect::at(100, 200, 400, 300),
                Rect::at(0, 0, 10, 10),
            ]
        );
    }

    #[test]
    fn rects_are_clipped_to_the_screen_and_empty_ones_dropped() {
        let mut out: Vec<Rect<Image>> = vec![Rect::at(1, 1, 1, 1)];
        let dirty = [
            Rect::at(-10, -10, 20, 20),
            Rect::at(2550, 1430, 50, 50),
            Rect::at(3000, 0, 10, 10),
            Rect::at(5, 5, 0, 10),
        ];
        changed(&[], &dirty, SCREEN, &mut out);
        assert_eq!(
            out,
            vec![Rect::at(0, 0, 10, 10), Rect::at(2550, 1430, 10, 10)]
        );
    }

    #[test]
    fn a_move_from_off_screen_keeps_only_its_visible_end() {
        let m = Move::<Image> {
            from: Point::at(-500, 0),
            to: Rect::at(0, 0, 100, 100),
        };
        let mut out = Vec::new();
        changed(&[m], &[], SCREEN, &mut out);
        assert_eq!(out, vec![Rect::at(0, 0, 100, 100)]);
    }

    #[test]
    fn sixteen_tiles_are_read_alone_and_most_tiles_as_the_whole_image() {
        let tile = |i: i32| Rect::at(i * 224, 0, 256, 256);
        let sixteen: Vec<Rect<Image>> = (0..16).map(tile).collect();
        assert!(!whole_image_pays(&sixteen, SCREEN));
        // Three quarters of a 2560×1440 monitor is 42.2 tiles of its 84.
        let half: Vec<Rect<Image>> = (0..42).map(tile).collect();
        assert!(!whole_image_pays(&half, SCREEN));
        let most: Vec<Rect<Image>> = (0..43).map(tile).collect();
        assert!(whole_image_pays(&most, SCREEN));
        assert!(whole_image_pays(&[Rect::at(0, 0, 2560, 1440)], SCREEN));
    }

    #[test]
    fn nothing_wanted_or_no_screen_reads_areas() {
        assert!(!whole_image_pays(&[], SCREEN));
        assert!(!whole_image_pays(&[Rect::at(0, 0, 5, 5)], (0, 0)));
    }

    #[test]
    fn clipping_keeps_what_is_inside() {
        assert_eq!(
            clip::<Image>(&Rect::at(-4, 8, 10, 10), (100, 100)),
            Some(Rect::at(0, 8, 6, 10))
        );
        assert_eq!(clip::<Image>(&Rect::at(100, 0, 10, 10), (100, 100)), None);
    }

    #[test]
    fn a_dirty_rect_grows_to_whole_pixels_and_a_pixel_more() {
        assert_eq!(
            grown((10.0, 20.0, 30.0, 40.0), 1, SCREEN),
            Some(Rect::at(9, 19, 32, 42))
        );
        assert_eq!(
            grown((10.4, 20.6, 1.0, 1.0), 1, SCREEN),
            Some(Rect::at(9, 19, 4, 4))
        );
    }

    #[test]
    fn a_grown_rect_stays_on_the_screen() {
        assert_eq!(
            grown((0.0, 0.0, 2560.0, 1440.0), 1, SCREEN),
            Some(Rect::at(0, 0, 2560, 1440))
        );
        assert_eq!(grown((3000.0, 0.0, 10.0, 10.0), 1, SCREEN), None);
    }

    #[test]
    fn an_empty_or_broken_rect_grows_to_nothing() {
        assert_eq!(grown((5.0, 5.0, 0.0, 10.0), 1, SCREEN), None);
        assert_eq!(grown((5.0, 5.0, f64::NAN, 10.0), 1, SCREEN), None);
    }

    #[test]
    fn the_box_around_areas_holds_them_all() {
        let areas = [
            Rect::at(224, 0, 256, 256),
            Rect::at(0, 224, 256, 256),
            Rect::at(900, 900, 0, 5),
        ];
        assert_eq!(around(&areas), Some(Rect::at(0, 0, 480, 480)));
        assert_eq!(around(&[]), None);
    }
}
