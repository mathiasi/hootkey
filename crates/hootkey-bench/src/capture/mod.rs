// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey-bench capture`, on the Mac, only when the user runs it:
//! Hootkey's capture backend on the real screen (docs/plans/M3.md, step
//! 11). Frames and dirty rects a minute, reads through a `PixelReader`,
//! opening after a park, and our own pages as it delivers them, for the
//! fixtures. Nothing it prints holds pixels, and only our own pages' are
//! written to files.
//!
//! This part is platform-free: what is counted and how it's summed up.

#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(target_os = "macos")]
mod window;

use hootkey_core::space::Image;
use hootkey_core::{Point, Rect, Scale};
use hootkey_tilecache::TileGrid;

use crate::report::percentile;

/// What one display's frames changed.
#[derive(Clone, Debug, Default)]
pub struct Frames {
    pub frames: u64,
    pub rects: u64,
    /// Pixels under the dirty rects, overlaps counted twice.
    pub dirty_px: u64,
    /// From each frame's time on screen to the capture thread having it, in
    /// ms. Below zero for one that came before it was shown.
    pub late_ms: Vec<f64>,
}

impl Frames {
    pub fn add(&mut self, dirty: &[Rect<Image>], late_ms: f64) {
        self.frames += 1;
        self.rects += dirty.len() as u64;
        self.dirty_px += dirty.iter().map(Rect::area).sum::<u64>();
        self.late_ms.push(late_ms);
    }

    /// A table row: a minute's frames and rects, rects a frame, a frame's
    /// share of the image, and how late frames came.
    pub fn row(&self, seconds: f64, size: (u32, u32)) -> String {
        let minute = 60.0 / seconds.max(f64::EPSILON);
        let frames = self.frames.max(1) as f64;
        let px = (f64::from(size.0) * f64::from(size.1)).max(1.0);
        format!(
            "{:.0} | {:.0} | {:.1} | {:.2}% | {}",
            self.frames as f64 * minute,
            self.rects as f64 * minute,
            self.rects as f64 / frames,
            100.0 * self.dirty_px as f64 / frames / px,
            times(&self.late_ms)
        )
    }
}

/// `p50 / p95 / max`, in ms.
pub fn times(ms: &[f64]) -> String {
    format!(
        "{:.2} / {:.2} / {:.2}",
        percentile(ms, 0.5),
        percentile(ms, 0.95),
        percentile(ms, 1.0)
    )
}

/// The `n` tiles of an image of `size` whose centres are nearest `to`, as
/// the vision worker asks for them. The image is at the Mac's points, which
/// are logical pixels.
pub fn nearest_tiles(
    size: (u32, u32),
    to: Point<Image>,
    n: usize,
) -> Result<Vec<Rect<Image>>, String> {
    let at_points = Scale::new(1.0);
    let grid = TileGrid::new(size, TileGrid::DEFAULT_TILE, TileGrid::DEFAULT_OVERLAP)
        .map_err(|e| e.to_string())?;
    let mut tiles: Vec<_> = grid.tiles().map(|t| t.to_pixels(at_points)).collect();
    let away = |r: &Rect<Image>| {
        let c = r.center();
        let (dx, dy) = (i64::from(c.x - to.x), i64::from(c.y - to.y));
        dx * dx + dy * dy
    };
    tiles.sort_by_key(away);
    tiles.truncate(n);
    Ok(tiles)
}

/// A small random number generator, the same run after run: SplitMix64.
#[derive(Clone, Debug)]
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % u64::from(n.max(1))) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_summed_up_by_the_minute() {
        let mut f = Frames::default();
        f.add(&[Rect::at(0, 0, 10, 10), Rect::at(0, 0, 10, 10)], 4.0);
        f.add(&[Rect::at(0, 0, 20, 10)], 8.0);
        assert_eq!(
            f.row(30.0, (100, 100)),
            "4 | 6 | 1.5 | 2.00% | 4.00 / 8.00 / 8.00"
        );
    }

    #[test]
    fn the_nearest_tiles_come_first_and_lie_together() {
        let tiles = nearest_tiles((1680, 1050), Point::at(128, 128), 4).unwrap();
        assert_eq!(tiles[0], Rect::at(0, 0, 256, 256));
        assert_eq!(tiles.len(), 4);
        assert!(tiles.iter().all(|t| t.x <= 448 && t.y <= 448));
    }

    #[test]
    fn random_numbers_stay_below_their_limit_and_vary() {
        let mut r = Random(1);
        let all: Vec<u32> = (0..100).map(|_| r.below(7)).collect();
        assert!(all.iter().all(|&v| v < 7));
        assert!((0..7).all(|v| all.contains(&v)));
    }
}
