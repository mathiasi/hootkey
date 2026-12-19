// SPDX-License-Identifier: GPL-3.0-or-later
//! Returns the same detections for every tile.

use hootkey_core::Scale;
use hootkey_core::space::{self, Tile};

use crate::{DetectError, Detection, Detector, TileImage};

#[derive(Clone, Debug, Default)]
pub struct MockDetector {
    pub detections: Vec<Detection<Tile>>,
}

impl Detector for MockDetector {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        _scale: Scale<space::Image>,
        out: &mut Vec<Detection<Tile>>,
    ) -> Result<(), DetectError> {
        tile.check()?;
        out.extend_from_slice(&self.detections);
        Ok(())
    }
}
