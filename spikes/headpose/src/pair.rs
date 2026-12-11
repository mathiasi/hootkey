// SPDX-License-Identifier: GPL-3.0-or-later
//! YuNet 320 finds the face and Qualcomm's 3DMM fits it: the cheap detector
//! with the steadiest landmarks. Passes 1 and 2 showed YuNet 320's box is
//! Face-Det-Lite's within a few percent (median width 0.98, height 1.02,
//! centre 1–2% off; n = 4,559 frames), so the 3DMM takes it as it is.
//!
//! With `every` above 1, YuNet runs only on every `every`th frame, or when
//! the face was lost or failed the plausibility check. In between, the box
//! follows the last frame's 68 points: their centre and spread, in the same
//! relation to the box as on the last detector frame.

use std::path::Path;

use crate::cand::{self, Candidate, Face, Timing};
use crate::det;
use crate::img::Pyramid;
use crate::pnp::V3;
use crate::qc::{Facemap, MODEL3D_KEPT, kept};
use crate::yunet::YuNet;

/// The box as the landmarks' centre and spread give it: the centre's
/// offset and the box's size, both in units of the spread.
#[derive(Clone, Copy, Debug)]
struct Rel {
    off: [f32; 2],
    size: [f32; 2],
}

/// The points' centre, and their root-mean-square distance from it.
fn spread(pts: &[[f32; 2]]) -> ([f32; 2], f32) {
    let n = pts.len().max(1) as f32;
    let (sx, sy) = pts
        .iter()
        .fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
    let c = [sx / n, sy / n];
    let ss = pts
        .iter()
        .map(|p| (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2))
        .sum::<f32>();
    (c, (ss / n).sqrt().max(1.0))
}

fn rel(bbox: [f32; 4], pts: &[[f32; 2]]) -> Rel {
    let (c, s) = spread(pts);
    Rel {
        off: [
            (bbox[0] + bbox[2] / 2.0 - c[0]) / s,
            (bbox[1] + bbox[3] / 2.0 - c[1]) / s,
        ],
        size: [bbox[2] / s, bbox[3] / s],
    }
}

fn boxed(r: Rel, pts: &[[f32; 2]]) -> [f32; 4] {
    let (c, s) = spread(pts);
    let (w, h) = (r.size[0] * s, r.size[1] * s);
    [
        c[0] + r.off[0] * s - w / 2.0,
        c[1] + r.off[1] * s - h / 2.0,
        w,
        h,
    ]
}

fn iou(a: [f32; 4], b: [f32; 4]) -> f32 {
    det::iou(&a, &b)
}

pub struct Pair {
    name: &'static str,
    yn: YuNet,
    fm: Facemap,
    every: u32,
    since: u32,
    rel: Option<Rel>,
    /// The last frame's 68 points, while the face is followed.
    prev: Option<Vec<[f32; 2]>>,
    score: f32,
}

impl Pair {
    pub fn load(dir: &Path, name: &'static str, every: u32) -> Result<Self, String> {
        Ok(Self {
            name,
            yn: YuNet::load(dir, "yunet320", 0.5)?,
            fm: Facemap::load(dir)?,
            every: every.max(1),
            since: 0,
            rel: None,
            prev: None,
            score: 0.0,
        })
    }

    pub fn describe(&self) -> String {
        format!("{}\n{}", self.yn.describe(), self.fm.describe())
    }
}

impl Pair {
    /// Forgets the face, so the next frame runs the detector.
    fn lose(&mut self) {
        self.prev = None;
        self.rel = None;
    }
}

impl Candidate for Pair {
    fn name(&self) -> &'static str {
        self.name
    }

    fn model3d(&self) -> &'static [V3] {
        &MODEL3D_KEPT
    }

    fn pnp_idx(&self) -> &'static [usize] {
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]
    }

    fn eyes(&self) -> (usize, usize) {
        (10, 11)
    }

    fn run(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Option<Face>, String> {
        let base = pyr.base();
        let (iw, ih) = (base.w as f32, base.h as f32);
        let followed = match (self.rel, self.prev.as_deref()) {
            (Some(r), Some(p)) => Some(boxed(r, p)),
            _ => None,
        };
        // Follow while the box stays mostly in the frame.
        let inside = |b: [f32; 4]| {
            b[2] > 16.0
                && b[0] > -0.25 * b[2]
                && b[1] > -0.25 * b[3]
                && b[0] + 0.75 * b[2] < iw
                && b[1] + 0.75 * b[3] < ih
        };
        let mut face = Face::default();
        let bbox = match followed {
            Some(b) if self.since < self.every && inside(b) => {
                // No detector ran, so the count of faces is unmeasured.
                face.tracked = true;
                face.score = self.score;
                b
            }
            _ => {
                let dets = match self.yn.detect(pyr, t) {
                    Ok(d) => d,
                    Err(e) => {
                        self.lose();
                        return Err(e);
                    }
                };
                let Some(d) = det::largest(&dets).cloned() else {
                    self.lose();
                    return Ok(None);
                };
                face.score = d.score;
                face.n_faces = Some(dets.len() as u32);
                face.track_iou = followed.map(|b| iou(b, d.bbox));
                face.det_kps = d.kps;
                d.bbox
            }
        };
        // The cadence and the detector's score move on only once the fit
        // worked; a failed fit means the next frame detects afresh.
        let (all, ang) = match self.fm.landmarks(pyr, bbox, t) {
            Ok(r) => r,
            Err(e) => {
                self.lose();
                return Err(e);
            }
        };
        if face.tracked {
            self.since += 1;
        } else {
            self.since = 1;
            self.score = face.score;
        }
        face.bbox = bbox;
        face.pts = kept(&all);
        face.direct = Some(ang);
        if !face.tracked {
            self.rel = Some(rel(bbox, &all));
        }
        // A face that fails the check is found again by the detector.
        self.prev = cand::plausible(&face, self.eyes()).then_some(all);
        Ok(Some(face))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_follows_the_points() {
        let pts = vec![
            [100.0, 100.0],
            [140.0, 100.0],
            [120.0, 130.0],
            [120.0, 150.0],
        ];
        let b = [90.0, 80.0, 60.0, 90.0];
        let r = rel(b, &pts);
        let back = boxed(r, &pts);
        for (x, y) in back.iter().zip(b) {
            assert!((x - y).abs() < 1e-3, "{back:?} vs {b:?}");
        }
        // Moved by (10, -5) and twice as large about the points' centre.
        let (c, _) = spread(&pts);
        let moved: Vec<[f32; 2]> = pts
            .iter()
            .map(|p| {
                [
                    c[0] + 2.0 * (p[0] - c[0]) + 10.0,
                    c[1] + 2.0 * (p[1] - c[1]) - 5.0,
                ]
            })
            .collect();
        let m = boxed(r, &moved);
        let (bc, mc) = (
            [b[0] + b[2] / 2.0, b[1] + b[3] / 2.0],
            [m[0] + m[2] / 2.0, m[1] + m[3] / 2.0],
        );
        assert!((m[2] - 2.0 * b[2]).abs() < 1e-3 && (m[3] - 2.0 * b[3]).abs() < 1e-3);
        assert!((mc[0] - (c[0] + 2.0 * (bc[0] - c[0]) + 10.0)).abs() < 1e-3);
        assert!((mc[1] - (c[1] + 2.0 * (bc[1] - c[1]) - 5.0)).abs() < 1e-3);
    }
}
