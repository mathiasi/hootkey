// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds clickable elements and word boxes in one screen tile.
//!
//! Model plan: a classical baseline (M2, [`classic`]), UI-DETR-1 as
//! teacher, then a small student model through `ort` (M5).

#![forbid(unsafe_code)]

use hootkey_core::{Point, Rect, Timestamp};

pub mod classic;
#[cfg(any(test, feature = "mock"))]
pub mod mock;

pub use classic::ClassicDetector;

/// One tile in logical pixels, BGRA.
#[derive(Clone, Copy, Debug)]
pub struct TileImage<'a> {
    pub bgra: &'a [u8],
    pub stride: usize,
    pub width: u32,
    pub height: u32,
}

impl TileImage<'_> {
    /// Checks that the buffer really holds `width` x `height` pixels.
    pub fn check(&self) -> Result<(), DetectError> {
        let row = self.width as usize * 4;
        let needed = match self.height as usize {
            0 => 0,
            h => self.stride * (h - 1) + row,
        };
        if self.stride < row || self.bgra.len() < needed {
            return Err(DetectError::BadTile {
                needed,
                got: self.bgra.len(),
            });
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectionKind {
    Element,
    Word,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    /// Tile-local logical pixels; the tile cache maps them back to monitor pixels.
    pub bounds: Rect,
    pub click_point: Point,
    pub confidence: f32,
    pub kind: DetectionKind,
}

pub trait Detector: Send {
    fn name(&self) -> &'static str;
    /// Appends to `out`, so the caller can reuse one buffer on the hot path.
    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        scale: f32,
        out: &mut Vec<Detection>,
    ) -> Result<(), DetectError>;
}

/// What the engine tells vision, as it reads accessibility (PLAN.md,
/// "Trait changes"). M2 step 7 has the hints; step 8 adds asking for
/// elements at the hotkey.
pub trait VisionProvider: Send + Sync {
    /// Hints are about to be shown: our own labels are on screen, so the
    /// background loop holds back until they are gone.
    fn hints_shown(&self);
    /// The hints were taken down at `at`: the loop goes on from the first
    /// frame that can't show them.
    fn hints_hidden(&self, at: Timestamp);
}

/// For `vision = "off"`, and for builds without vision.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoVision;

impl VisionProvider for NoVision {
    fn hints_shown(&self) {}
    fn hints_hidden(&self, _at: Timestamp) {}
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum DetectError {
    #[error("tile buffer holds {got} bytes, needs {needed}")]
    BadTile { needed: usize, got: usize },
    #[error("model failed: {0}")]
    Model(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_check_accepts_exact_buffer() {
        let px = vec![0u8; 4 * 4 * 2];
        assert_eq!(
            TileImage {
                bgra: &px,
                stride: 16,
                width: 4,
                height: 2
            }
            .check(),
            Ok(())
        );
    }

    #[test]
    fn tile_check_rejects_short_buffer() {
        let px = vec![0u8; 20];
        assert_eq!(
            TileImage {
                bgra: &px,
                stride: 16,
                width: 4,
                height: 2
            }
            .check(),
            Err(DetectError::BadTile {
                needed: 32,
                got: 20
            })
        );
    }
}
