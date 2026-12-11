// SPDX-License-Identifier: GPL-3.0-or-later
//! Which monitor the user is facing, from webcam head pose (M4). Opt-in:
//! [`NoGaze`] is what runs when the camera is off.
//!
//! The platform-free core, from landmarks to an estimate: [`HeadPose`] (the
//! plausibility check and our PnP), [`Tracker`] (the One Euro filter, the
//! [`Classifier`], hysteresis, the confidence and the monitors' order), and
//! the [`Calibration`] with its report and file. And the calibration's
//! [`Flow`] (M4's step 6): which dot is up when, and which frames are its.
//!
//! The source, on Windows (M4's step 5): [`Gaze`], the gaze thread that
//! reads the camera and publishes the estimate, and `win`, the camera, the
//! models and the monitors' IDs it runs on. Elsewhere the thread is only
//! tested, with fakes.
//!
//! Every file forbids `unsafe` but the two in `win` that call Windows, which
//! allow it with their reason (D-017).

use std::fmt;
use std::time::Duration;

use hootkey_core::{MonitorId, Timestamp};

mod calibration;
mod classify;
mod face;
mod filter;
mod flow;
pub mod pose;
mod track;

// The source runs on Windows only in M4; elsewhere only its tests build.
#[cfg(any(windows, test))]
mod camera;
#[cfg(any(windows, test))]
mod detect;
#[cfg(any(windows, test))]
mod files;
#[cfg(any(windows, test))]
mod follow;
#[cfg(any(windows, test))]
mod frame;
#[cfg(any(windows, test))]
mod landmarks;
#[cfg(any(windows, test))]
mod slot;
#[cfg(any(windows, test))]
mod source;
#[cfg(any(windows, test))]
mod stats;
#[cfg(windows)]
pub mod win;

#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(test)]
mod testing;

pub use calibration::{
    CalibratedMonitor, Calibration, CalibrationPoint, Change, Check, FileError, HeadSample,
    PointKind, PointReport, Report, Separation, VERSION, Verdict, calibrated_monitor,
    calibrated_monitors,
};
pub use classify::{Classifier, FLOORS, Features, FitError, Ranked, confidence};
pub use face::{FaceBox, FaceShape, HeadPose, LANDMARKS, POSE_LANDMARKS, ShapeError, plausible};
pub use filter::{AngleFilter, OneEuro, OneEuroParams};
pub use flow::{CalibrationEvent, Finished, Flow, FlowError, FlowTiming, Sound, Tick, View};
pub use pose::{Angles, Camera, Pose};
pub use track::{Tracker, TrackerError, Tuning};

#[cfg(any(windows, test))]
pub use source::{Gaze, GazeConfig, GazeControl, HFOV_DEG, Timing, status_name};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GazeEstimate {
    pub monitor: MonitorId,
    /// How sure, 0 to 1: 0.5 when the nearest rival is as near ([`confidence`]).
    pub confidence: f32,
    /// The head's yaw and pitch as the classifier read them, filtered.
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub at: Timestamp,
    /// Every monitor, likeliest first, up to 8. Copy, so the read stays
    /// lock-free.
    pub order: MonitorOrder,
}

impl GazeEstimate {
    /// An older estimate is stale: the head may have turned since (M4).
    pub const MAX_AGE: Duration = Duration::from_millis(300);

    /// What [`GazeSource::current`] gives for this estimate at `now`: it,
    /// if it's at most [`Self::MAX_AGE`] old and at least `min_confidence`
    /// sure, else None and the cursor decides.
    pub fn usable(self, now: Timestamp, min_confidence: f32) -> Option<Self> {
        (now.duration_since(self.at) <= Self::MAX_AGE && self.confidence >= min_confidence)
            .then_some(self)
    }
}

/// Up to 8 monitors, likeliest first, each once. Copy, unlike a `Vec`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MonitorOrder {
    ids: [MonitorId; Self::MAX],
    len: u8,
}

impl MonitorOrder {
    pub const MAX: usize = 8;

    /// The first 8 distinct monitors of `ids`, in their order.
    pub fn new(ids: impl IntoIterator<Item = MonitorId>) -> Self {
        let mut order = Self::default();
        for id in ids {
            if order.len() == Self::MAX {
                break;
            }
            if !order.as_slice().contains(&id) {
                order.ids[order.len()] = id;
                order.len += 1;
            }
        }
        order
    }

    pub fn as_slice(&self) -> &[MonitorId] {
        &self.ids[..usize::from(self.len)]
    }

    pub fn first(&self) -> Option<MonitorId> {
        self.as_slice().first().copied()
    }

    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for MonitorOrder {
    fn default() -> Self {
        Self {
            ids: [MonitorId(0); Self::MAX],
            len: 0,
        }
    }
}

impl fmt::Debug for MonitorOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}

/// What gaze is doing, for the tray and the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GazeStatus {
    /// The camera is switched off, the default. It is never opened.
    Off,
    /// From the tray, while the session is locked or asleep, or after a
    /// time without input.
    Paused,
    /// Switched on, before the first frame.
    Starting,
    /// No calibration for this camera and these monitors.
    Uncalibrated,
    /// Reading the camera, with no face in view.
    NoFace,
    /// A face in view. [`GazeSource::current`] still gives None while
    /// unsure.
    Tracking,
    /// The camera is unplugged or another app has it; gaze tries again.
    Lost,
}

pub trait GazeSource: Send + Sync {
    /// Lock-free read of the newest estimate. `None` when off, paused,
    /// uncalibrated, with no face, unsure or stale.
    fn current(&self) -> Option<GazeEstimate>;

    /// For the tray and the log.
    fn status(&self) -> GazeStatus;
}

/// The camera is off.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoGaze;

impl GazeSource for NoGaze {
    fn current(&self) -> Option<GazeEstimate> {
        None
    }

    fn status(&self) -> GazeStatus {
        GazeStatus::Off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn ids(v: &[u32]) -> Vec<MonitorId> {
        v.iter().map(|&i| MonitorId(i)).collect()
    }

    #[test]
    fn an_order_keeps_eight_distinct_monitors() {
        let o = MonitorOrder::new(ids(&[3, 1, 3, 2]));
        assert_eq!(o.as_slice(), ids(&[3, 1, 2]));
        assert_eq!(o.first(), Some(MonitorId(3)));
        let ten = MonitorOrder::new(ids(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
        assert_eq!(ten.len(), 8);
        assert_eq!(ten.as_slice(), ids(&[0, 1, 2, 3, 4, 5, 6, 7]));
        assert!(MonitorOrder::default().is_empty());
        assert_eq!(MonitorOrder::default().first(), None);
        assert_eq!(
            format!("{o:?}"),
            "[MonitorId(3), MonitorId(1), MonitorId(2)]"
        );
    }

    #[test]
    fn an_estimate_is_usable_while_fresh_and_sure() {
        let e = GazeEstimate {
            monitor: MonitorId(1),
            confidence: 0.7,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            at: Timestamp(1000 * MS),
            order: MonitorOrder::new(ids(&[1, 2])),
        };
        assert_eq!(e.usable(Timestamp(1300 * MS), 0.6), Some(e));
        assert_eq!(e.usable(Timestamp(1301 * MS), 0.6), None, "stale");
        assert_eq!(e.usable(Timestamp(1100 * MS), 0.75), None, "unsure");
        // A read racing the write may see an estimate from just after `now`.
        assert_eq!(e.usable(Timestamp(999 * MS), 0.6), Some(e));
    }

    #[test]
    fn no_gaze_is_off() {
        assert_eq!(NoGaze.current(), None);
        assert_eq!(NoGaze.status(), GazeStatus::Off);
    }
}
