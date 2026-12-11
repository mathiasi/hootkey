// SPDX-License-Identifier: GPL-3.0-or-later
//! The face as Qualcomm's facemap_3dmm gives it (D-066): 68 landmarks in
//! the usual 300-W order, where 30 is the nose tip, 36 to 41 the person's
//! right eye (on the image's left) and 42 to 47 the left eye. This file
//! turns them into a head pose: M4's plausibility check, then our PnP on 10
//! of them against a 3D face shape.

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::pose::{self, Camera, Pose, Vec3};

/// Landmarks per face.
pub const LANDMARKS: usize = 68;

/// The landmarks the pose uses (D-066): the eyes' outer and inner corners,
/// the nose tip, the mouth's corners, the chin, the nose's root and its
/// base. Not the jaw's outline, which slides round the face as it turns.
pub const POSE_LANDMARKS: [usize; 10] = [36, 39, 42, 45, 30, 48, 54, 8, 27, 33];

const NOSE_TIP: usize = 30;
/// The nose tip's place in [`POSE_LANDMARKS`].
const NOSE_TIP_POINT: usize = 4;
const RIGHT_EYE: std::ops::Range<usize> = 36..42;
const LEFT_EYE: std::ops::Range<usize> = 42..48;

/// The face's box in the frame, pixels: where the landmark model looked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaceBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The 3D points the pose is solved against, in the pose's axes (see
/// [`crate::pose`]), mm, with the nose tip at the origin, in
/// [`POSE_LANDMARKS`]' order.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceShape {
    points: [Vec3; POSE_LANDMARKS.len()],
}

#[derive(Debug, Error, PartialEq)]
pub enum ShapeError {
    #[error("a mean face has {want} values, 68 points of x, y and z; this has {0}", want = 3 * LANDMARKS)]
    Length(usize),
    #[error("the face shape has a value that isn't a finite number")]
    NotFinite,
}

impl FaceShape {
    /// Spike N's generic face, from rough anthropometric sizes (D-067):
    /// D-066's numbers came from it. Replayed on Spike N's passes, it put
    /// 3.0 points more frames on the right monitor across passes than the
    /// 3DMM's own mean face, 86.9% against 83.9%.
    pub const GENERIC: Self = Self {
        points: [
            [-45.0, -37.0, 34.0],
            [-16.0, -38.0, 27.0],
            [16.0, -38.0, 27.0],
            [45.0, -37.0, 34.0],
            [0.0, 0.0, 0.0],
            [-25.0, 31.0, 27.0],
            [25.0, 31.0, 27.0],
            [0.0, 70.0, 22.0],
            [0.0, -48.0, 21.0],
            [0.0, 15.0, 15.0],
        ],
    };

    /// From the 3DMM's mean face, as `meanFace.npy` holds it: 68 points of
    /// x, y and z, 204 values, in mm, with x to the image's right, y up and
    /// z out of the face towards the camera. It is turned into the pose's
    /// axes and moved so the nose tip is the origin: the pose's position is
    /// then the nose tip's. Not the default: see [`FaceShape::GENERIC`].
    pub fn from_3dmm_mean(values: &[f32]) -> Result<Self, ShapeError> {
        if values.len() != 3 * LANDMARKS {
            return Err(ShapeError::Length(values.len()));
        }
        if !values.iter().all(|v| v.is_finite()) {
            return Err(ShapeError::NotFinite);
        }
        let at = |i: usize| [0, 1, 2].map(|k| f64::from(values[3 * i + k]));
        let nose = at(NOSE_TIP);
        let points = POSE_LANDMARKS.map(|i| {
            let p = at(i);
            [p[0] - nose[0], nose[1] - p[1], nose[2] - p[2]]
        });
        Ok(Self { points })
    }

    /// Points already in the pose's axes, in [`POSE_LANDMARKS`]' order, mm.
    /// They are moved so the nose tip is the origin, as for the mean face.
    pub fn new(points: [Vec3; POSE_LANDMARKS.len()]) -> Result<Self, ShapeError> {
        let nose = points[NOSE_TIP_POINT];
        let points = points.map(|p| [p[0] - nose[0], p[1] - nose[1], p[2] - nose[2]]);
        // Checked after the move: a point that isn't finite stays so, and
        // two finite points far enough apart can overflow.
        if !points.iter().flatten().all(|v| v.is_finite()) {
            return Err(ShapeError::NotFinite);
        }
        Ok(Self { points })
    }

    pub fn points(&self) -> &[Vec3] {
        &self.points
    }
}

/// M4's plausibility check (prior art, 5; D-066 kept its starting limits).
/// The eyes' centres, as fractions of the box, must be more than 0.2 of its
/// width apart across, and less than 0.7 of that apart up and down: a face
/// rolled by more than about 35°, seen side on, or fitted to something
/// that isn't a face fails.
pub fn plausible(landmarks: &[[f32; 2]; LANDMARKS], face_box: FaceBox) -> bool {
    let centre = |eye: std::ops::Range<usize>| {
        let n = eye.len() as f32;
        let (x, y) = landmarks[eye]
            .iter()
            .fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
        [x / n, y / n]
    };
    let (right, left) = (centre(RIGHT_EYE), centre(LEFT_EYE));
    let (w, h) = (face_box.width.max(1.0), face_box.height.max(1.0));
    let across = (left[0] - right[0]) / w;
    let down = ((left[1] - right[1]) / h).abs();
    across > 0.2 && down < 0.7 * across
}

/// Head pose frame by frame: the plausibility check, then PnP started from
/// the last frame's pose.
#[derive(Clone, Debug)]
pub struct HeadPose {
    shape: FaceShape,
    camera: Camera,
    last: Option<Pose>,
}

impl HeadPose {
    pub fn new(shape: FaceShape, camera: Camera) -> Self {
        Self {
            shape,
            camera,
            last: None,
        }
    }

    /// One frame's pose, from its 68 landmarks in the frame's pixels and the
    /// box the model fitted them in. None when they fail the plausibility
    /// check or no pose fits; the next frame then starts afresh.
    pub fn solve(&mut self, landmarks: &[[f32; 2]; LANDMARKS], face_box: FaceBox) -> Option<Pose> {
        self.last = if plausible(landmarks, face_box) {
            let image = POSE_LANDMARKS.map(|i| landmarks[i].map(f64::from));
            pose::solve(
                self.shape.points(),
                &image,
                &self.camera,
                self.last.as_ref(),
            )
        } else {
            None
        };
        self.last
    }

    /// The face was lost: the next frame starts afresh.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pose::Angles;
    use crate::testing::{FACE, camera, landmarks, mean_face};

    fn at(yaw: f64, pitch: f64, roll: f64) -> Pose {
        Pose::new(Angles { yaw, pitch, roll }, [20.0, -40.0, 650.0])
    }

    #[test]
    fn the_mean_face_turns_into_the_poses_axes() {
        let shape = FaceShape::from_3dmm_mean(&mean_face()).unwrap();
        for (got, want) in shape.points().iter().zip(&FACE) {
            for k in 0..3 {
                assert!((got[k] - want[k]).abs() < 1e-4, "{got:?} {want:?}");
            }
        }
        assert_eq!(shape, FaceShape::new(FACE).unwrap());
        assert_eq!(FaceShape::GENERIC.points(), FACE);
        assert_eq!(POSE_LANDMARKS[NOSE_TIP_POINT], NOSE_TIP);
        // A shape given off its nose tip is moved onto it.
        let shifted = FACE.map(|p| [p[0] + 10.0, p[1] - 5.0, p[2] + 600.0]);
        assert_eq!(FaceShape::new(shifted).unwrap(), FaceShape::GENERIC);
        // Finite points so far from the nose tip that the move overflows.
        let mut far = FACE;
        far[0][0] = f64::MAX;
        far[NOSE_TIP_POINT][0] = -f64::MAX;
        assert_eq!(FaceShape::new(far), Err(ShapeError::NotFinite));
    }

    #[test]
    fn a_mean_face_of_the_wrong_size_or_with_a_nan_is_refused() {
        assert_eq!(
            FaceShape::from_3dmm_mean(&[0.0; 203]),
            Err(ShapeError::Length(203))
        );
        let mut v = mean_face();
        v[100] = f32::NAN;
        assert_eq!(FaceShape::from_3dmm_mean(&v), Err(ShapeError::NotFinite));
        let mut p = FACE;
        p[3][1] = f64::INFINITY;
        assert_eq!(FaceShape::new(p), Err(ShapeError::NotFinite));
    }

    #[test]
    fn landmarks_at_known_angles_give_them_back() {
        let shape = FaceShape::GENERIC;
        let mut head = HeadPose::new(shape, camera());
        // A sweep, as a head turning from the laptop to the right monitor:
        // each frame starts from the last.
        for step in 0..=12 {
            let yaw = 36.0 - 6.0 * f64::from(step);
            let pitch = -12.0 + f64::from(step);
            let truth = at(yaw, pitch, 4.0);
            let (lm, b) = landmarks(&truth);
            let a = head.solve(&lm, b).unwrap().angles();
            assert!((a.yaw - yaw).abs() < 0.01, "{yaw} {a:?}");
            assert!((a.pitch - pitch).abs() < 0.01, "{pitch} {a:?}");
            assert!((a.roll - 4.0).abs() < 0.01, "{a:?}");
        }
    }

    #[test]
    fn the_position_is_the_nose_tips() {
        // With the mean face too: it is recentred on the nose tip.
        let shape = FaceShape::from_3dmm_mean(&mean_face()).unwrap();
        let mut head = HeadPose::new(shape, camera());
        let (lm, b) = landmarks(&at(15.0, 5.0, 0.0));
        let p = head.solve(&lm, b).unwrap().position;
        assert!(
            (p[0] - 20.0).abs() < 0.1 && (p[1] + 40.0).abs() < 0.1 && (p[2] - 650.0).abs() < 0.1,
            "{p:?}"
        );
    }

    #[test]
    fn plausibility_wants_level_eyes_apart() {
        // Facing the camera, and rolled 30°: plausible.
        for roll in [0.0, 30.0, -30.0] {
            let (lm, b) = landmarks(&at(0.0, 0.0, roll));
            assert!(plausible(&lm, b), "roll {roll}");
        }
        // Rolled 40°: the eyes are too far apart up and down.
        let (lm, b) = landmarks(&at(0.0, 0.0, 40.0));
        assert!(!plausible(&lm, b));
        // The eyes squeezed together, as a model fitted to a hand might give.
        let (mut lm, b) = landmarks(&at(0.0, 0.0, 0.0));
        let mid = (lm[39][0] + lm[42][0]) / 2.0;
        for p in &mut lm[36..48] {
            p[0] = mid + (p[0] - mid) * 0.3;
        }
        assert!(!plausible(&lm, b));
    }

    #[test]
    fn an_implausible_frame_gives_no_pose_and_forgets_the_last() {
        let shape = FaceShape::GENERIC;
        let mut head = HeadPose::new(shape, camera());
        let (lm, b) = landmarks(&at(10.0, 0.0, 0.0));
        assert!(head.solve(&lm, b).is_some());
        assert!(head.last.is_some());
        let (lm, b) = landmarks(&at(10.0, 0.0, 60.0));
        assert!(head.solve(&lm, b).is_none());
        assert!(head.last.is_none());
    }
}
