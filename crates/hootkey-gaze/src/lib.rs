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
//! The source, on Windows (M4's step 5) and the Mac (step 10): [`Gaze`], the
//! gaze thread that reads the camera and publishes the estimate, and `win`
//! or `mac`, the camera, what finds the face and the monitors' IDs it runs
//! on. Elsewhere the thread is only tested, with fakes. At the hotkey the
//! engine reads it once ([`GazeSource::read`], M4's step 7), and the invoke
//! log keeps what it read.
//!
//! Every file forbids `unsafe` but those in `win` and `mac` that call the
//! system, which allow it with their reason (D-017).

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

// The source runs on Windows and the Mac; elsewhere only its tests build.
#[cfg(any(windows, target_os = "macos", test))]
mod boxes;
#[cfg(any(windows, target_os = "macos", test))]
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
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(any(target_os = "macos", test))]
mod mac_camera;
#[cfg(any(target_os = "macos", test))]
mod points;
#[cfg(any(windows, target_os = "macos", test))]
mod slot;
#[cfg(any(windows, target_os = "macos", test))]
mod source;
#[cfg(any(windows, target_os = "macos", test))]
mod stats;
#[cfg(any(target_os = "macos", test))]
mod vision;
#[cfg(windows)]
pub mod win;

#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(test)]
mod testing;

pub use calibration::{
    CalibratedMonitor, Calibration, CalibrationPoint, Change, Check, FacePoints, FileError,
    HeadSample, PointKind, PointReport, Report, Separation, VERSION, Verdict, calibrated_monitor,
    calibrated_monitors,
};
pub use classify::{
    Classifier, FLOORS, Feature, Features, FitError, HIT_FLOORS, Ranked, confidence,
};
pub use face::{FaceBox, FaceShape, HeadPose, LANDMARKS, POSE_LANDMARKS, ShapeError, plausible};
pub use filter::{AngleFilter, OneEuro, OneEuroParams};
pub use flow::{
    CalibrationEvent, Finished, Flow, FlowError, FlowTiming, MONITOR, Sound, Tick, View,
    monitor_names,
};
pub use pose::{Angles, Camera, Pose};
pub use track::{Tracker, TrackerError, Tuning};

#[cfg(any(windows, target_os = "macos", test))]
pub use source::{Gaze, GazeConfig, GazeControl, GazeReader, HFOV_DEG, Timing, status_name};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GazeEstimate {
    pub monitor: MonitorId,
    /// How sure, 0 to 1: 0.5 when the nearest rival is as near ([`confidence`]).
    pub confidence: f32,
    /// The head's yaw and pitch, filtered. On Windows the classifier read
    /// them; on the Mac it read the hit, and these are kept for the log.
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
    /// With one monitor; from the tray or the menu, or while the hints
    /// can't run; while the session is locked, the computer or the Mac's
    /// displays asleep, in Low Power Mode or while the Mac is hot; or after
    /// a time without input.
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
    /// The camera is unplugged or another app has it, or the calibration
    /// file can't be read just now; gaze tries again. Or the gaze thread
    /// panicked, and only another one reads the camera again.
    Lost,
}

/// Why a read at the hotkey gave no estimate to use (M4's step 7), for the
/// invoke log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoEstimate {
    Off,
    Paused,
    Starting,
    Uncalibrated,
    NoFace,
    Lost,
    /// Reading the camera with a face in view, but nothing published for
    /// these monitors and this calibration yet.
    Waiting,
    /// The newest is older than [`GazeEstimate::MAX_AGE`].
    Stale,
    /// The newest is under the confidence floor (D-067).
    Unsure,
}

impl NoEstimate {
    /// Its name in `invokes.jsonl`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Paused => "paused",
            Self::Starting => "starting",
            Self::Uncalibrated => "uncalibrated",
            Self::NoFace => "no face",
            Self::Lost => "lost",
            Self::Waiting => "waiting",
            Self::Stale => "stale",
            Self::Unsure => "unsure",
        }
    }
}

/// The newest estimate at a read, and whether it may be used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Newest {
    /// There is none, as while off, paused or calibrating, or with no face.
    None,
    /// Too old or too unsure to use, or read while not tracking: for the
    /// log only.
    Refused(GazeEstimate),
    /// Fresh and sure enough, and read while tracking: it is what
    /// [`GazeSource::current`] gives.
    Usable(GazeEstimate),
}

impl Newest {
    /// The estimate, even a refused one.
    pub fn any(self) -> Option<GazeEstimate> {
        match self {
            Self::None => None,
            Self::Refused(e) | Self::Usable(e) => Some(e),
        }
    }
}

/// One read of gaze at the hotkey (M4's step 7): its state and the newest
/// estimate. The engine picks the monitor from it, and the invoke log keeps
/// all of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GazeRead {
    /// When it was read.
    pub at: Timestamp,
    pub status: GazeStatus,
    /// The newest estimate made for today's monitors and calibration.
    pub newest: Newest,
}

impl GazeRead {
    /// Gaze is off: no camera, no estimate.
    pub fn off(at: Timestamp) -> Self {
        Self {
            at,
            status: GazeStatus::Off,
            newest: Newest::None,
        }
    }

    /// The estimate to use, if there is one.
    pub fn estimate(&self) -> Option<GazeEstimate> {
        match self.newest {
            Newest::Usable(e) => Some(e),
            Newest::None | Newest::Refused(_) => None,
        }
    }

    /// Why there is no estimate to use; None if there is one. An estimate
    /// kept while the status says otherwise, as when a frame without a
    /// face came as it was read, goes by the status.
    pub fn why_none(&self) -> Option<NoEstimate> {
        if self.estimate().is_some() {
            return None;
        }
        Some(match (self.status, self.newest.any()) {
            (GazeStatus::Off, _) => NoEstimate::Off,
            (GazeStatus::Paused, _) => NoEstimate::Paused,
            (GazeStatus::Starting, _) => NoEstimate::Starting,
            (GazeStatus::Uncalibrated, _) => NoEstimate::Uncalibrated,
            (GazeStatus::NoFace, _) => NoEstimate::NoFace,
            (GazeStatus::Lost, _) => NoEstimate::Lost,
            (GazeStatus::Tracking, None) => NoEstimate::Waiting,
            (GazeStatus::Tracking, Some(e))
                if self.at.duration_since(e.at) > GazeEstimate::MAX_AGE =>
            {
                NoEstimate::Stale
            }
            (GazeStatus::Tracking, Some(_)) => NoEstimate::Unsure,
        })
    }

    /// How old the newest estimate was when read.
    pub fn age(&self) -> Option<Duration> {
        self.newest.any().map(|e| self.at.duration_since(e.at))
    }
}

pub trait GazeSource: Send + Sync {
    /// Lock-free read of the newest estimate. `None` when off, paused,
    /// uncalibrated, with no face, unsure or stale.
    fn current(&self) -> Option<GazeEstimate>;

    /// For the tray and the log.
    fn status(&self) -> GazeStatus;

    /// The state and the newest estimate in one read, for the hotkey and
    /// its log line. By default [`Self::current`] and [`Self::status`],
    /// which knows no estimate it refuses.
    fn read(&self) -> GazeRead {
        let at = Timestamp::now();
        let newest = self.current().map_or(Newest::None, Newest::Usable);
        GazeRead {
            at,
            status: self.status(),
            newest,
        }
    }
}

/// None is gaze off, as [`NoGaze`]: the app's source before the gaze
/// thread is started.
impl<G: GazeSource> GazeSource for Option<G> {
    fn current(&self) -> Option<GazeEstimate> {
        self.as_ref().and_then(GazeSource::current)
    }

    fn status(&self) -> GazeStatus {
        self.as_ref().map_or(GazeStatus::Off, GazeSource::status)
    }

    fn read(&self) -> GazeRead {
        self.as_ref()
            .map_or_else(|| GazeRead::off(Timestamp::now()), GazeSource::read)
    }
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
        let read = NoGaze.read();
        assert_eq!((read.status, read.newest), (GazeStatus::Off, Newest::None));
        assert_eq!(read.why_none(), Some(NoEstimate::Off));
        let none: Option<NoGaze> = None;
        assert_eq!(none.read().why_none(), Some(NoEstimate::Off));
        assert_eq!(Some(NoGaze).status(), GazeStatus::Off);
    }

    fn estimate(at_ms: u64, confidence: f32) -> GazeEstimate {
        GazeEstimate {
            monitor: MonitorId(6),
            confidence,
            yaw_deg: -12.5,
            pitch_deg: 3.0,
            at: Timestamp(at_ms * MS),
            order: MonitorOrder::new(ids(&[6, 5, 1])),
        }
    }

    fn read(status: GazeStatus, newest: Newest) -> GazeRead {
        GazeRead {
            at: Timestamp(1000 * MS),
            status,
            newest,
        }
    }

    #[test]
    fn a_read_says_why_it_has_no_estimate_to_use() {
        let sure = estimate(900, 0.9);
        let r = read(GazeStatus::Tracking, Newest::Usable(sure));
        assert_eq!((r.estimate(), r.why_none()), (Some(sure), None));
        assert_eq!(r.age(), Some(Duration::from_millis(100)));
        // Kept for the log, but not used.
        let r = read(GazeStatus::Tracking, Newest::Refused(estimate(600, 0.9)));
        assert_eq!(
            (r.estimate(), r.why_none()),
            (None, Some(NoEstimate::Stale))
        );
        let r = read(GazeStatus::Tracking, Newest::Refused(estimate(950, 0.55)));
        assert_eq!(r.why_none(), Some(NoEstimate::Unsure));
        assert!(r.newest.any().is_some());
        // Kept while the status says no face: the status says why.
        let r = read(GazeStatus::NoFace, Newest::Refused(sure));
        assert_eq!(
            (r.estimate(), r.why_none()),
            (None, Some(NoEstimate::NoFace))
        );
        for (status, why) in [
            (GazeStatus::Off, NoEstimate::Off),
            (GazeStatus::Paused, NoEstimate::Paused),
            (GazeStatus::Starting, NoEstimate::Starting),
            (GazeStatus::Uncalibrated, NoEstimate::Uncalibrated),
            (GazeStatus::NoFace, NoEstimate::NoFace),
            (GazeStatus::Lost, NoEstimate::Lost),
            (GazeStatus::Tracking, NoEstimate::Waiting),
        ] {
            assert_eq!(
                read(status, Newest::None).why_none(),
                Some(why),
                "{status:?}"
            );
        }
        assert_eq!(NoEstimate::NoFace.name(), "no face");
    }

    /// A source with only the two methods every source has.
    struct Fixed(Option<GazeEstimate>);

    impl GazeSource for Fixed {
        fn current(&self) -> Option<GazeEstimate> {
            self.0
        }

        fn status(&self) -> GazeStatus {
            GazeStatus::Tracking
        }
    }

    #[test]
    fn the_default_read_is_current_and_status() {
        let sure = estimate(900, 0.9);
        let r = Fixed(Some(sure)).read();
        assert_eq!(
            (r.newest, r.status),
            (Newest::Usable(sure), GazeStatus::Tracking)
        );
        let r = Fixed(None).read();
        assert_eq!(r.why_none(), Some(NoEstimate::Waiting));
        let some = Some(Fixed(Some(sure)));
        assert_eq!(some.current(), Some(sure));
        assert_eq!(some.read().estimate(), Some(sure));
    }
}
