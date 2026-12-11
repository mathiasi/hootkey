// SPDX-License-Identifier: GPL-3.0-or-later
//! Qualcomm's pair, BSD-3-Clause by their v0.68.0 manifests, from their
//! prebuilt ONNX zips:
//!
//! - Face-Det-Lite ("Lightweight-Face-Detection"): grey 640×480 in [0, 1]
//!   (skimage's `rgb2gray` weights). Outputs at stride 8: `heatmap`
//!   [1, 1, 60, 80] before its sigmoid, `bbox` [1, 4, 60, 80] as distances
//!   left, up, right and down from the cell, and `landmark` [1, 10, 60, 80]:
//!   five x then five y offsets. Decoded as their `detect` does: peaks of a
//!   3×3 max-pool above 0.55.
//! - facemap_3dmm ("Facial-Landmark-Detection"): the face box, 10% larger,
//!   resized to 128×128 RGB in [0, 1], NCHW. `parameters_3dmm` [1, 265]:
//!   219 identity and 39 expression weights of a 68-point 3D face, then
//!   pitch, yaw and roll, a 2D shift and a focal length. The 68 points come
//!   from the mean face and the two bases, as their `project_landmark`
//!   does. They follow the usual 68-point order: 30 is the nose tip, 36 and
//!   45 the eyes' outer corners, 48 and 54 the mouth's.

use std::f32::consts::FRAC_PI_2;
use std::path::Path;

use crate::cand::{Candidate, Face, Timing};
use crate::det::{self, Det, sigmoid};
use crate::img::{Affine, Order, Pyramid, Spec, tensor};
use crate::onnx::{Net, pick};
use crate::pnp::{M3, V3, face, matmul, mul};

/// The 68 points kept: the ones the pose uses, in MODEL3D's order.
pub const KEEP: [usize; 10] = [36, 39, 42, 45, 30, 48, 54, 8, 27, 33];
pub const MODEL3D_KEPT: [V3; 10] = [
    face::R_EYE_OUTER,
    face::R_EYE_INNER,
    face::L_EYE_INNER,
    face::L_EYE_OUTER,
    face::NOSE_TIP,
    face::R_MOUTH,
    face::L_MOUTH,
    face::CHIN,
    face::NASION,
    face::SUBNASALE,
];

/// The number of values a .npy header's shape declares: `(204,)` is 204,
/// `(2, 3)` is 6, `()` is 1.
fn npy_count(head: &str) -> Option<usize> {
    let rest = head.get(head.find("'shape':")? + 8..)?;
    let open = rest.find('(')? + 1;
    let close = open + rest.get(open..)?.find(')')?;
    let inner = rest.get(open..close)?;
    inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .try_fold(1usize, |acc, d| acc.checked_mul(d.parse().ok()?))
}

/// Reads a little-endian f32 .npy file, version 1, C order.
pub fn npy_f32(path: &Path) -> Result<Vec<f32>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if b.len() < 10 || &b[..6] != b"\x93NUMPY" || b[6] != 1 {
        return Err(format!("{}: not a version 1 .npy", path.display()));
    }
    let hlen = usize::from(u16::from_le_bytes([b[8], b[9]]));
    if b.len() < 10 + hlen {
        return Err(format!(
            "{}: header says {hlen} bytes, file has {}",
            path.display(),
            b.len() - 10
        ));
    }
    let head = String::from_utf8_lossy(&b[10..10 + hlen]);
    if !head.contains("'<f4'") || !head.contains("'fortran_order': False") {
        return Err(format!(
            "{}: want <f4 in C order, got {head}",
            path.display()
        ));
    }
    // The payload must be exactly what the shape declares: a truncated file
    // fails here instead of loading with a wrong stride.
    let n = npy_count(&head).ok_or_else(|| format!("{}: no shape in {head}", path.display()))?;
    let want = n
        .checked_mul(4)
        .ok_or_else(|| format!("{}: the shape's {n} values overflow", path.display()))?;
    let have = b.len() - 10 - hlen;
    if have != want {
        return Err(format!(
            "{}: the shape wants {n} values ({want} bytes), the file has {have} bytes",
            path.display()
        ));
    }
    Ok(b[10 + hlen..]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

/// The 3DMM alone, on a face box from any detector.
pub struct Facemap {
    lm: Net,
    mean: Vec<f32>,
    basis_id: Vec<f32>,
    basis_exp: Vec<f32>,
    buf: Vec<f32>,
}

pub struct Qc {
    det: Net,
    pub fm: Facemap,
    grey: Vec<f32>,
    pub thresh: f32,
}

/// The points a 3DMM candidate keeps from the 68: KEEP, then the eyes'
/// centres, each the mean of its six outline points.
pub fn kept(all: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut pts: Vec<[f32; 2]> = KEEP.iter().map(|&i| all[i]).collect();
    for range in [36..42, 42..48] {
        let n = range.len() as f32;
        let (sx, sy) = range.fold((0.0, 0.0), |(sx, sy), i| (sx + all[i][0], sy + all[i][1]));
        pts.push([sx / n, sy / n]);
    }
    pts
}

impl Facemap {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let f = Self {
            lm: Net::load(&dir.join("facemap_3dmm.onnx"), "facemap3dmm")?,
            mean: npy_f32(&dir.join("meanFace.npy"))?,
            basis_id: npy_f32(&dir.join("shapeBasis.npy"))?,
            basis_exp: npy_f32(&dir.join("blendShape.npy"))?,
            buf: Vec::new(),
        };
        if f.mean.len() != 204 || f.basis_id.len() != 204 * 219 || f.basis_exp.len() != 204 * 39 {
            return Err("facemap3dmm: basis sizes".into());
        }
        Ok(f)
    }

    pub fn describe(&self) -> String {
        self.lm.describe()
    }

    /// The 68 points in the crop's centred pixels, and the model's own
    /// pitch, yaw and roll in degrees.
    pub fn project(&self, o: &[f32]) -> (Vec<[f32; 2]>, [f32; 3]) {
        let (pitch, yaw, roll) = (o[258] * FRAC_PI_2, o[259] * FRAC_PI_2, o[260] * FRAC_PI_2);
        let (tx, ty, tz) = (o[261] * 60.0, o[262] * 60.0, 500.0f32);
        let f = o[263] * 150.0 + 450.0;
        let rx = |a: f64| -> M3 {
            let (s, c) = a.sin_cos();
            [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
        };
        let ry = |a: f64| -> M3 {
            let (s, c) = a.sin_cos();
            [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
        };
        let rz = |a: f64| -> M3 {
            let (s, c) = a.sin_cos();
            [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
        };
        // yaw · pitch · flip · roll, each angle negated, as theirs.
        let r = matmul(
            &ry(-f64::from(yaw)),
            &matmul(
                &rx(-f64::from(pitch)),
                &matmul(&rx(-std::f64::consts::PI), &rz(-f64::from(roll))),
            ),
        );
        let mut pts = Vec::with_capacity(68);
        for v in 0..68 {
            let mut p = [0f64; 3];
            for (k, pk) in p.iter_mut().enumerate() {
                let row = 3 * v + k;
                let mut s = f64::from(self.mean[row]);
                for a in 0..219 {
                    s += f64::from(self.basis_id[row * 219 + a]) * f64::from(o[a] * 3.0);
                }
                for a in 0..39 {
                    s +=
                        f64::from(self.basis_exp[row * 39 + a]) * f64::from(o[219 + a] * 0.5 + 0.5);
                }
                *pk = s;
            }
            let q = mul(&r, p);
            pts.push([
                ((q[0] + f64::from(tx)) * f64::from(f) / f64::from(tz)) as f32,
                ((q[1] + f64::from(ty)) * f64::from(f) / f64::from(tz)) as f32,
            ]);
        }
        (
            pts,
            [pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees()],
        )
    }

    /// The 3DMM on a face box: its 68 points in the frame's pixels and its
    /// own angles.
    pub fn landmarks(
        &mut self,
        pyr: &Pyramid,
        bbox: [f32; 4],
        t: &mut Vec<Timing>,
    ) -> Result<(Vec<[f32; 2]>, [f32; 3]), String> {
        let base = pyr.base();
        let (iw, ih) = (base.w as f32, base.h as f32);
        // Their app's box: clamped to the frame, then 10% larger if that fits.
        let mut l = bbox[0].floor().max(0.0);
        let mut tp = bbox[1].floor().max(0.0);
        let mut r = (bbox[0] + bbox[2]).floor().min(iw - 1.0);
        let mut b = (bbox[1] + bbox[3]).floor().min(ih - 1.0);
        let (w, h) = (r - l, b - tp);
        let (bl, bt, bw, bh) = (
            l - (w * 0.05).floor(),
            tp - (h * 0.05).floor(),
            (w * 1.1).floor(),
            (h * 1.1).floor(),
        );
        if bw >= 1.0
            && bh >= 1.0
            && bl >= 0.0
            && bt >= 0.0
            && bw - 1.0 + bl < iw
            && bh - 1.0 + bt < ih
        {
            l = bl;
            tp = bt;
            r = bw - 1.0 + bl;
            b = bh - 1.0 + bt;
        }
        // A box at the frame's edge can leave nothing: no crop, no landmarks.
        if !(l.is_finite() && tp.is_finite() && r.is_finite() && b.is_finite()) || r < l || b < tp {
            return Err(format!(
                "facemap3dmm: empty crop {l}, {tp} to {r}, {b} from box {bbox:?}"
            ));
        }
        let (cw, ch) = (f64::from(r - l + 1.0), f64::from(b - tp + 1.0));
        let m = Affine([
            cw / 128.0,
            0.0,
            f64::from(l),
            0.0,
            ch / 128.0,
            f64::from(tp),
        ]);
        // Sampled from inside the crop only, as Qualcomm's app resizes the
        // cropped image: its edge pixels repeat rather than blend with
        // pixels outside.
        let spec = Spec {
            w: 128,
            h: 128,
            nchw: true,
            order: Order::Rgb,
            scale: 1.0 / 255.0,
            offset: 0.0,
            clip: Some([l, tp, r, b]),
        };
        tensor(pyr, m, &spec, &mut self.buf);
        let outs = self.lm.run(&[1, 3, 128, 128], &self.buf, t)?;
        let o = pick(&outs, "parameters_3dmm", 0).ok_or("facemap3dmm: no output")?;
        if o.data.len() < 264 {
            return Err("facemap3dmm: short output".into());
        }
        let (pts, ang) = self.project(&o.data);
        let pts = pts
            .into_iter()
            .map(|p| {
                [
                    (p[0] + 64.0) * cw as f32 / 128.0 + l,
                    (p[1] + 64.0) * ch as f32 / 128.0 + tp,
                ]
            })
            .collect();
        Ok((pts, ang))
    }
}

impl Qc {
    pub fn load(dir: &Path) -> Result<Self, String> {
        Ok(Self {
            det: Net::load(&dir.join("face_det_lite.onnx"), "facedetlite")?,
            fm: Facemap::load(dir)?,
            grey: Vec::new(),
            thresh: 0.55,
        })
    }

    pub fn describe(&self) -> String {
        format!("{}\n{}", self.det.describe(), self.fm.describe())
    }

    pub fn detect(&mut self, pyr: &Pyramid, t: &mut Vec<Timing>) -> Result<Vec<Det>, String> {
        let base = pyr.base();
        let (w, h) = (base.w, base.h);
        self.grey.clear();
        self.grey.extend(base.px.chunks_exact(3).map(|p| {
            (0.2125 * f32::from(p[0]) + 0.7154 * f32::from(p[1]) + 0.0721 * f32::from(p[2])) / 255.0
        }));
        let outs = self.det.run(&[1, 1, h as i64, w as i64], &self.grey, t)?;
        let hm = pick(&outs, "heatmap", 0).ok_or("facedetlite: no heatmap")?;
        let bb = pick(&outs, "bbox", 1).ok_or("facedetlite: no bbox")?;
        let lm = pick(&outs, "landmark", 2).ok_or("facedetlite: no landmark")?;
        let (rows, cols) = (h / 8, w / 8);
        let n = rows * cols;
        if hm.data.len() < n || bb.data.len() < 4 * n || lm.data.len() < 10 * n {
            return Err("facedetlite: short outputs".into());
        }
        let at = |r: isize, c: isize| -> f32 {
            if r < 0 || c < 0 || r >= rows as isize || c >= cols as isize {
                f32::MIN
            } else {
                hm.data[r as usize * cols + c as usize]
            }
        };
        let mut v = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                let raw = hm.data[r * cols + c];
                let s = sigmoid(raw);
                if s < self.thresh {
                    continue;
                }
                let (ri, ci) = (r as isize, c as isize);
                let peak = (-1..=1).all(|dr| (-1..=1).all(|dc| at(ri + dr, ci + dc) <= raw));
                if !peak {
                    continue;
                }
                let i = r * cols + c;
                let g = |ch: usize| bb.data[ch * n + i];
                let (cx, cy) = (c as f32, r as f32);
                let x0 = (cx - g(0)) * 8.0;
                let y0 = (cy - g(1)) * 8.0;
                let x1 = (cx + g(2)) * 8.0;
                let y1 = (cy + g(3)) * 8.0;
                let l = |ch: usize| lm.data[ch * n + i];
                let kps = (0..5)
                    .map(|j| [(l(j) + cx) * 8.0, (l(5 + j) + cy) * 8.0])
                    .collect();
                v.push(Det {
                    score: s,
                    bbox: [x0, y0, x1 - x0, y1 - y0],
                    kps,
                });
            }
        }
        Ok(det::nms(v, 0.3))
    }
}

impl Candidate for Qc {
    fn name(&self) -> &'static str {
        "qualcomm"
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
        let dets = self.detect(pyr, t)?;
        let Some(d) = det::largest(&dets).cloned() else {
            return Ok(None);
        };
        let (all, ang) = self.fm.landmarks(pyr, d.bbox, t)?;
        Ok(Some(Face {
            score: d.score,
            presence: None,
            bbox: d.bbox,
            pts: kept(&all),
            n_faces: Some(dets.len() as u32),
            det_kps: d.kps,
            direct: Some(ang),
            ..Default::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::npy_count;

    #[test]
    fn npy_shapes() {
        let h = "{'descr': '<f4', 'fortran_order': False, 'shape': (204,), }";
        assert_eq!(npy_count(h), Some(204));
        let h = "{'descr': '<f4', 'fortran_order': False, 'shape': (204, 219), }";
        assert_eq!(npy_count(h), Some(204 * 219));
        let h = "{'descr': '<f4', 'fortran_order': False, 'shape': (), }";
        assert_eq!(npy_count(h), Some(1));
        // Reversed delimiters: no shape, not a panic.
        let h = "{'descr': '<f4', 'fortran_order': False, 'shape': )(204, }";
        assert_eq!(npy_count(h), None);
    }
}
