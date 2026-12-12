// SPDX-License-Identifier: GPL-3.0-or-later
//! Returns whatever estimate and status the test set.

#![forbid(unsafe_code)]

use std::sync::{Mutex, PoisonError};

use hootkey_core::Timestamp;

use crate::{GazeEstimate, GazeRead, GazeSource, GazeStatus};

/// The estimate, whether it may be used, and the status.
type State = (Option<GazeEstimate>, bool, GazeStatus);

#[derive(Debug)]
pub struct MockGaze {
    state: Mutex<State>,
}

fn status_of(estimate: Option<&GazeEstimate>) -> GazeStatus {
    if estimate.is_some() {
        GazeStatus::Tracking
    } else {
        GazeStatus::NoFace
    }
}

impl MockGaze {
    /// Tracking with an estimate to use, NoFace without.
    pub fn new(estimate: Option<GazeEstimate>) -> Self {
        Self {
            state: Mutex::new((estimate, true, status_of(estimate.as_ref()))),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the estimate, to use, and the status as [`MockGaze::new`] does.
    pub fn set(&self, estimate: Option<GazeEstimate>) {
        *self.state() = (estimate, true, status_of(estimate.as_ref()));
    }

    /// Sets an estimate the source won't use, as one too old or too unsure:
    /// [`GazeSource::current`] gives None, and [`GazeSource::read`] has it.
    pub fn set_unusable(&self, estimate: GazeEstimate) {
        *self.state() = (Some(estimate), false, GazeStatus::Tracking);
    }

    pub fn set_status(&self, status: GazeStatus) {
        self.state().2 = status;
    }
}

impl Default for MockGaze {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GazeSource for MockGaze {
    fn current(&self) -> Option<GazeEstimate> {
        let (e, usable, _) = *self.state();
        e.filter(|_| usable)
    }

    fn status(&self) -> GazeStatus {
        self.state().2
    }

    fn read(&self) -> GazeRead {
        let (newest, usable, status) = *self.state();
        GazeRead {
            at: Timestamp::now(),
            status,
            newest,
            usable: usable && newest.is_some(),
        }
    }
}
