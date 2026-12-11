// SPDX-License-Identifier: GPL-3.0-or-later
//! YuNet (OpenCV's model zoo, `face_detection_yunet_2026may.onnx`, MIT): a
//! face box and five points from one model. Input NCHW, BGR, 0–255, any
//! size that's a multiple of 32. Outputs, per stride 8, 16 and 32: `cls`
//! and `obj` (already through a sigmoid), `bbox` and `kps`, decoded as
//! OpenCV's `FaceDetectorYN` does.

use std::path::Path;

use crate::cand::{Candidate, Face, Timing};
use crate::det::{self, Det};
use crate::img::{Affine, Order, Pyramid, Spec, tensor};
use crate::onnx::{Net, Out, pick};
use crate::pnp::{V3, face};

pub struct YuNet {
    name: &'static str,
    net: Net,
    /// The input's size: the frame scaled by `k`, padded to 32.
    w: usize,
    h: usize,
    k: f64,
    buf: Vec<f32>,
    pub thresh: f32,
}

impl YuNet {
    /// `scale` 1.0 runs it on 640×480, 0.5 on 320×240 padded to 320×256.
    pub fn load(dir: &Path, name: &'static str, scale: f64) -> Result<Self, String> {
        // The zoo's file name, or the shorter one the spike used at first.
        let file = ["face_detection_yunet_2026may.onnx", "yunet_2026may.onnx"]
            .iter()
            .map(|f| dir.join(f))
            .find(|p| p.exists())
            .unwrap_or_else(|| dir.join("face_detection_yunet_2026may.onnx"));
        let net = Net::load(&file, name)?;
        let pad = |v: f64| (v / 32.0).ceil() as usize * 32;
        Ok(Self {
            name,
            net,
            w: pad(640.0 * scale),
            h: pad(480.0 * scale),
            k: scale,
            buf: Vec::new(),
            thresh: 0.6,
        })
    }

    pub fn describe(&self) -> String {
        self.net.describe()
    }

    pub fn detect(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Vec<Det>, String> {
        let spec = Spec {
            w: self.w,
            h: self.h,
            nchw: true,
            order: Order::Bgr,
            scale: 1.0,
            offset: 0.0,
            clip: None,
        };
        let m = Affine([1.0 / self.k, 0.0, 0.0, 0.0, 1.0 / self.k, 0.0]);
        tensor(pyr, m, &spec, &mut self.buf);
        let shape = [1, 3, self.h as i64, self.w as i64];
        let outs = self.net.run(&shape, &self.buf, t)?;
        let mut dets = decode(&outs, self.w, self.h, self.thresh)?;
        let back = 1.0 / self.k as f32;
        for d in &mut dets {
            for v in &mut d.bbox {
                *v *= back;
            }
            for p in &mut d.kps {
                p[0] *= back;
                p[1] *= back;
            }
        }
        Ok(det::nms(dets, 0.3))
    }
}

fn decode(outs: &[Out], w: usize, h: usize, thresh: f32) -> Result<Vec<Det>, String> {
    let mut v = Vec::new();
    for (i, s) in [8usize, 16, 32].into_iter().enumerate() {
        let get = |kind: &str, base: usize| {
            pick(outs, &format!("{kind}_{s}"), base + i)
                .ok_or_else(|| format!("yunet: no {kind}_{s}"))
        };
        let (cls, obj, bbox, kps) = (
            get("cls", 0)?,
            get("obj", 3)?,
            get("bbox", 6)?,
            get("kps", 9)?,
        );
        let cols = w / s;
        let rows = h / s;
        let n = rows * cols;
        if cls.data.len() < n
            || obj.data.len() < n
            || bbox.data.len() < 4 * n
            || kps.data.len() < 10 * n
        {
            return Err(format!(
                "yunet: stride {s} has {} cls, {} obj, {} bbox, {} kps values; want {n} cells",
                cls.data.len(),
                obj.data.len(),
                bbox.data.len(),
                kps.data.len()
            ));
        }
        let sf = s as f32;
        for r in 0..rows {
            for c in 0..cols {
                let idx = r * cols + c;
                let score = (cls.data[idx].clamp(0.0, 1.0) * obj.data[idx].clamp(0.0, 1.0)).sqrt();
                // A NaN would pass the threshold and could win NMS.
                if !score.is_finite() || score < thresh {
                    continue;
                }
                let b = &bbox.data[4 * idx..4 * idx + 4];
                let cx = (c as f32 + b[0]) * sf;
                let cy = (r as f32 + b[1]) * sf;
                let bw = b[2].exp() * sf;
                let bh = b[3].exp() * sf;
                let k = &kps.data[10 * idx..10 * idx + 10];
                let kp: Vec<[f32; 2]> = (0..5)
                    .map(|j| [(k[2 * j] + c as f32) * sf, (k[2 * j + 1] + r as f32) * sf])
                    .collect();
                v.push(Det {
                    score,
                    bbox: [cx - bw / 2.0, cy - bh / 2.0, bw, bh],
                    kps: kp,
                });
            }
        }
    }
    Ok(v)
}

/// The five points with each pair ordered left to right in the image:
/// eye, eye, nose, mouth corner, mouth corner.
pub fn five(kps: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let (le, re) = det::lr(kps[0], kps[1]);
    let (lm, rm) = det::lr(kps[3], kps[4]);
    vec![le, re, kps[2], lm, rm]
}

impl Candidate for YuNet {
    fn name(&self) -> &'static str {
        self.name
    }

    fn model3d(&self) -> &'static [V3] {
        &face::FIVE
    }

    fn pnp_idx(&self) -> &'static [usize] {
        &[0, 1, 2, 3, 4]
    }

    fn eyes(&self) -> (usize, usize) {
        (0, 1)
    }

    fn run(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Option<Face>, String> {
        let dets = self.detect(pyr, t)?;
        let Some(d) = det::largest(&dets) else {
            return Ok(None);
        };
        Ok(Some(Face {
            score: d.score,
            presence: None,
            bbox: d.bbox,
            pts: five(&d.kps),
            n_faces: Some(dets.len() as u32),
            ..Default::default()
        }))
    }
}
