// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds clickable elements and word boxes in one screen tile.
//!
//! Model plan: a classical baseline (M2, [`classic`]), UI-DETR-1 as
//! teacher, then a small student model through `ort` (M5).

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use hootkey_core::merge::VisionBox;
use hootkey_core::space::{self, Logical, Physical, Space, Tile};
use hootkey_core::{MonitorId, Point, Rect, Scale, Timestamp, WindowStack};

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

/// What was found, in `S`'s coordinates: the detector's are in the tile's
/// own logical pixels, and the tile cache's, once joined, in the monitor's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection<S: Space> {
    pub bounds: Rect<S>,
    pub click_point: Point<S>,
    pub confidence: f32,
    pub kind: DetectionKind,
}

impl Detection<Tile> {
    /// The same detection on the monitor that `tile` is of.
    pub fn on_monitor(&self, tile: &Rect<Logical>) -> Detection<Logical> {
        Detection {
            bounds: self.bounds.on_monitor(tile),
            click_point: self.click_point.on_monitor(tile),
            confidence: self.confidence,
            kind: self.kind,
        }
    }
}

impl Detection<Logical> {
    /// As the merge takes it: every physical pixel it covers, clicked at the
    /// one nearest its click point.
    pub fn to_box(&self, scale: Scale<Physical>) -> VisionBox {
        VisionBox {
            bounds: self.bounds.to_pixels(scale),
            click_point: self.click_point.to_pixels(scale),
            confidence: self.confidence,
        }
    }
}

pub trait Detector: Send {
    fn name(&self) -> &'static str;
    /// `scale` is that of the image the tile was downscaled from. Appends to
    /// `out`, so the caller can reuse one buffer on the hot path.
    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        scale: Scale<space::Image>,
        out: &mut Vec<Detection<Tile>>,
    ) -> Result<(), DetectError>;
}

/// What the engine tells vision, and asks of it (PLAN.md, "Trait
/// changes"): when hints show and go, and at the hotkey, what it sees.
pub trait VisionProvider: Send + Sync {
    /// Hints are about to be shown: our own labels are on screen, so the
    /// background loop holds back until they are gone.
    fn hints_shown(&self);
    /// The hints were taken down at `at`: the loop goes on from the first
    /// frame that can't show them, or after a while if none comes.
    fn hints_hidden(&self, at: Timestamp);

    /// The hotkey came at `at`: read what changed on `monitor` since it was
    /// last read, nearest `cursor` (the monitor's physical pixels) first,
    /// until `deadline`. Returns at once; [`VisionProvider::snapshot`]
    /// waits for it.
    fn refresh(
        &self,
        _monitor: MonitorId,
        _cursor: Option<Point>,
        _at: Timestamp,
        _deadline: Timestamp,
    ) {
    }

    /// What vision has for `monitor`. After a refresh of it, this waits for
    /// that until its deadline; tiles not done by then give their last
    /// result, but for what was found in a window that isn't on top there
    /// in `now`, the monitor's windows at the hotkey (D-079). Without
    /// `now`, all of it. What the refresh read is kept as `now`'s windows'.
    fn snapshot(&self, _monitor: MonitorId, _now: Option<&Arc<WindowStack>>) -> VisionSnapshot {
        VisionSnapshot::default()
    }
}

/// What vision sees on one monitor at the hotkey.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VisionSnapshot {
    /// Elements, not words, in the monitor's physical pixels.
    pub boxes: Vec<VisionBox>,
    /// Boxes left out of `boxes`: in tiles that changed since they were
    /// read, and found in a window that is no longer on top there, or has
    /// moved (D-079). Not those that `boxes` still has, from another tile.
    /// For the log.
    pub dropped: Vec<VisionBox>,
    /// What the refresh at the hotkey did, if this monitor had one.
    pub refresh: Option<Refresh>,
}

/// Why the tiles wanted at the hotkey weren't clean: each in the first of
/// these that holds for it (D-049). Counts only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// Capture stopped since its newest result, as when it was parked.
    pub blind: u32,
    /// Changed only in frames our own hints may have been in.
    pub ours: u32,
    /// Changing in most frames: read only at the hotkey.
    pub hot: u32,
    /// Changed less than 150 ms ago.
    pub unsettled: u32,
    /// Read in the background lately: waiting out the time until its next
    /// read, a second or more if its reads kept finding old pixels.
    pub waiting: u32,
    /// Due, and the background hadn't got to it.
    pub due: u32,
}

/// What one refresh at the hotkey did. Times count from the hotkey.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refresh {
    /// Tiles in the gaps that weren't clean: those it meant to read.
    pub wanted: u32,
    /// Why they weren't clean.
    pub why: Wanted,
    /// Reads that came back, each of the nearest tiles that fit in the time
    /// left (D-046).
    pub reads: u32,
    /// Tiles those reads covered; none if capture had no image.
    pub read: u32,
    /// Tiles in a read that hadn't come back when the engine took the
    /// results. They are late.
    pub reading: u32,
    /// Tiles downscaled and hashed.
    pub hashed: u32,
    /// Tiles whose pixels were new, and so searched.
    pub searched: u32,
    /// Tiles not done by the deadline, which gave their last result.
    pub late: u32,
    /// When the worker started on it.
    pub started: Duration,
    /// How long the reads that came back took.
    pub read_time: Duration,
    pub hash_time: Duration,
    pub search_time: Duration,
    /// When it was done, or the deadline if that came first.
    pub ended: Duration,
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
