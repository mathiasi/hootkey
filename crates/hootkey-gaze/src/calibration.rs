// SPDX-License-Identifier: GPL-3.0-or-later
//! The calibration (M4, "Calibration"): a dot at each monitor's centre and
//! its left and right edges, the head's samples at each, the classifier
//! fitted on them, the report at the end, and the file that keeps them.
//!
//! The file is JSON, numbers only (D-067): the camera's ID, each monitor's
//! stable device ID and rectangle, and each point's samples of angles and
//! position. No images, no landmarks. It holds no fitted model: the
//! classifier is fitted again from the samples at each load, so new floors
//! apply to old calibrations. A file of another version is refused and the
//! user calibrates again; it isn't converted (prior art, 6). A change to
//! how poses are computed, such as the face shape or the camera's assumed
//! field of view, is a new version. Where the face's points came from is in
//! the file ([`FacePoints`]): Windows and the Mac read them differently, and
//! a calibration on one's points can't be used with the other's.
//!
//! The file is written whole or not at all ([`Calibration::save`]), and
//! checked against today's camera and monitors
//! ([`Calibration::check_setup`]), so the app can ask for a new calibration
//! when either changes.

#![forbid(unsafe_code)]

use std::io;
use std::path::Path;

use hootkey_core::Monitor;
use hootkey_core::whole_file::{self, Flush};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::classify::{Classifier, Feature, Features, FitError};
use crate::pose::{Angles, Pose};

/// The file format's version.
pub const VERSION: u32 = 1;

/// Where the points on the face come from, which also settles what of the
/// pose picks the monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FacePoints {
    /// Windows' face model, facemap_3dmm (D-066). A file that doesn't say
    /// is one of these, and one of these doesn't say, so Windows' files are
    /// as they were before the Mac had gaze.
    #[default]
    #[serde(rename = "3dmm")]
    Facemap,
    /// Apple's Vision, on the Mac (D-m94gc).
    #[serde(rename = "vision")]
    Vision,
}

impl FacePoints {
    /// What picks the monitor: yaw and pitch on Windows (D-066), the hit on
    /// the Mac (D-m94gc).
    pub fn feature(self) -> Feature {
        match self {
            Self::Facemap => Feature::Angles,
            Self::Vision => Feature::Hit,
        }
    }

    fn unsaid(&self) -> bool {
        *self == Self::default()
    }
}

/// A dot of the calibration on a monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointKind {
    Centre,
    Left,
    Right,
}

impl PointKind {
    /// In the order M4 shows them on each monitor.
    pub const ALL: [Self; 3] = [Self::Centre, Self::Left, Self::Right];

    /// Where the dot sits, as fractions of the monitor's width and height
    /// from its top-left corner. The edges at 6% and 94%, as Spike N had
    /// them.
    pub fn fraction(self) -> (f64, f64) {
        match self {
            Self::Centre => (0.5, 0.5),
            Self::Left => (0.06, 0.5),
            Self::Right => (0.94, 0.5),
        }
    }
}

/// A monitor as calibrated.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CalibratedMonitor {
    /// The monitor's stable device ID: display numbers don't outlive a
    /// change of display configuration, and the calibration must.
    pub device: String,
    /// Its place in the desktop's coordinates (pixels on Windows, points on
    /// the Mac), and its size in pixels.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A monitor as a calibration records it (D-067): its stable device ID, its
/// place in the desktop's coordinates and its size in pixels, which on the
/// Mac are two different units. Calibrating and checking a calibration both
/// make them here, so they match.
pub fn calibrated_monitor(device: String, m: &Monitor) -> CalibratedMonitor {
    CalibratedMonitor {
        device,
        x: m.origin.x.round() as i32,
        y: m.origin.y.round() as i32,
        width: m.size_px.0,
        height: m.size_px.1,
    }
}

/// Every monitor as a calibration records it, with `device` giving each
/// one's device ID; None if any has none, as a monitor without one could be
/// one the calibration never saw (D-068).
pub fn calibrated_monitors(
    monitors: &[Monitor],
    mut device: impl FnMut(&Monitor) -> Option<String>,
) -> Option<Vec<CalibratedMonitor>> {
    monitors
        .iter()
        .map(|m| Some(calibrated_monitor(device(m)?, m)))
        .collect()
}

/// The head at one frame of the calibration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadSample {
    /// Since the calibration started.
    pub t_ms: u32,
    /// Degrees, as [`crate::Angles`].
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
    /// The nose tip in the camera's frame, mm. With the angles it gives the
    /// hit (D-m94gc); on Windows it is kept for tuning only (D-066).
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl HeadSample {
    pub fn new(t_ms: u32, pose: &Pose) -> Self {
        let a = pose.angles();
        let [x, y, z] = pose.position;
        Self {
            t_ms,
            yaw: a.yaw,
            pitch: a.pitch,
            roll: a.roll,
            x,
            y,
            z,
        }
    }

    /// None for the hit of a head that doesn't face the camera's plane.
    pub fn features(&self, feature: Feature) -> Option<Features> {
        let angles = Angles {
            yaw: self.yaw,
            pitch: self.pitch,
            roll: self.roll,
        };
        feature.of(angles, [self.x, self.y, self.z])
    }

    fn is_finite(&self) -> bool {
        [self.yaw, self.pitch, self.roll, self.x, self.y, self.z]
            .iter()
            .all(|v| v.is_finite())
    }
}

/// One dot's sampling window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalibrationPoint {
    /// The monitor, by its place in [`Calibration::monitors`].
    pub monitor: usize,
    pub at: PointKind,
    /// Frames read while sampling, with a face or without.
    pub frames: u32,
    /// The frames that gave a pose.
    pub samples: Vec<HeadSample>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    /// When it was made, ms since the Unix epoch.
    pub made_unix_ms: u64,
    /// The camera's device ID: a moved or other camera needs a new
    /// calibration.
    pub camera: String,
    #[serde(default, skip_serializing_if = "FacePoints::unsaid")]
    pub face_points: FacePoints,
    pub monitors: Vec<CalibratedMonitor>,
    pub points: Vec<CalibrationPoint>,
}

#[derive(Debug, Error)]
pub enum FileError {
    #[error("the calibration file isn't valid JSON for its version: {0}")]
    Json(#[from] serde_json::Error),
    #[error(
        "the calibration file is version {found}, and this Hootkey reads version {VERSION}: calibrate again"
    )]
    Version { found: u32 },
    #[error("the calibration file is inconsistent: {0}")]
    Invalid(&'static str),
    #[error("the calibration file can't be read or written: {0}")]
    Io(#[from] io::Error),
}

/// What changed since a calibration was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    /// The camera gaze would read isn't the one it was made with.
    Camera,
    /// The camera it was made with isn't plugged in, but another that
    /// Hootkey would pick for a new calibration is: only on Windows, with
    /// `camera = "auto"` (D-rfmhg).
    CameraGone,
    /// A monitor was added, taken away or moved, or is another one.
    Monitors,
}

/// A calibration file against today's camera and monitors. The app tells
/// a missing or unusable file apart from [`Calibration::load`]'s answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    /// There is no file: nothing was calibrated, so there is nothing to
    /// ask for again.
    Missing,
    Fits,
    /// Made for another camera or other monitors: calibrate again.
    Changed(Change),
    /// The file can't be read or used, and why: calibrate again.
    Unusable(String),
    /// The monitors fit, but the cameras couldn't be listed, and why: the
    /// camera wasn't checked, and nothing is asked.
    Unchecked(String),
}

#[derive(Serialize)]
struct Versioned<'a> {
    version: u32,
    #[serde(flatten)]
    calibration: &'a Calibration,
}

#[derive(Deserialize)]
struct Owned {
    #[serde(flatten)]
    calibration: Calibration,
}

#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    version: u32,
}

impl Calibration {
    /// The classifier, with its feature's floors.
    pub fn fit(&self) -> Result<Classifier, FitError> {
        self.fit_with(self.face_points.feature().floors())
    }

    /// The classifier: each monitor's samples over all its points. A sample
    /// without the feature is left out.
    pub fn fit_with(&self, floors: Features) -> Result<Classifier, FitError> {
        let feature = self.face_points.feature();
        let mut per_monitor: Vec<Vec<Features>> = vec![Vec::new(); self.monitors.len()];
        for p in &self.points {
            if let Some(v) = per_monitor.get_mut(p.monitor) {
                v.extend(p.samples.iter().filter_map(|s| s.features(feature)));
            }
        }
        Classifier::fit_on(feature, &per_monitor, floors)
    }

    /// M4's report, for `classifier` fitted on this calibration.
    pub fn report(&self, classifier: &Classifier) -> Report {
        let n = classifier.monitors();
        let pick = |s: &HeadSample| classifier.nearest(s.features(classifier.feature())?);
        let closest = (0..n)
            .flat_map(|a| (a + 1..n).map(move |b| (a, b)))
            .filter_map(|(a, b)| {
                Some(Separation {
                    a,
                    b,
                    distance: classifier.separation(a, b)?,
                })
            })
            .filter(|s| !s.distance.is_nan())
            .min_by(|x, y| x.distance.total_cmp(&y.distance));
        let points = self
            .points
            .iter()
            .map(|p| PointReport {
                monitor: p.monitor,
                at: p.at,
                frames: p.frames,
                found: u32::try_from(p.samples.len()).unwrap_or(u32::MAX),
                right: u32::try_from(
                    p.samples
                        .iter()
                        .filter(|s| pick(s) == Some(p.monitor))
                        .count(),
                )
                .unwrap_or(u32::MAX),
            })
            .collect();
        Report { closest, points }
    }

    /// Whether this calibration is for this camera and these monitors, in
    /// any order. If not, gaze gives no estimate until the user calibrates
    /// again.
    pub fn same_setup(&self, camera: &str, monitors: &[CalibratedMonitor]) -> bool {
        // Sorted copies, so a monitor given twice can't stand in for one
        // that is missing.
        let sorted = |m: &[CalibratedMonitor]| {
            let mut v = m.to_vec();
            v.sort();
            v
        };
        self.camera == camera && sorted(&self.monitors) == sorted(monitors)
    }

    /// Whether this calibration is for this camera and these monitors, and
    /// if not, what changed. With `camera` None, when the camera isn't
    /// plugged in, only the monitors are compared. One that fits them but
    /// can't fit a classifier, such as one without samples, is unusable:
    /// the gaze thread would refuse it.
    pub fn check_setup(&self, camera: Option<&str>, monitors: &[CalibratedMonitor]) -> Check {
        if !self.same_setup(&self.camera, monitors) {
            Check::Changed(Change::Monitors)
        } else if camera.is_some_and(|c| c != self.camera) {
            Check::Changed(Change::Camera)
        } else if let Err(e) = self.fit() {
            Check::Unusable(e.to_string())
        } else {
            Check::Fits
        }
    }

    /// The file at `path`: None if there is none.
    pub fn load(path: &Path) -> Result<Option<Self>, FileError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the file at `path`, and its folder if need be: whole or not at
    /// all ([`whole_file`]), so the gaze thread never reads half a file, and
    /// two Hootkeys sharing the folder, from two Windows sessions of one
    /// user, each save only the calibration they checked.
    ///
    /// The samples go nowhere else: no staging file of a save that failed
    /// stays, and one left by a Hootkey stopped mid-save is removed by the
    /// next save, once it is a minute old.
    pub fn save(&self, path: &Path) -> Result<(), FileError> {
        let text = self.to_json()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Ok(whole_file::write(path, text.as_bytes(), Flush::Later)?)
    }

    /// The file's text, pretty-printed JSON.
    pub fn to_json(&self) -> Result<String, FileError> {
        self.check()?;
        Ok(serde_json::to_string_pretty(&Versioned {
            version: VERSION,
            calibration: self,
        })?)
    }

    /// Reads a file's text: [`FileError::Version`] for another version.
    pub fn from_json(text: &str) -> Result<Self, FileError> {
        let Probe { version } = serde_json::from_str(text)?;
        if version != VERSION {
            return Err(FileError::Version { found: version });
        }
        let Owned { calibration } = serde_json::from_str(text)?;
        calibration.check()?;
        Ok(calibration)
    }

    fn check(&self) -> Result<(), FileError> {
        if self.camera.is_empty() {
            return Err(FileError::Invalid("no camera ID"));
        }
        if self.monitors.len() < 2 {
            return Err(FileError::Invalid("fewer than 2 monitors"));
        }
        for (i, m) in self.monitors.iter().enumerate() {
            if m.device.is_empty() {
                return Err(FileError::Invalid("a monitor has no device ID"));
            }
            if self.monitors[..i].iter().any(|o| o.device == m.device) {
                return Err(FileError::Invalid("two monitors have the same device ID"));
            }
        }
        for p in &self.points {
            if p.monitor >= self.monitors.len() {
                return Err(FileError::Invalid(
                    "a point is on a monitor that isn't listed",
                ));
            }
            if p.samples.len() > p.frames as usize {
                return Err(FileError::Invalid("a point has more samples than frames"));
            }
            if !p.samples.iter().all(HeadSample::is_finite) {
                return Err(FileError::Invalid(
                    "a sample has a value that isn't a finite number",
                ));
            }
        }
        Ok(())
    }
}

/// What M4's report shows when calibration ends.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The two monitors whose means are closest, of any two: not only
    /// neighbours, as M4 put it, so it can name two monitors that don't sit
    /// side by side. None if the classifier has fewer than 2 monitors.
    pub closest: Option<Separation>,
    /// Each point, in the calibration's order.
    pub points: Vec<PointReport>,
}

/// Two monitors' means, and the Mahalanobis distance between them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Separation {
    pub a: usize,
    pub b: usize,
    pub distance: f64,
}

/// GazeSwitch's words for a separation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// 3 or more.
    Plenty,
    /// 2 or more.
    Enough,
    /// Under 2: may be unreliable.
    Unreliable,
}

impl Separation {
    pub fn verdict(&self) -> Verdict {
        if self.distance >= 3.0 {
            Verdict::Plenty
        } else if self.distance >= 2.0 {
            Verdict::Enough
        } else {
            Verdict::Unreliable
        }
    }
}

/// One point of the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointReport {
    pub monitor: usize,
    pub at: PointKind,
    /// Frames read while sampling.
    pub frames: u32,
    /// Of those, frames with a face and a pose.
    pub found: u32,
    /// Of those, samples the classifier puts on this point's monitor.
    pub right: u32,
}

impl PointReport {
    /// The share of the point's samples put on its own monitor; None
    /// without samples.
    pub fn right_share(&self) -> Option<f64> {
        (self.found > 0).then(|| f64::from(self.right) / f64::from(self.found))
    }

    /// The face was found in fewer than 4 of 10 frames, or no frame was
    /// read: the head was likely turned too far for the camera.
    pub fn weak(&self) -> bool {
        u64::from(self.found) * 10 < u64::from(self.frames) * 4 || self.frames == 0
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use hootkey_core::whole_file::ABANDONED;

    use super::*;
    use crate::{FLOORS, HIT_FLOORS};

    fn monitor(device: &str, x: i32) -> CalibratedMonitor {
        CalibratedMonitor {
            device: device.into(),
            x,
            y: 0,
            width: 2560,
            height: 1440,
        }
    }

    /// Samples around `yaw` and `pitch`, with a little deterministic jitter.
    fn samples(t0: u32, n: usize, yaw: f64, pitch: f64) -> Vec<HeadSample> {
        (0..n)
            .map(|k| {
                let j = (k as f64 * 1.7).sin();
                let pose = Pose::new(
                    Angles {
                        yaw: yaw + 1.5 * j,
                        pitch: pitch - 0.8 * j,
                        roll: 1.0,
                    },
                    [10.0, -20.0, 650.0],
                );
                HeadSample::new(t0 + 200 * k as u32, &pose)
            })
            .collect()
    }

    /// Three monitors in a row; the left one's right edge is where the head
    /// stopped short, close to the middle's left edge.
    fn calibration() -> Calibration {
        let monitors = vec![
            monitor("laptop", -2560),
            monitor("middle", 0),
            monitor("right", 2560),
        ];
        let mut points = Vec::new();
        let yaws = [[25.0, 32.0, 4.0], [0.0, 6.0, -6.0], [-30.0, -22.0, -36.0]];
        let mut t = 0;
        for (m, row) in yaws.iter().enumerate() {
            for (k, at) in PointKind::ALL.into_iter().enumerate() {
                points.push(CalibrationPoint {
                    monitor: m,
                    at,
                    frames: 8,
                    samples: samples(t, 8, row[k], if m == 0 { -4.0 } else { 0.0 }),
                });
                t += 3000;
            }
        }
        Calibration {
            made_unix_ms: 1_796_990_000_000,
            camera: "usb#vid_046d&pid_082d".into(),
            face_points: FacePoints::Facemap,
            monitors,
            points,
        }
    }

    /// A calibration on the Mac: the head keeps turning the same way, and
    /// moves aside for the second monitor. Only the hit tells them apart.
    fn leaning() -> Calibration {
        let points = [0.0, 300.0]
            .iter()
            .enumerate()
            .map(|(monitor, &x)| CalibrationPoint {
                monitor,
                at: PointKind::Centre,
                frames: 8,
                samples: samples(0, 8, 0.0, 0.0)
                    .into_iter()
                    .map(|s| HeadSample { x, ..s })
                    .collect(),
            })
            .collect();
        Calibration {
            face_points: FacePoints::Vision,
            monitors: vec![monitor("main", 0), monitor("side", 2560)],
            points,
            ..calibration()
        }
    }

    #[test]
    fn the_face_points_settle_what_picks_the_monitor() {
        let cal = calibration();
        let c = cal.fit().unwrap();
        assert_eq!(c.feature(), Feature::Angles);
        assert_eq!(c, cal.fit_with(FLOORS).unwrap());

        let cal = leaning();
        let c = cal.fit().unwrap();
        assert_eq!(c.feature(), Feature::Hit);
        assert_eq!(c, cal.fit_with(HIT_FLOORS).unwrap());
        let m = c.mean(1).unwrap();
        assert!((m[0] - 300.0).abs() < 5.0, "{m:?}");
        // The report reads the samples by the hit too.
        let r = cal.report(&c);
        assert!(r.points.iter().all(|p| p.right == 8), "{:?}", r.points);
        assert!(r.closest.unwrap().distance > 10.0);

        // Read as Windows' points, the same samples are one heap of angles.
        let angles = Calibration {
            face_points: FacePoints::Facemap,
            ..cal
        };
        let c = angles.fit().unwrap();
        assert!(c.separation(0, 1).unwrap() < 0.1);
    }

    #[test]
    fn a_sample_without_a_hit_is_left_out_of_the_fit() {
        let mut cal = leaning();
        let fitted = cal.fit().unwrap();
        let p = &mut cal.points[1];
        p.frames = 9;
        let away = HeadSample {
            yaw: 120.0,
            ..p.samples[0]
        };
        p.samples.push(away);
        let c = cal.fit().unwrap();
        assert_eq!(c, fitted);
        // The face was found there, but on no monitor.
        let p = cal.report(&c).points[1];
        assert_eq!((p.frames, p.found, p.right), (9, 9, 8));
        // Nothing but such samples is nothing to fit.
        for s in &mut cal.points[1].samples {
            s.yaw = 120.0;
        }
        assert_eq!(cal.fit(), Err(FitError::NoSamples(1)));
    }

    #[test]
    fn the_file_says_where_the_face_points_came_from() {
        // Windows' files stay as they were.
        let text = calibration().to_json().unwrap();
        assert!(!text.contains("face_points"));
        let back = Calibration::from_json(&text).unwrap();
        assert_eq!(back.face_points, FacePoints::Facemap);

        let text = leaning().to_json().unwrap();
        assert!(text.contains(r#""face_points": "vision""#), "{text}");
        let back = Calibration::from_json(&text).unwrap();
        assert_eq!(back.face_points, FacePoints::Vision);

        let said = text.replace("vision", "3dmm");
        let back = Calibration::from_json(&said).unwrap();
        assert_eq!(back.face_points, FacePoints::Facemap);
        // Points this Hootkey doesn't know can't be used.
        let other = text.replace("vision", "other");
        assert!(matches!(
            Calibration::from_json(&other),
            Err(FileError::Json(_))
        ));
    }

    #[test]
    fn the_fit_pools_each_monitors_points() {
        let cal = calibration();
        let c = cal.fit().unwrap();
        assert_eq!(c.monitors(), 3);
        let m = c.mean(0).unwrap();
        assert!((m[0] - (25.0 + 32.0 + 4.0) / 3.0).abs() < 0.5, "{m:?}");
        assert!((m[1] + 4.0).abs() < 0.5, "{m:?}");
        assert_eq!(c.nearest([-28.0, 0.0]), Some(2));
    }

    #[test]
    fn a_monitor_without_samples_cant_be_fitted() {
        let mut cal = calibration();
        for p in cal.points.iter_mut().filter(|p| p.monitor == 2) {
            p.samples.clear();
        }
        assert_eq!(cal.fit(), Err(FitError::NoSamples(2)));
    }

    #[test]
    fn the_report_finds_the_closest_pair_and_the_misses() {
        let cal = calibration();
        let c = cal.fit().unwrap();
        let r = cal.report(&c);
        let s = r.closest.unwrap();
        // The laptop and the middle monitor: their means are 20.3° apart in
        // yaw, the middle and the right 29.3°.
        assert_eq!((s.a, s.b), (0, 1));
        assert!((s.distance - c.separation(0, 1).unwrap()).abs() < 1e-12);
        assert!(s.distance < c.separation(1, 2).unwrap());
        assert_eq!(r.points.len(), 9);
        // The middle monitor's centre is all right; the laptop's right edge,
        // at 4° of yaw, is nearer the middle monitor's mean.
        let point = |m: usize, at: PointKind| {
            *r.points
                .iter()
                .find(|p| p.monitor == m && p.at == at)
                .unwrap()
        };
        assert_eq!(point(1, PointKind::Centre).right_share(), Some(1.0));
        assert!(point(0, PointKind::Right).right_share().unwrap() < 0.5);
        assert!(r.points.iter().all(|p| p.found == 8 && !p.weak()));
    }

    #[test]
    fn verdicts_follow_gazeswitchs_words() {
        let s = |distance| Separation {
            a: 0,
            b: 1,
            distance,
        };
        assert_eq!(s(3.0).verdict(), Verdict::Plenty);
        assert_eq!(s(2.99).verdict(), Verdict::Enough);
        assert_eq!(s(2.0).verdict(), Verdict::Enough);
        assert_eq!(s(1.99).verdict(), Verdict::Unreliable);
    }

    #[test]
    fn a_point_with_the_face_in_under_4_of_10_frames_is_weak() {
        let p = |frames, found| PointReport {
            monitor: 0,
            at: PointKind::Left,
            frames,
            found,
            right: 0,
        };
        assert!(!p(10, 4).weak());
        assert!(p(10, 3).weak());
        assert!(!p(8, 4).weak());
        assert!(p(8, 3).weak());
        assert!(p(0, 0).weak());
        assert_eq!(p(10, 0).right_share(), None);
    }

    #[test]
    fn the_file_round_trips() {
        let cal = calibration();
        let text = cal.to_json().unwrap();
        assert!(text.starts_with("{\n  \"version\": 1,"), "{}", &text[..40]);
        assert!(text.contains("\"at\": \"centre\""));
        // serde_json may read a float back a unit in the last place off.
        let back = Calibration::from_json(&text).unwrap();
        let strip = |c: &Calibration| {
            let mut c = c.clone();
            c.points.iter_mut().for_each(|p| p.samples.clear());
            c
        };
        assert_eq!(strip(&back), strip(&cal));
        assert_eq!(back.points.len(), cal.points.len());
        for (a, b) in back.points.iter().zip(&cal.points) {
            assert_eq!(a.samples.len(), b.samples.len());
        }
        let pairs = back
            .points
            .iter()
            .zip(&cal.points)
            .flat_map(|(a, b)| a.samples.iter().zip(&b.samples));
        for (a, b) in pairs {
            assert_eq!(a.t_ms, b.t_ms);
            let (a, b) = (
                [a.yaw, a.pitch, a.roll, a.x, a.y, a.z],
                [b.yaw, b.pitch, b.roll, b.x, b.y, b.z],
            );
            assert!(
                a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-9),
                "{a:?} {b:?}"
            );
        }
    }

    #[test]
    fn version_1_reads_as_documented() {
        let text = r#"{
          "version": 1,
          "made_unix_ms": 1796990000000,
          "camera": "cam",
          "monitors": [
            {"device": "a", "x": -2560, "y": 160, "width": 2560, "height": 1600},
            {"device": "b", "x": 0, "y": 0, "width": 2560, "height": 1440}
          ],
          "points": [
            {"monitor": 1, "at": "left", "frames": 8, "samples": [
              {"t_ms": 1500, "yaw": 6.5, "pitch": -1.0, "roll": 0.5, "x": 12.0, "y": -30.0, "z": 655.0}
            ]}
          ]
        }"#;
        let cal = Calibration::from_json(text).unwrap();
        assert_eq!(cal.monitors[0].y, 160);
        assert_eq!(cal.points[0].at, PointKind::Left);
        assert_eq!(cal.points[0].samples[0].z, 655.0);
    }

    #[test]
    fn another_version_is_refused() {
        let text = calibration()
            .to_json()
            .unwrap()
            .replacen("\"version\": 1", "\"version\": 2", 1);
        assert!(matches!(
            Calibration::from_json(&text),
            Err(FileError::Version { found: 2 })
        ));
        assert!(matches!(
            Calibration::from_json(r#"{"camera": "cam"}"#),
            Err(FileError::Version { found: 0 })
        ));
        assert!(matches!(
            Calibration::from_json("not json"),
            Err(FileError::Json(_))
        ));
        assert!(matches!(
            Calibration::from_json(r#"{"version": 1, "camera": "cam"}"#),
            Err(FileError::Json(_))
        ));
    }

    #[test]
    fn inconsistent_calibrations_are_refused() {
        let invalid = |f: &dyn Fn(&mut Calibration)| {
            let mut cal = calibration();
            f(&mut cal);
            matches!(cal.to_json(), Err(FileError::Invalid(_)))
        };
        assert!(invalid(&|c| c.camera.clear()));
        assert!(invalid(&|c| c.monitors.truncate(1)));
        assert!(invalid(&|c| c.monitors[1].device = "laptop".into()));
        assert!(invalid(&|c| c.points[0].monitor = 3));
        assert!(invalid(&|c| c.points[0].frames = 7));
        assert!(invalid(&|c| c.points[0].samples[0].yaw = f64::NAN));
        // A file edited by hand is checked the same way.
        let text = calibration()
            .to_json()
            .unwrap()
            .replacen("\"monitor\": 0", "\"monitor\": 9", 1);
        assert!(matches!(
            Calibration::from_json(&text),
            Err(FileError::Invalid(_))
        ));
    }

    #[test]
    fn the_setup_must_match_in_any_order() {
        let cal = calibration();
        let mut now = cal.monitors.clone();
        now.reverse();
        assert!(cal.same_setup("usb#vid_046d&pid_082d", &now));
        assert!(!cal.same_setup("another camera", &now));
        now[0].x += 100;
        assert!(!cal.same_setup("usb#vid_046d&pid_082d", &now));
        assert!(!cal.same_setup("usb#vid_046d&pid_082d", &cal.monitors[..2]));
        // As many monitors, but one twice and one missing.
        let twice = vec![
            cal.monitors[0].clone(),
            cal.monitors[0].clone(),
            cal.monitors[1].clone(),
        ];
        assert!(!cal.same_setup("usb#vid_046d&pid_082d", &twice));
    }

    #[test]
    fn a_check_says_what_changed() {
        let cal = calibration();
        let cam = Some("usb#vid_046d&pid_082d");
        let mut now = cal.monitors.clone();
        now.rotate_left(1);
        assert_eq!(cal.check_setup(cam, &now), Check::Fits);
        // The camera isn't plugged in: the monitors alone decide.
        assert_eq!(cal.check_setup(None, &now), Check::Fits);
        assert_eq!(
            cal.check_setup(Some("another"), &now),
            Check::Changed(Change::Camera)
        );
        now[0].y = 200;
        assert_eq!(cal.check_setup(cam, &now), Check::Changed(Change::Monitors));
        assert_eq!(
            cal.check_setup(Some("another"), &now[..2]),
            Check::Changed(Change::Monitors)
        );
        // It fits the setup, but nothing can be trained on it.
        let mut empty = calibration();
        empty.points.clear();
        assert!(matches!(
            empty.check_setup(cam, &empty.monitors),
            Check::Unusable(_)
        ));
        assert_eq!(
            empty.check_setup(Some("another"), &empty.monitors),
            Check::Changed(Change::Camera),
            "a changed setup comes first"
        );
    }

    /// A folder of the test's own, removed when it ends.
    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("hootkey-calibration-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_saved_file_loads_and_replaces_the_old_one() {
        let dir = Dir::new("save");
        let path = dir.0.join("Hootkey").join("gaze.json");
        assert!(matches!(Calibration::load(&path), Ok(None)));

        let mut cal = calibration();
        cal.save(&path).unwrap();
        cal.made_unix_ms += 1;
        cal.save(&path).unwrap();
        let back = Calibration::load(&path).unwrap().unwrap();
        assert_eq!(back.made_unix_ms, cal.made_unix_ms);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1,
            "no part file left"
        );

        std::fs::write(&path, "{").unwrap();
        assert!(matches!(Calibration::load(&path), Err(FileError::Json(_))));
        // An inconsistent calibration isn't written.
        cal.camera.clear();
        assert!(matches!(cal.save(&path), Err(FileError::Invalid(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    }

    #[test]
    fn each_save_stages_in_a_file_of_its_own() {
        let dir = Dir::new("save-staging");
        let path = dir.0.join("gaze.json");
        // Another Hootkey's save, staged and not yet renamed, isn't touched.
        let theirs = dir.0.join("gaze.json.4-0.part");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(&theirs, "theirs").unwrap();
        // One left by a Hootkey stopped mid-save is removed; other files
        // aren't, however old.
        let old = |name: &str| {
            let p = dir.0.join(name);
            std::fs::write(&p, "old").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(SystemTime::now() - ABANDONED * 2)
                .unwrap();
            p
        };
        let abandoned = old("gaze.json.7-3.part");
        let others = [old("gaze.json.notes.part"), old("gaze.json.7-.part")];
        let cal = calibration();
        cal.save(&path).unwrap();
        let back = Calibration::load(&path).unwrap().unwrap();
        assert_eq!(
            (back.made_unix_ms, back.camera),
            (cal.made_unix_ms, cal.camera)
        );
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "theirs");
        assert!(!abandoned.exists());
        assert!(others.iter().all(|p| p.exists()));
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 4);
    }

    #[test]
    fn a_calibrated_monitor_is_its_device_and_rectangle() {
        let m = Monitor {
            id: hootkey_core::MonitorId(5),
            name: r"\\.\DISPLAY5".into(),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: hootkey_core::GlobalPoint::new(2560.4, -0.4),
            px_per_global: 1.0,
            primary: false,
        };
        assert_eq!(
            calibrated_monitor("d".into(), &m),
            CalibratedMonitor {
                device: "d".into(),
                x: 2560,
                y: 0,
                width: 2560,
                height: 1440
            }
        );
    }

    #[test]
    fn a_monitor_without_a_device_id_leaves_none() {
        let m = |id: u32, x: f64| Monitor {
            id: hootkey_core::MonitorId(id),
            name: format!(r"\\.\DISPLAY{id}"),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: hootkey_core::GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary: x == 0.0,
        };
        let ms = [m(6, 0.0), m(5, 2560.0), m(7, 5120.0)];
        let all = calibrated_monitors(&ms, |m| Some(format!("dev-{}", m.id.0))).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].device, "dev-5");
        // The two it knows match a calibration of those two, but the third
        // could be any monitor: no list at all.
        assert_eq!(
            calibrated_monitors(&ms, |m| (m.id.0 != 7).then(|| format!("dev-{}", m.id.0))),
            None
        );
    }

    #[test]
    fn the_dots_sit_at_the_centre_and_edges() {
        assert_eq!(PointKind::Centre.fraction(), (0.5, 0.5));
        assert!(PointKind::Left.fraction().0 < 0.1 && PointKind::Right.fraction().0 > 0.9);
    }
}
