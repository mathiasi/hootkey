// SPDX-License-Identifier: GPL-3.0-or-later
//! From the regions Apple's Vision finds on a face to the 68 landmarks that
//! [`crate::HeadPose`] reads (D-m94gc). Only the ten the pose is solved from
//! and the eyes are real; the rest stay at zero, which nothing reads.
//!
//! Apple doesn't say what each point of a region is. The places here were
//! read from a drawn face looking at the camera, on macOS 27.3, with
//! revision 3 and 76 points (Spike O). So a nose or a face's outline with
//! another count gives nothing. Of the eyes and the lips only the outermost
//! points are used, whatever their count.

#![forbid(unsafe_code)]

use crate::face::{LANDMARKS, POSE_LANDMARKS};

/// A point in the frame's pixels, y down.
pub type P = [f32; 2];

/// Vision's regions.
#[derive(Clone, Debug, Default)]
pub struct Regions {
    /// The two eyes' outlines, in either order.
    pub eyes: [Vec<P>; 2],
    /// Four down the nose's ridge, from its root to its tip, then one on
    /// each side of the tip.
    pub crest: Vec<P>,
    /// Eight round the nose: from the ridge down one side, along the base,
    /// whose middle is the fifth, and up the other side.
    pub nose: Vec<P>,
    /// The lips' outline.
    pub lips: Vec<P>,
    /// Seventeen from cheek over chin to cheek: the chin is the ninth.
    pub contour: Vec<P>,
}

fn middle(v: &[P]) -> Option<P> {
    let n = v.len() as f32;
    (n > 0.0).then(|| [0, 1].map(|k| v.iter().map(|p| p[k]).sum::<f32>() / n))
}

/// The two points of `v` farthest along `axis`, each way.
fn ends(v: &[P], axis: P) -> Option<[P; 2]> {
    let along = |p: &P| p[0] * axis[0] + p[1] * axis[1];
    let by = |a: &&P, b: &&P| along(a).total_cmp(&along(b));
    Some([*v.iter().min_by(by)?, *v.iter().max_by(by)?])
}

impl Regions {
    /// As the 68 landmarks. Each eye's other points are put at its middle,
    /// so that the plausibility check sees the eye where it is. None if a
    /// region is missing, or isn't laid out as above.
    pub fn landmarks(&self) -> Option<[P; LANDMARKS]> {
        let mut eyes = self.eyes.each_ref();
        let mut middles = [middle(eyes[0])?, middle(eyes[1])?];
        if middles[0][0] > middles[1][0] {
            eyes.swap(0, 1);
            middles.swap(0, 1);
        }
        let [left, right] = middles;
        // The face's own way across, from eye to eye.
        let across = [right[0] - left[0], right[1] - left[1]];
        let [left_outer, left_inner] = ends(eyes[0], across)?;
        let [right_inner, right_outer] = ends(eyes[1], across)?;
        let &[root, _, _, tip, _, _] = self.crest.as_slice() else {
            return None;
        };
        let &[_, _, _, _, base, _, _, _] = self.nose.as_slice() else {
            return None;
        };
        let chin = *self.contour.get(8).filter(|_| self.contour.len() == 17)?;
        let [mouth_left, mouth_right] = ends(&self.lips, across)?;
        // In POSE_LANDMARKS' order.
        let points = [
            left_outer,
            left_inner,
            right_inner,
            right_outer,
            tip,
            mouth_left,
            mouth_right,
            chin,
            root,
            base,
        ];
        let mut out = [[0.0; 2]; LANDMARKS];
        out[36..42].fill(left);
        out[42..48].fill(right);
        for (i, p) in POSE_LANDMARKS.into_iter().zip(points) {
            out[i] = p;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::{FaceShape, HeadPose};
    use crate::pose::{Angles, Pose};
    use crate::testing::{camera, landmarks, regions};

    #[test]
    fn the_pose_comes_back_from_visions_regions() {
        for (yaw, pitch, roll) in [
            (0.0, 0.0, 0.0),
            (30.0, 5.0, 0.0),
            (-35.0, -10.0, 8.0),
            (10.0, 20.0, -12.0),
        ] {
            let pose = Pose::new(Angles { yaw, pitch, roll }, [40.0, -20.0, 650.0]);
            let found = regions(&pose, &camera()).landmarks().unwrap();
            // The eyes come in image order, whichever Vision calls left.
            assert!(found[40][0] < found[46][0]);
            let (_, face) = landmarks(&pose);
            let got = HeadPose::new(FaceShape::GENERIC, camera())
                .solve(&found, face)
                .unwrap();
            let a = got.angles();
            for (got, want) in [(a.yaw, yaw), (a.pitch, pitch), (a.roll, roll)] {
                assert!((got - want).abs() < 0.1, "{a:?}, not {yaw} {pitch} {roll}");
            }
            for (got, want) in got.position.iter().zip(pose.position) {
                assert!((got - want).abs() < 1.0, "{:?}", got);
            }
        }
    }

    #[test]
    fn a_missing_region_gives_no_landmarks() {
        let whole = regions(&Pose::new(Angles::default(), [0.0, 0.0, 600.0]), &camera());
        assert!(whole.landmarks().is_some());
        // Another layout could put the tip, the base or the chin anywhere.
        let broken: [fn(&mut Regions); 6] = [
            |r| r.eyes[0].clear(),
            |r| r.eyes[1].clear(),
            |r| r.lips.clear(),
            |r| r.crest.truncate(5),
            |r| r.nose.push([0.0; 2]),
            |r| r.contour.truncate(16),
        ];
        for (i, f) in broken.into_iter().enumerate() {
            let mut r = whole.clone();
            f(&mut r);
            assert_eq!(r.landmarks(), None, "{i}");
        }
        assert_eq!(Regions::default().landmarks(), None);
    }
}
