// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-monitor tile grid in logical pixels, a tile's pixels
//! ([`pixels`]: downscaled and hashed), joining tiles' detections at their
//! seams ([`seams`]), and one monitor's tiles over time ([`TileCache`]):
//! their states, which are due a read, and their last results by hash.

#![forbid(unsafe_code)]

mod cache;
pub mod pixels;
pub mod seams;

pub use cache::{Lookup, Params, Read, TileCache, TileId, TileState};

use hootkey_core::Rect;
use hootkey_core::space::Logical;

/// Overlapping square tiles covering one monitor's logical area. The last
/// tile in each row and column is shifted back to end exactly on the edge, so
/// every tile keeps its full size when the monitor is larger than one tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileGrid {
    width: u32,
    height: u32,
    tile: u32,
    overlap: u32,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TileError {
    #[error("tile size must be positive and larger than the overlap ({overlap}), got {tile}")]
    BadTile { tile: u32, overlap: u32 },
}

impl TileGrid {
    /// The brief's starting point, kept after the bench on the fixtures
    /// and the corpus (D-035).
    pub const DEFAULT_TILE: u32 = 256;
    pub const DEFAULT_OVERLAP: u32 = 32;

    pub fn new(logical_size: (u32, u32), tile: u32, overlap: u32) -> Result<Self, TileError> {
        if tile == 0 || overlap >= tile {
            return Err(TileError::BadTile { tile, overlap });
        }
        Ok(Self {
            width: logical_size.0,
            height: logical_size.1,
            tile,
            overlap,
        })
    }

    pub fn tiles(&self) -> impl Iterator<Item = Rect<Logical>> + '_ {
        let xs = starts(self.width, self.tile, self.overlap);
        let ys = starts(self.height, self.tile, self.overlap);
        let (w, h) = (self.tile.min(self.width), self.tile.min(self.height));
        ys.into_iter()
            .flat_map(move |y| xs.clone().into_iter().map(move |x| (x, y)))
            .map(move |(x, y)| Rect::at(as_i32(x), as_i32(y), w, h))
    }

    /// Tiles that overlap `area`, e.g. a dirty rect.
    pub fn tiles_overlapping<'a>(
        &'a self,
        area: &'a Rect<Logical>,
    ) -> impl Iterator<Item = Rect<Logical>> + 'a {
        self.tiles().filter(move |t| t.intersection(area).is_some())
    }
}

fn starts(len: u32, tile: u32, overlap: u32) -> Vec<u32> {
    if len <= tile {
        return vec![0];
    }
    let step = tile - overlap;
    let last = len - tile;
    let mut v: Vec<u32> = (0..last).step_by(step as usize).collect();
    v.push(last);
    v
}

fn as_i32(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use hootkey_core::Point;

    use super::*;

    fn grid(w: u32, h: u32) -> TileGrid {
        TileGrid::new((w, h), TileGrid::DEFAULT_TILE, TileGrid::DEFAULT_OVERLAP).unwrap()
    }

    #[test]
    fn every_pixel_of_the_laptop_panel_is_covered() {
        // The 2560x1600 panel at 150% is 1707x1067 logical pixels.
        let g = grid(1707, 1067);
        let tiles: Vec<_> = g.tiles().collect();
        for y in (0..1067).step_by(3).chain([1066]) {
            for x in (0..1707).step_by(3).chain([1706]) {
                assert!(
                    tiles.iter().any(|t| t.contains(Point::at(x, y))),
                    "({x}, {y}) uncovered"
                );
            }
        }
    }

    #[test]
    fn tiles_stay_inside_the_monitor() {
        let g = grid(1707, 1067);
        let screen = Rect::at(0, 0, 1707, 1067);
        assert!(g.tiles().all(|t| screen.intersection(&t) == Some(t)));
    }

    #[test]
    fn neighbours_overlap_by_at_least_the_overlap() {
        let xs = starts(2560, 256, 32);
        assert!(xs.windows(2).all(|w| w[0] + 256 - w[1] >= 32));
    }

    #[test]
    fn a_monitor_smaller_than_one_tile_is_one_cropped_tile() {
        let tiles: Vec<_> = grid(100, 50).tiles().collect();
        assert_eq!(tiles, vec![Rect::at(0, 0, 100, 50)]);
    }

    #[test]
    fn a_dirty_rect_maps_to_the_tiles_under_it() {
        let g = grid(1024, 1024);
        let dirty = Rect::at(10, 10, 4, 4);
        assert_eq!(g.tiles_overlapping(&dirty).count(), 1);
    }

    #[test]
    fn overlap_must_be_smaller_than_tile() {
        assert_eq!(
            TileGrid::new((10, 10), 32, 32),
            Err(TileError::BadTile {
                tile: 32,
                overlap: 32
            })
        );
    }
}
