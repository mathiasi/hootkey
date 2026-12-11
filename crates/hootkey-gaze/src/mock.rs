// SPDX-License-Identifier: GPL-3.0-or-later
//! Returns whatever estimate and status the test set.

#![forbid(unsafe_code)]

use std::sync::{Mutex, PoisonError};

use crate::{GazeEstimate, GazeSource, GazeStatus};

#[derive(Debug)]
pub struct MockGaze {
    state: Mutex<(Option<GazeEstimate>, GazeStatus)>,
}

fn status_of(estimate: Option<&GazeEstimate>) -> GazeStatus {
    if estimate.is_some() {
        GazeStatus::Tracking
    } else {
        GazeStatus::NoFace
    }
}

impl MockGaze {
    /// Tracking with an estimate, NoFace without.
    pub fn new(estimate: Option<GazeEstimate>) -> Self {
        Self {
            state: Mutex::new((estimate, status_of(estimate.as_ref()))),
        }
    }

    /// Sets the estimate, and the status as [`MockGaze::new`] does.
    pub fn set(&self, estimate: Option<GazeEstimate>) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) =
            (estimate, status_of(estimate.as_ref()));
    }

    pub fn set_status(&self, status: GazeStatus) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = status;
    }
}

impl Default for MockGaze {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GazeSource for MockGaze {
    fn current(&self) -> Option<GazeEstimate> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    fn status(&self) -> GazeStatus {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1
    }
}
