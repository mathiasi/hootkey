// SPDX-License-Identifier: GPL-3.0-or-later
//! M4's classifier ("Picking the monitor"): each monitor's mean over its
//! calibration samples, one covariance pooled over all monitors with a
//! floor added to each feature's variance, and the nearest monitor by
//! Mahalanobis distance. The features are yaw and pitch on Windows (D-066)
//! and the hit on the Mac (D-m94gc): [`Feature`].

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::pose::{Angles, Vec3};

/// Yaw and pitch, degrees; or the hit, mm.
pub type Features = [f64; 2];
type Mat2 = [[f64; 2]; 2];

/// The floors, standard deviations in degrees: 1 for yaw, 5 for pitch
/// (D-067). Their squares are added to the pooled variances, so a
/// calibration in one posture can't lean on pitch, which posture moves
/// (prior art, 2). GazeSwitch's, as Spike N used them.
pub const FLOORS: Features = [1.0, 5.0];

/// The floors for the hit, mm: 11 across and 57 up or down, which is what
/// [`FLOORS`]' degrees are on the camera's plane from 650 mm away. Those of
/// the spikes' analysis (D-m94gc).
pub const HIT_FLOORS: Features = [11.0, 57.0];

/// What of a head's pose picks the monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Feature {
    /// Yaw and pitch, degrees (D-066).
    #[default]
    Angles,
    /// Where the nose's line meets the camera's plane, mm (D-m94gc). It
    /// takes the head's place too, so leaning aside counts.
    Hit,
}

impl Feature {
    /// The feature of a head at `position`, mm, turned by `angles`. None
    /// for the hit of a head that doesn't face the camera's plane.
    pub fn of(self, angles: Angles, position: Vec3) -> Option<Features> {
        match self {
            Self::Angles => Some([angles.yaw, angles.pitch]),
            Self::Hit => hit(angles, position),
        }
    }

    pub fn floors(self) -> Features {
        match self {
            Self::Angles => FLOORS,
            Self::Hit => HIT_FLOORS,
        }
    }
}

/// Where the line from `position` along the nose meets the camera's plane,
/// mm from the camera: x to the image's right, y down. None when the nose
/// points along that plane or away from it, within about 6° of it: there
/// the hit runs off to infinity.
fn hit(angles: Angles, position: Vec3) -> Option<Features> {
    let (yaw, pitch) = (angles.yaw.to_radians(), angles.pitch.to_radians());
    // The nose's direction, with z away from the camera.
    let nose = [
        yaw.sin() * pitch.cos(),
        -pitch.sin(),
        -yaw.cos() * pitch.cos(),
    ];
    if nose[2] > -0.1 {
        return None;
    }
    let far = -position[2] / nose[2];
    Some([position[0] + far * nose[0], position[1] + far * nose[1]])
}

/// A monitor, by its place in the calibration, and its distance from a
/// pose in Mahalanobis units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ranked {
    pub monitor: usize,
    pub distance: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Classifier {
    /// What the samples were, and what it must be asked with.
    feature: Feature,
    means: Vec<Features>,
    /// The pooled covariance before the floors, for logs and tuning.
    pooled: Mat2,
    /// The pooled covariance with the floors, inverted.
    inverse: Mat2,
}

#[derive(Debug, Error, PartialEq)]
pub enum FitError {
    #[error("a calibration needs 2 or more monitors; it has {0}")]
    TooFewMonitors(usize),
    #[error("monitor {0} has no samples to fit on")]
    NoSamples(usize),
    #[error("the floors must be finite and above 0")]
    Floors,
    #[error("the samples' covariance can't be inverted")]
    Singular,
}

impl Classifier {
    /// Fits on each monitor's yaw and pitch: [`Self::fit_on`] with
    /// [`Feature::Angles`].
    pub fn fit(samples: &[Vec<Features>], floors: Features) -> Result<Self, FitError> {
        Self::fit_on(Feature::Angles, samples, floors)
    }

    /// Fits on each monitor's samples of `feature`: `samples[i]` are monitor
    /// i's. A sample that isn't a pair of finite numbers is left out.
    pub fn fit_on(
        feature: Feature,
        samples: &[Vec<Features>],
        floors: Features,
    ) -> Result<Self, FitError> {
        if samples.len() < 2 {
            return Err(FitError::TooFewMonitors(samples.len()));
        }
        if !floors.iter().all(|f| f.is_finite() && *f > 0.0) {
            return Err(FitError::Floors);
        }
        let finite = |x: &&Features| x.iter().all(|v| v.is_finite());
        let mut means = Vec::with_capacity(samples.len());
        for (i, xs) in samples.iter().enumerate() {
            let n = xs.iter().filter(finite).count();
            if n == 0 {
                return Err(FitError::NoSamples(i));
            }
            let sum = xs
                .iter()
                .filter(finite)
                .fold([0.0; 2], |s, x| [s[0] + x[0], s[1] + x[1]]);
            means.push([sum[0] / n as f64, sum[1] / n as f64]);
        }
        let mut pooled = [[0.0; 2]; 2];
        let mut count = 0usize;
        for (xs, m) in samples.iter().zip(&means) {
            for x in xs.iter().filter(finite) {
                let d = [x[0] - m[0], x[1] - m[1]];
                for i in 0..2 {
                    for j in 0..2 {
                        pooled[i][j] += d[i] * d[j];
                    }
                }
                count += 1;
            }
        }
        let dof = count.saturating_sub(samples.len()).max(1) as f64;
        for row in &mut pooled {
            for v in row {
                *v /= dof;
            }
        }
        let mut floored = pooled;
        for k in 0..2 {
            floored[k][k] += floors[k] * floors[k];
        }
        let det = floored[0][0] * floored[1][1] - floored[0][1] * floored[1][0];
        if !(det.is_finite() && det > 0.0) {
            return Err(FitError::Singular);
        }
        let inverse = [
            [floored[1][1] / det, -floored[0][1] / det],
            [-floored[1][0] / det, floored[0][0] / det],
        ];
        if !inverse.iter().flatten().all(|v| v.is_finite()) {
            return Err(FitError::Singular);
        }
        Ok(Self {
            feature,
            means,
            pooled,
            inverse,
        })
    }

    /// What it was fitted on.
    pub fn feature(&self) -> Feature {
        self.feature
    }

    /// How many monitors it tells apart.
    pub fn monitors(&self) -> usize {
        self.means.len()
    }

    pub fn mean(&self, monitor: usize) -> Option<Features> {
        self.means.get(monitor).copied()
    }

    /// The covariance pooled over the monitors, before the floors.
    pub fn pooled(&self) -> [[f64; 2]; 2] {
        self.pooled
    }

    /// The Mahalanobis distance between two poses.
    pub fn distance(&self, a: Features, b: Features) -> f64 {
        let d = [a[0] - b[0], a[1] - b[1]];
        let s = d[0] * (self.inverse[0][0] * d[0] + self.inverse[0][1] * d[1])
            + d[1] * (self.inverse[1][0] * d[0] + self.inverse[1][1] * d[1]);
        // Round-off can take a true zero just below it; a NaN stays a NaN.
        if s < 0.0 { 0.0 } else { s.sqrt() }
    }

    /// The distance between two monitors' means.
    pub fn separation(&self, a: usize, b: usize) -> Option<f64> {
        Some(self.distance(self.mean(a)?, self.mean(b)?))
    }

    /// Every monitor with its distance from `x`, nearest first. Empty when
    /// `x` isn't a pair of finite numbers or the distances overflow: no
    /// estimate.
    pub fn rank(&self, x: Features) -> Vec<Ranked> {
        let mut ranked: Vec<Ranked> = self
            .means
            .iter()
            .enumerate()
            .map(|(monitor, m)| Ranked {
                monitor,
                distance: self.distance(x, *m),
            })
            .collect();
        if !ranked.iter().all(|r| r.distance.is_finite()) {
            return Vec::new();
        }
        ranked.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        ranked
    }

    pub fn nearest(&self, x: Features) -> Option<usize> {
        self.rank(x).first().map(|r| r.monitor)
    }
}

/// How sure the pick is, 0 to 1, from its distance and its nearest rival's
/// (D-067): the share the picked monitor would get of the two, if each
/// were a Gaussian with the pooled covariance and the same prior. 0.5 when
/// they are equally near; 0.88 at one mean with the other 2 units away.
pub fn confidence(picked: f64, rival: f64) -> f64 {
    let z = (rival * rival - picked * picked) / 2.0;
    1.0 / (1.0 + (-z).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facing(yaw: f64, pitch: f64) -> Angles {
        Angles {
            yaw,
            pitch,
            roll: 0.0,
        }
    }

    #[test]
    fn the_hit_is_where_the_nose_meets_the_cameras_plane() {
        let at = [10.0, 20.0, 600.0];
        let of = |yaw, pitch| Feature::Hit.of(facing(yaw, pitch), at);
        assert_eq!(of(0.0, 0.0), Some([10.0, 20.0]));
        let [x, y] = of(45.0, 0.0).unwrap();
        assert!((x - 610.0).abs() < 1e-9 && (y - 20.0).abs() < 1e-9);
        // The nose up: the hit goes up, and y points down.
        let [x, y] = of(0.0, 45.0).unwrap();
        assert!((x - 10.0).abs() < 1e-9 && (y + 580.0).abs() < 1e-9);
        // Leaning aside moves it, without any turn.
        let aside = Feature::Hit.of(facing(0.0, 0.0), [60.0, 20.0, 600.0]);
        assert_eq!(aside, Some([60.0, 20.0]));
    }

    #[test]
    fn a_head_turned_away_from_the_camera_has_no_hit() {
        let at = [10.0, 20.0, 600.0];
        for (yaw, pitch) in [(95.0, 0.0), (-86.0, 0.0), (0.0, 88.0), (180.0, 0.0)] {
            assert_eq!(Feature::Hit.of(facing(yaw, pitch), at), None, "{yaw}");
            let angles = Feature::Angles.of(facing(yaw, pitch), at);
            assert_eq!(angles, Some([yaw, pitch]));
        }
        assert!(Feature::Hit.of(facing(80.0, 0.0), at).is_some());
    }

    #[test]
    fn the_hits_floors_are_the_angles_ones_from_650_mm() {
        for (mm, deg) in HIT_FLOORS.iter().zip(FLOORS) {
            assert!((mm - 650.0 * deg.to_radians().tan()).abs() < 0.5, "{mm}");
        }
        assert_eq!(Feature::Angles.floors(), FLOORS);
        assert_eq!(Feature::Hit.floors(), HIT_FLOORS);
        assert_eq!(
            Classifier::fit(&three(), FLOORS).unwrap().feature(),
            Feature::Angles
        );
    }

    /// Three monitors in a row, 30° apart in yaw, with pitch moving more.
    fn three() -> Vec<Vec<Features>> {
        [-30.0, 0.0, 30.0]
            .iter()
            .map(|&yaw| {
                (0..20)
                    .map(|k| {
                        let k = f64::from(k);
                        [yaw + 2.0 * (k * 0.7).sin(), -5.0 + 4.0 * (k * 1.3).cos()]
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn nearest_by_mahalanobis_with_floors() {
        let c = Classifier::fit(&three(), FLOORS).unwrap();
        assert_eq!(c.monitors(), 3);
        assert_eq!(c.nearest([-25.0, 10.0]), Some(0));
        assert_eq!(c.nearest([3.0, -20.0]), Some(1));
        assert_eq!(c.nearest([40.0, 0.0]), Some(2));
        let r = c.rank([12.0, 0.0]);
        assert_eq!(r.iter().map(|r| r.monitor).collect::<Vec<_>>(), [1, 2, 0]);
        assert!(r.windows(2).all(|w| w[0].distance <= w[1].distance));
    }

    #[test]
    fn the_floors_widen_the_pooled_spread() {
        let c = Classifier::fit(&three(), FLOORS).unwrap();
        let p = c.pooled();
        // The samples' own variances: about 2 for yaw and 8 for pitch, deg².
        assert!(p[0][0] > 1.0 && p[0][0] < 4.0, "{p:?}");
        assert!(p[1][1] > 6.0 && p[1][1] < 12.0, "{p:?}");
        // 10° of pitch from a mean is nearer than without the floors.
        let without = Classifier::fit(&three(), [1e-6, 1e-6]).unwrap();
        let x = [0.0, 5.0];
        let m = c.mean(1).unwrap();
        assert!(c.distance(x, m) < without.distance(x, m));
        // A pitch-only change counts less than the same change in yaw.
        assert!(c.distance([0.0, 10.0], [0.0, 0.0]) < c.distance([10.0, 0.0], [0.0, 0.0]));
    }

    #[test]
    fn one_posture_cant_lean_on_pitch() {
        // Monitors 25° apart in yaw. In calibration, pitch was steady and
        // happened to differ by 3° between them. A slouch of 5° then mustn't
        // move the pick: yaw decides.
        let samples: Vec<Vec<Features>> = [(0.0, 0.0), (25.0, 3.0)]
            .iter()
            .map(|&(yaw, pitch)| {
                (0..15)
                    .map(|k| {
                        let k = f64::from(k);
                        [yaw + 0.5 * (k * 0.9).sin(), pitch + 0.1 * (k * 1.7).cos()]
                    })
                    .collect()
            })
            .collect();
        let c = Classifier::fit(&samples, FLOORS).unwrap();
        assert_eq!(c.nearest([2.0, 8.0]), Some(0));
        assert_eq!(c.nearest([23.0, -5.0]), Some(1));
        let bare = Classifier::fit(&samples, [1e-6, 1e-6]).unwrap();
        assert_eq!(
            bare.nearest([2.0, 8.0]),
            Some(1),
            "without floors, pitch would decide"
        );
    }

    #[test]
    fn bad_poses_give_no_ranking() {
        let c = Classifier::fit(&three(), FLOORS).unwrap();
        assert!(c.rank([f64::NAN, 0.0]).is_empty());
        assert!(c.rank([1e200, 0.0]).is_empty());
        assert_eq!(c.nearest([0.0, f64::INFINITY]), None);
    }

    #[test]
    fn fitting_needs_two_monitors_with_samples() {
        let mut s = three();
        assert_eq!(
            Classifier::fit(&s[..1], FLOORS),
            Err(FitError::TooFewMonitors(1))
        );
        assert_eq!(Classifier::fit(&s, [1.0, 0.0]), Err(FitError::Floors));
        s[2] = vec![[f64::NAN, 0.0]];
        assert_eq!(Classifier::fit(&s, FLOORS), Err(FitError::NoSamples(2)));
        // Floors so small that the inverse overflows.
        let one = [vec![[0.0, 0.0]], vec![[10.0, 0.0]]];
        assert_eq!(
            Classifier::fit(&one, [1e-160, 1.0]),
            Err(FitError::Singular)
        );
        // One sample each still fits: the floors alone are the spread.
        let one = Classifier::fit(&[vec![[0.0, 0.0]], vec![[10.0, 0.0]]], FLOORS).unwrap();
        assert!((one.separation(0, 1).unwrap() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn confidence_is_half_when_equally_near() {
        assert!((confidence(1.0, 1.0) - 0.5).abs() < 1e-12);
        assert!((confidence(0.0, 2.0) - 0.880_797).abs() < 1e-6);
        assert!(confidence(1.5, 1.0) < 0.5);
        assert!(confidence(0.0, 10.0) > 0.999_999);
    }
}
