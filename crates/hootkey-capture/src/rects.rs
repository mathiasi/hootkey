// SPDX-License-Identifier: GPL-3.0-or-later
//! What a frame changed, and what a read should copy. Platform-free, so the
//! backends' rules are tested here.

#![forbid(unsafe_code)]

use hootkey_core::{Point, Rect};

/// Pixels a frame moved from `from` to `to`, as Desktop Duplication reports
/// them (for example a scroll or a dragged window).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub from: Point,
    pub to: Rect,
}

/// `area` inside a `size` image, or `None` if none of it is.
pub fn clip(area: &Rect, size: (u32, u32)) -> Option<Rect> {
    area.intersection(&Rect::new(0, 0, size.0, size.1))
}

/// What a frame changed, into `out`: each move at both ends, then the dirty
/// rects, clipped to the screen. Move rects count as dirty so the tile cache
/// can't keep a stale tile (PLAN.md, Capture; this replaces D-007).
pub fn changed(moves: &[Move], dirty: &[Rect], size: (u32, u32), out: &mut Vec<Rect>) {
    out.clear();
    for m in moves {
        let from = Rect::new(m.from.x, m.from.y, m.to.w, m.to.h);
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
pub fn whole_image_pays(areas: &[Rect], size: (u32, u32)) -> bool {
    let screen = u64::from(size.0) * u64::from(size.1);
    let wanted: u64 = areas.iter().map(Rect::area).sum();
    screen > 0 && wanted as f64 >= screen as f64 * WHOLE_IMAGE_SHARE
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (u32, u32) = (2560, 1440);

    #[test]
    fn a_move_is_dirty_at_both_ends() {
        let m = Move {
            from: Point::new(100, 200),
            to: Rect::new(100, 150, 400, 300),
        };
        let mut out = Vec::new();
        changed(&[m], &[Rect::new(0, 0, 10, 10)], SCREEN, &mut out);
        assert_eq!(
            out,
            vec![
                Rect::new(100, 150, 400, 300),
                Rect::new(100, 200, 400, 300),
                Rect::new(0, 0, 10, 10),
            ]
        );
    }

    #[test]
    fn rects_are_clipped_to_the_screen_and_empty_ones_dropped() {
        let mut out = vec![Rect::new(1, 1, 1, 1)];
        let dirty = [
            Rect::new(-10, -10, 20, 20),
            Rect::new(2550, 1430, 50, 50),
            Rect::new(3000, 0, 10, 10),
            Rect::new(5, 5, 0, 10),
        ];
        changed(&[], &dirty, SCREEN, &mut out);
        assert_eq!(
            out,
            vec![Rect::new(0, 0, 10, 10), Rect::new(2550, 1430, 10, 10)]
        );
    }

    #[test]
    fn a_move_from_off_screen_keeps_only_its_visible_end() {
        let m = Move {
            from: Point::new(-500, 0),
            to: Rect::new(0, 0, 100, 100),
        };
        let mut out = Vec::new();
        changed(&[m], &[], SCREEN, &mut out);
        assert_eq!(out, vec![Rect::new(0, 0, 100, 100)]);
    }

    #[test]
    fn sixteen_tiles_are_read_alone_and_most_tiles_as_the_whole_image() {
        let tile = |i: i32| Rect::new(i * 224, 0, 256, 256);
        let sixteen: Vec<Rect> = (0..16).map(tile).collect();
        assert!(!whole_image_pays(&sixteen, SCREEN));
        // Three quarters of a 2560×1440 monitor is 42.2 tiles of its 84.
        let half: Vec<Rect> = (0..42).map(tile).collect();
        assert!(!whole_image_pays(&half, SCREEN));
        let most: Vec<Rect> = (0..43).map(tile).collect();
        assert!(whole_image_pays(&most, SCREEN));
        assert!(whole_image_pays(&[Rect::new(0, 0, 2560, 1440)], SCREEN));
    }

    #[test]
    fn nothing_wanted_or_no_screen_reads_areas() {
        assert!(!whole_image_pays(&[], SCREEN));
        assert!(!whole_image_pays(&[Rect::new(0, 0, 5, 5)], (0, 0)));
    }

    #[test]
    fn clipping_keeps_what_is_inside() {
        assert_eq!(
            clip(&Rect::new(-4, 8, 10, 10), (100, 100)),
            Some(Rect::new(0, 8, 6, 10))
        );
        assert_eq!(clip(&Rect::new(100, 0, 10, 10), (100, 100)), None);
    }
}
