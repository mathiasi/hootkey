// SPDX-License-Identifier: GPL-3.0-or-later
//! Returns the same detections for every tile.

use crate::{DetectError, Detection, Detector, TileImage};

#[derive(Clone, Debug, Default)]
pub struct MockDetector {
    pub detections: Vec<Detection>,
}

impl Detector for MockDetector {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        _scale: f32,
        out: &mut Vec<Detection>,
    ) -> Result<(), DetectError> {
        tile.check()?;
        out.extend_from_slice(&self.detections);
        Ok(())
    }
}
