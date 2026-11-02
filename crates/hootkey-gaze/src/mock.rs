// SPDX-License-Identifier: GPL-3.0-or-later
//! Returns whatever estimate the test set.

use std::sync::{Mutex, PoisonError};

use crate::{GazeEstimate, GazeSource};

#[derive(Debug, Default)]
pub struct MockGaze {
    estimate: Mutex<Option<GazeEstimate>>,
}

impl MockGaze {
    pub fn new(estimate: Option<GazeEstimate>) -> Self {
        Self {
            estimate: Mutex::new(estimate),
        }
    }

    pub fn set(&self, estimate: Option<GazeEstimate>) {
        *self.estimate.lock().unwrap_or_else(PoisonError::into_inner) = estimate;
    }
}

impl GazeSource for MockGaze {
    fn current(&self) -> Option<GazeEstimate> {
        *self.estimate.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
