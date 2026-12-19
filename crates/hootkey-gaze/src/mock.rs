// SPDX-License-Identifier: GPL-3.0-or-later
//! Returns whatever estimate and status the test set.

#![forbid(unsafe_code)]

use std::sync::{Mutex, PoisonError};

use hootkey_core::Timestamp;

use crate::{GazeEstimate, GazeRead, GazeSource, GazeStatus, Newest};

#[derive(Debug)]
pub struct MockGaze {
    state: Mutex<(Newest, GazeStatus)>,
}

/// Tracking with an estimate to use, NoFace without.
fn state_of(estimate: Option<GazeEstimate>) -> (Newest, GazeStatus) {
    match estimate {
        Some(e) => (Newest::Usable(e), GazeStatus::Tracking),
        None => (Newest::None, GazeStatus::NoFace),
    }
}

impl MockGaze {
    /// Tracking with an estimate to use, NoFace without.
    pub fn new(estimate: Option<GazeEstimate>) -> Self {
        Self {
            state: Mutex::new(state_of(estimate)),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, (Newest, GazeStatus)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the estimate, to use, and the status as [`MockGaze::new`] does.
    pub fn set(&self, estimate: Option<GazeEstimate>) {
        *self.state() = state_of(estimate);
    }

    /// Sets an estimate the source won't use, as one too old or too unsure:
    /// [`GazeSource::current`] gives None, and [`GazeSource::read`] has it.
    pub fn set_unusable(&self, estimate: GazeEstimate) {
        *self.state() = (Newest::Refused(estimate), GazeStatus::Tracking);
    }

    pub fn set_status(&self, status: GazeStatus) {
        self.state().1 = status;
    }
}

impl Default for MockGaze {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GazeSource for MockGaze {
    fn current(&self) -> Option<GazeEstimate> {
        self.read().estimate()
    }

    fn status(&self) -> GazeStatus {
        self.state().1
    }

    fn read(&self) -> GazeRead {
        let (newest, status) = *self.state();
        GazeRead {
            at: Timestamp::now(),
            status,
            newest,
        }
    }
}
