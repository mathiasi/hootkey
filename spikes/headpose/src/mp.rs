// SPDX-License-Identifier: GPL-3.0-or-later
//! MediaPipe's pair, Apache-2.0 by Google's model cards, converted by us
//! from the TFLite files in `face_landmarker.task` with tf2onnx:
//!
//! - BlazeFace, short range: 128×128 NHWC RGB in [-1, 1]; 896 SSD anchors;
//!   `regressors` [1, 896, 16] (box centre and size, then 6 keypoints:
//!   the image-left eye, the image-right eye, the nose tip, the mouth, the
//!   image-left ear, the image-right ear) and `classificators` [1, 896, 1].
//! - Face Landmarker V2's landmark model: 256×256 NHWC RGB in [0, 1], cut
//!   from the frame as a square turned to level the eyes. `Identity`
//!   [1, 1, 1, 1434] is 478 points (x, y, z) in the crop's pixels;
//!   `Identity_1` is the face's presence before its sigmoid.
//!
//! As MediaPipe does, the crop comes from the last frame's landmarks while
//! the face is tracked, and from the detector otherwise. The detector
//! still runs on every frame here, to count what it finds and time it.

use std::path::Path;

use crate::cand::{Candidate, Face, Timing};
use crate::det::{self, Det, sigmoid};
use crate::img::{Affine, Order, Pyramid, Spec, tensor};
use crate::onnx::{Net, pick};
use crate::pnp::{V3, face};

/// The 478 points kept: the ones the pose uses, then the irises' centres.
pub const KEEP: [usize; 11] = [33, 133, 362, 263, 1, 61, 291, 152, 168, 468, 473];
const MODEL3D: [V3; 9] = [
    face::R_EYE_OUTER,
    face::R_EYE_INNER,
    face::L_EYE_INNER,
    face::L_EYE_OUTER,
    face::NOSE_TIP,
    face::R_MOUTH,
    face::L_MOUTH,
    face::CHIN,
    face::NASION,
];

pub struct Mp {
    det: Net,
    lm: Net,
    anchors: Vec<[f32; 2]>,
    buf: Vec<f32>,
    /// The last frame's landmarks, all 478, while tracked.
    track: Option<Vec<[f32; 2]>>,
    pub det_thresh: f32,
    pub presence_thresh: f32,
}

/// SSD anchors as MediaPipe's short-range face detector makes them: strides
/// 8, 16, 16, 16 on 128×128, two anchors per layer, fixed size, so 16×16×2
/// then 8×8×6 centres.
pub fn anchors() -> Vec<[f32; 2]> {
    let mut v = Vec::with_capacity(896);
    for (stride, per_cell) in [(8usize, 2usize), (16, 6)] {
        let n = 128 / stride;
        for y in 0..n {
            for x in 0..n {
                for _ in 0..per_cell {
                    v.push([(x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32]);
                }
            }
        }
    }
    v
}

impl Mp {
    pub fn load(dir: &Path) -> Result<Self, String> {
        Ok(Self {
            det: Net::load(&dir.join("face_detector.onnx"), "blazeface")?,
            lm: Net::load(&dir.join("face_landmarks_detector.onnx"), "landmarker")?,
            anchors: anchors(),
            buf: Vec::new(),
            track: None,
            det_thresh: 0.5,
            presence_thresh: 0.5,
        })
    }

    pub fn describe(&self) -> String {
        format!("{}\n{}", self.det.describe(), self.lm.describe())
    }

    /// BlazeFace on the frame, letterboxed into 128×128.
    pub fn detect(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Vec<Det>, String> {
        let base = pyr.base();
        let (m, _) = Affine::letterbox(base.w as f64, base.h as f64, 128.0, 128.0);
        let spec = Spec {
            w: 128,
            h: 128,
            nchw: false,
            order: Order::Rgb,
            scale: 1.0 / 127.5,
            offset: -1.0,
            clip: None,
        };
        tensor(pyr, m, &spec, &mut self.buf);
        let outs = self.det.run(&[1, 128, 128, 3], &self.buf, t)?;
        let reg = pick(&outs, "regressors", 0).ok_or("blazeface: no regressors")?;
        let cls = pick(&outs, "classificators", 1).ok_or("blazeface: no classificators")?;
        if reg.data.len() < 896 * 16 || cls.data.len() < 896 {
            return Err("blazeface: short outputs".into());
        }
        let to_img = |x: f32, y: f32| {
            let p = m.apply([f64::from(x) * 128.0, f64::from(y) * 128.0]);
            [p[0] as f32, p[1] as f32]
        };
        let mut v = Vec::new();
        for (i, a) in self.anchors.iter().enumerate() {
            let score = sigmoid(cls.data[i]);
            // A NaN would pass the threshold and could win NMS.
            if !score.is_finite() || score < self.det_thresh {
                continue;
            }
            let r = &reg.data[16 * i..16 * i + 16];
            let cx = r[0] / 128.0 + a[0];
            let cy = r[1] / 128.0 + a[1];
            let w = r[2] / 128.0;
            let h = r[3] / 128.0;
            let p0 = to_img(cx - w / 2.0, cy - h / 2.0);
            let p1 = to_img(cx + w / 2.0, cy + h / 2.0);
            let kps = (0..6)
                .map(|k| to_img(r[4 + 2 * k] / 128.0 + a[0], r[5 + 2 * k] / 128.0 + a[1]))
                .collect();
            v.push(Det {
                score,
                bbox: [p0[0], p0[1], p1[0] - p0[0], p1[1] - p0[1]],
                kps,
            });
        }
        Ok(det::nms(v, 0.3))
    }

    /// The landmark model on a square crop; all 478 points in the frame's
    /// pixels, and the presence.
    pub fn landmarks(
        &mut self,
        pyr: &Pyramid,
        centre: [f64; 2],
        size: f64,
        angle: f64,
        t: &mut Vec<Timing>,
    ) -> Result<(Vec<[f32; 2]>, f32), String> {
        let m = Affine::square(centre, size, angle, 256.0);
        let spec = Spec {
            w: 256,
            h: 256,
            nchw: false,
            order: Order::Rgb,
            scale: 1.0 / 255.0,
            offset: 0.0,
            clip: None,
        };
        tensor(pyr, m, &spec, &mut self.buf);
        let outs = self.lm.run(&[1, 256, 256, 3], &self.buf, t)?;
        let lm = pick(&outs, "Identity", 0).ok_or("landmarker: no landmarks")?;
        let pr = pick(&outs, "Identity_1", 1).ok_or("landmarker: no presence")?;
        if lm.data.len() < 478 * 3 || pr.data.is_empty() {
            return Err("landmarker: short outputs".into());
        }
        let pts = (0..478)
            .map(|i| {
                let p = m.apply([f64::from(lm.data[3 * i]), f64::from(lm.data[3 * i + 1])]);
                [p[0] as f32, p[1] as f32]
            })
            .collect();
        Ok((pts, sigmoid(pr.data[0])))
    }
}

/// A crop from points: their box's centre, 1.5 times its longer side, and
/// turned so that `pts[a]` to `pts[b]` is level.
fn roi(pts: &[[f32; 2]], a: usize, b: usize) -> ([f64; 2], f64, f64) {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in pts {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    let angle = f64::from(pts[b][1] - pts[a][1]).atan2(f64::from(pts[b][0] - pts[a][0]));
    (
        [f64::from(x0 + x1) / 2.0, f64::from(y0 + y1) / 2.0],
        1.5 * f64::from((x1 - x0).max(y1 - y0)),
        angle,
    )
}

impl Candidate for Mp {
    fn name(&self) -> &'static str {
        "mediapipe"
    }

    fn model3d(&self) -> &'static [V3] {
        &MODEL3D
    }

    fn pnp_idx(&self) -> &'static [usize] {
        &[0, 1, 2, 3, 4, 5, 6, 7, 8]
    }

    fn eyes(&self) -> (usize, usize) {
        (9, 10)
    }

    fn run(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Option<Face>, String> {
        let r = self.run_inner(pyr, t);
        // A failed frame doesn't leave its old crop for the next.
        if r.is_err() {
            self.track = None;
        }
        r
    }
}

impl Mp {
    fn run_inner(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Option<Face>, String> {
        let dets = self.detect(pyr, t)?;
        let best = det::largest(&dets).cloned();
        let from_det = |d: &Det| {
            let c = [
                f64::from(d.bbox[0] + d.bbox[2] / 2.0),
                f64::from(d.bbox[1] + d.bbox[3] / 2.0),
            ];
            let (e0, e1) = (d.kps[0], d.kps[1]);
            let angle = f64::from(e1[1] - e0[1]).atan2(f64::from(e1[0] - e0[0]));
            (c, 1.5 * f64::from(d.bbox[2].max(d.bbox[3])), angle)
        };
        let make = |all: &[[f32; 2]], presence: f32, tracked: bool| {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for p in all {
                x0 = x0.min(p[0]);
                y0 = y0.min(p[1]);
                x1 = x1.max(p[0]);
                y1 = y1.max(p[1]);
            }
            Face {
                score: best.as_ref().map_or(0.0, |d| d.score),
                presence: Some(presence),
                bbox: [x0, y0, x1 - x0, y1 - y0],
                pts: KEEP.iter().map(|&i| all[i]).collect(),
                n_faces: Some(dets.len() as u32),
                det_kps: best.as_ref().map(|d| d.kps.clone()).unwrap_or_default(),
                tracked,
                ..Default::default()
            }
        };
        // The tracked crop first; if it lost the face or its landmarks fail
        // the plausibility check, the detector's. Only a plausible face is
        // followed into the next frame.
        let mut tries = Vec::with_capacity(2);
        if let Some(prev) = &self.track {
            tries.push((roi(prev, 33, 263), true));
        }
        if let Some(d) = &best {
            tries.push((from_det(d), false));
        }
        let mut fallback = None;
        for ((centre, size, angle), tracked) in tries {
            let (all, presence) = self.landmarks(pyr, centre, size, angle, t)?;
            // A NaN presence would pass a plain comparison.
            if !presence.is_finite() || presence < self.presence_thresh {
                continue;
            }
            let face = make(&all, presence, tracked);
            if crate::cand::plausible(&face, self.eyes()) {
                self.track = Some(all);
                return Ok(Some(face));
            }
            fallback.get_or_insert(face);
        }
        // No plausible face: nothing to follow. A face that only failed the
        // check is still reported, and gets no pose.
        self.track = None;
        Ok(fallback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_are_896_cell_centres() {
        let a = anchors();
        assert_eq!(a.len(), 896);
        assert_eq!(a[0], [0.5 / 16.0, 0.5 / 16.0]);
        assert_eq!(a[1], a[0]);
        assert_eq!(a[2], [1.5 / 16.0, 0.5 / 16.0]);
        assert_eq!(a[512], [0.5 / 8.0, 0.5 / 8.0]);
        assert_eq!(a[895], [7.5 / 8.0, 7.5 / 8.0]);
    }
}
