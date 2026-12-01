// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey-tilecache`'s grid (256 logical px, 32 px overlap) in a monitor's
//! physical pixels, and the tiles nearest a point.

use crate::gpu::Rect;

pub const TILE: u32 = 256;
pub const OVERLAP: u32 = 32;

/// As `TileGrid::starts`.
fn starts(len: u32) -> Vec<u32> {
    if len <= TILE {
        return vec![0];
    }
    let last = len - TILE;
    let mut v: Vec<u32> = (0..last).step_by((TILE - OVERLAP) as usize).collect();
    v.push(last);
    v
}

/// The grid of a `w`×`h` px monitor at `scale`, in physical px.
pub fn grid(w: u32, h: u32, scale: f64) -> Vec<Rect> {
    let lw = (f64::from(w) / scale).round() as u32;
    let lh = (f64::from(h) / scale).round() as u32;
    let phys = |v: u32, max: u32| ((f64::from(v) * scale).round() as u32).min(max);
    let mut out = Vec::new();
    for ly in starts(lh) {
        for lx in starts(lw) {
            let (x0, y0) = (phys(lx, w), phys(ly, h));
            let (x1, y1) = (phys((lx + TILE).min(lw), w), phys((ly + TILE).min(lh), h));
            out.push(Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            });
        }
    }
    out
}

/// The `n` tiles whose centres are nearest (`cx`, `cy`), nearest first.
pub fn nearest(tiles: &[Rect], n: usize, cx: u32, cy: u32) -> Vec<Rect> {
    let mut v: Vec<(u64, Rect)> = tiles
        .iter()
        .map(|t| {
            let dx = i64::from(t.x + t.w / 2) - i64::from(cx);
            let dy = i64::from(t.y + t.h / 2) - i64::from(cy);
            ((dx * dx + dy * dy) as u64, *t)
        })
        .collect();
    v.sort_by_key(|(d, _)| *d);
    v.into_iter().take(n).map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_match_the_tile_cache() {
        assert_eq!(grid(2560, 1440, 1.0).len(), 84);
        assert_eq!(grid(2560, 1600, 1.5).len(), 40);
    }

    #[test]
    fn tiles_stay_inside() {
        for t in grid(2560, 1600, 1.5) {
            assert!(t.x + t.w <= 2560 && t.y + t.h <= 1600);
            // 256 logical px, give or take rounding at the far edge.
            assert!((383..=384).contains(&t.w) && (383..=384).contains(&t.h));
        }
    }
}
