// SPDX-License-Identifier: GPL-3.0-or-later
//! What every candidate gives per frame, and the steps after the models
//! that all share: the plausibility check and the pose. Platform-free.

use serde::Serialize;

use crate::img::Pyramid;
use crate::pnp::{self, Camera, Pose, V3};

/// One model's run on one frame.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Timing {
    pub model: &'static str,
    /// Wall time, ms.
    pub ms: f64,
    /// The calling thread's cycles, as ms at the core's cycle rate.
    pub cpu_ms: f64,
}

/// A face as a candidate found it.
#[derive(Clone, Debug, Default)]
pub struct Face {
    /// The detector's score, 0–1.
    pub score: f32,
    /// The landmark model's face presence, 0–1, if it has one.
    pub presence: Option<f32>,
    /// x, y, w, h in the frame's pixels.
    pub bbox: [f32; 4],
    /// The landmarks kept, in the frame's pixels.
    pub pts: Vec<[f32; 2]>,
    /// Faces the detector found above its threshold, this one included;
    /// None on a frame where no detector ran.
    pub n_faces: Option<u32>,
    /// A two-stage candidate's detector keypoints, in the frame's pixels.
    pub det_kps: Vec<[f32; 2]>,
    /// A pose the model gives itself, degrees, in its own convention.
    pub direct: Option<[f32; 3]>,
    /// The box came from the last frame's landmarks, not the detector.
    pub tracked: bool,
    /// On a detector frame after tracking: how well the box tracking would
    /// have given overlaps the detector's, as intersection over union.
    pub track_iou: Option<f32>,
}

pub trait Candidate: Send {
    fn name(&self) -> &'static str;
    /// The generic face's points that `pts[pnp_idx[i]]` stand for.
    fn model3d(&self) -> &'static [V3];
    fn pnp_idx(&self) -> &'static [usize];
    /// Indices into `pts` of the image-left and image-right eye's centre.
    fn eyes(&self) -> (usize, usize);
    /// Runs the models on the frame; None when no face was found.
    fn run(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Option<Face>, String>;
}

/// The prior art's check (M4-prior-art.md, 5), in face-box coordinates:
/// the eyes far enough apart across, and not too far apart up and down.
/// Spike N's numbers set the limits; these are the starting ones.
pub fn plausible(f: &Face, eyes: (usize, usize)) -> bool {
    let (l, r) = (f.pts[eyes.0], f.pts[eyes.1]);
    let (w, h) = (f.bbox[2].max(1.0), f.bbox[3].max(1.0));
    let dx = (r[0] - l[0]) / w;
    let dy = ((r[1] - l[1]) / h).abs();
    dx > 0.2 && dy < 0.7 * dx
}

/// The pose from the candidate's landmarks; `prev` is the last frame's.
pub fn pose(c: &dyn Candidate, f: &Face, cam: &Camera, prev: Option<&Pose>) -> Option<Pose> {
    let img: Vec<[f64; 2]> = c
        .pnp_idx()
        .iter()
        .map(|&i| [f64::from(f.pts[i][0]), f64::from(f.pts[i][1])])
        .collect();
    pnp::solve(c.model3d(), &img, cam, prev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plausibility_wants_level_eyes_apart() {
        let mut f = Face {
            bbox: [0.0, 0.0, 100.0, 100.0],
            pts: vec![[30.0, 40.0], [70.0, 42.0]],
            ..Default::default()
        };
        assert!(plausible(&f, (0, 1)));
        f.pts[1] = [40.0, 42.0];
        assert!(!plausible(&f, (0, 1)), "eyes too close");
        f.pts[1] = [70.0, 80.0];
        assert!(!plausible(&f, (0, 1)), "rolled too far");
    }
}
