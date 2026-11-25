// SPDX-License-Identifier: GPL-3.0-or-later
//! Which monitor the user is facing, from webcam head pose (M4). Opt-in:
//! [`NoGaze`] is what runs when the camera is off.

#![forbid(unsafe_code)]

use hootkey_core::{MonitorId, Timestamp};

#[cfg(any(test, feature = "mock"))]
pub mod mock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GazeEstimate {
    pub monitor: MonitorId,
    pub confidence: f32,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub at: Timestamp,
}

pub trait GazeSource: Send + Sync {
    /// Lock-free read of the newest estimate. `None` when paused, no face,
    /// low confidence or stale.
    fn current(&self) -> Option<GazeEstimate>;
}

/// The camera is off.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoGaze;

impl GazeSource for NoGaze {
    fn current(&self) -> Option<GazeEstimate> {
        None
    }
}
