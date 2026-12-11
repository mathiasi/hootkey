// SPDX-License-Identifier: GPL-3.0-or-later
//! YuNet's outputs as face boxes (D-066): OpenCV's model zoo's
//! `face_detection_yunet_2026may.onnx`, decoded as OpenCV's
//! `FaceDetectorYN` does and as Spike N did. Per stride of 8, 16 and 32:
//! `cls` and `obj`, already through a sigmoid, one per cell; `bbox`, four
//! per cell; and `kps`, ten per cell, which gaze doesn't use. Then greedy
//! non-maximum suppression, and the largest face wins (M4).

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::face::FaceBox;

/// A face's score must reach this, as Spike N had it.
pub const SCORE: f32 = 0.6;
/// A box that overlaps a better one by more than this is the same face.
pub const OVERLAP: f32 = 0.3;
const STRIDES: [usize; 3] = [8, 16, 32];

/// A face YuNet found, in the pixels of the image it was given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    pub score: f32,
    pub face_box: FaceBox,
}

/// One of a model's outputs, by its name.
#[derive(Clone, Copy, Debug)]
pub struct Output<'a> {
    pub name: &'a str,
    pub data: &'a [f32],
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum DecodeError {
    #[error("YuNet gave no {0} output")]
    Missing(String),
    #[error("YuNet's {name} output has {have} values; a {w}×{h} input needs {need}")]
    Short {
        name: String,
        have: usize,
        need: usize,
        w: usize,
        h: usize,
    },
}

const KINDS: [&str; 4] = ["cls", "obj", "bbox", "kps"];

/// Whether the outputs carry YuNet's names, such as `cls_8`. Decided once
/// for the whole set: a named set missing one isn't read by place.
fn named(outputs: &[Output<'_>]) -> bool {
    outputs.iter().any(|o| {
        KINDS
            .iter()
            .any(|k| STRIDES.iter().any(|s| o.name == format!("{k}_{s}")))
    })
}

/// The output called `name` in a named set, else the one at `index`: the
/// order the model's file lists them in, cls, obj, bbox, then kps.
fn pick<'a>(outputs: &[Output<'a>], named: bool, name: &str, index: usize) -> Option<Output<'a>> {
    if named {
        outputs.iter().find(|o| o.name == name).copied()
    } else {
        outputs.get(index).copied()
    }
}

/// The faces in YuNet's outputs for a `w`×`h` input, best first, with
/// overlapping boxes merged.
pub fn decode(outputs: &[Output<'_>], w: usize, h: usize) -> Result<Vec<Detection>, DecodeError> {
    let mut found = Vec::new();
    let named = named(outputs);
    for (i, s) in STRIDES.into_iter().enumerate() {
        let get = |kind: &str, base: usize, per_cell: usize| {
            let name = format!("{kind}_{s}");
            let o = pick(outputs, named, &name, base + i)
                .ok_or_else(|| DecodeError::Missing(name.clone()))?;
            let need = per_cell * (w / s) * (h / s);
            if o.data.len() < need {
                return Err(DecodeError::Short {
                    name,
                    have: o.data.len(),
                    need,
                    w,
                    h,
                });
            }
            Ok(o.data)
        };
        let (cls, obj, bbox) = (get("cls", 0, 1)?, get("obj", 3, 1)?, get("bbox", 6, 4)?);
        let cols = w / s;
        let sf = s as f32;
        for r in 0..h / s {
            for c in 0..cols {
                let k = r * cols + c;
                let score = (cls[k].clamp(0.0, 1.0) * obj[k].clamp(0.0, 1.0)).sqrt();
                // A NaN would pass the threshold and could win the merge.
                if !score.is_finite() || score < SCORE {
                    continue;
                }
                let b = &bbox[4 * k..4 * k + 4];
                let (cx, cy) = ((c as f32 + b[0]) * sf, (r as f32 + b[1]) * sf);
                let (bw, bh) = (b[2].exp() * sf, b[3].exp() * sf);
                let face_box = FaceBox {
                    x: cx - bw / 2.0,
                    y: cy - bh / 2.0,
                    width: bw,
                    height: bh,
                };
                if [face_box.x, face_box.y, bw, bh]
                    .iter()
                    .all(|v| v.is_finite())
                {
                    found.push(Detection { score, face_box });
                }
            }
        }
    }
    Ok(merge(found))
}

/// The share of the two boxes' union that they share.
pub fn overlap(a: &FaceBox, b: &FaceBox) -> f32 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let union = a.width * a.height + b.width * b.height - inter;
    if union > 0.0 { inter / union } else { 0.0 }
}

/// Greedy non-maximum suppression: the best first, then each box that
/// overlaps one already kept by more than [`OVERLAP`] is dropped.
fn merge(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for d in found {
        if kept
            .iter()
            .all(|k| overlap(&k.face_box, &d.face_box) <= OVERLAP)
        {
            kept.push(d);
        }
    }
    kept
}

/// With more than one face, the largest is used (M4): most likely the
/// user's, as in Spike N's second pass.
pub fn largest(found: &[Detection]) -> Option<&Detection> {
    found.iter().max_by(|a, b| {
        (a.face_box.width * a.face_box.height).total_cmp(&(b.face_box.width * b.face_box.height))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// YuNet's outputs for a 64×64 input with one face in stride 8's cell
    /// at row 2, column 3, and another, weaker and overlapping, beside it.
    fn outputs() -> Vec<(String, Vec<f32>)> {
        let mut v = Vec::new();
        for s in STRIDES {
            let n = (64 / s) * (64 / s);
            v.push((format!("cls_{s}"), vec![0.0; n]));
            v.push((format!("obj_{s}"), vec![0.0; n]));
            v.push((format!("bbox_{s}"), vec![0.0; 4 * n]));
            v.push((format!("kps_{s}"), vec![0.0; 10 * n]));
        }
        // Order as the file lists them: cls, obj, bbox, kps per stride.
        v.sort_by_key(|(name, _)| {
            let kind = ["cls", "obj", "bbox", "kps"]
                .iter()
                .position(|k| name.starts_with(k))
                .unwrap();
            let s: usize = name.rsplit('_').next().unwrap().parse().unwrap();
            (kind, s)
        });
        let set = |v: &mut Vec<(String, Vec<f32>)>, name: &str, i: usize, x: f32| {
            v.iter_mut().find(|(n, _)| n == name).unwrap().1[i] = x;
        };
        let cell = 2 * 8 + 3;
        set(&mut v, "cls_8", cell, 0.9);
        set(&mut v, "obj_8", cell, 1.0);
        // Centre a quarter cell right and down; 4 cells wide, 2 high.
        for (k, x) in [0.25, 0.25, 4f32.ln(), 2f32.ln()].into_iter().enumerate() {
            set(&mut v, "bbox_8", 4 * cell + k, x);
        }
        let next = cell + 1;
        set(&mut v, "cls_8", next, 0.7);
        set(&mut v, "obj_8", next, 0.7);
        for (k, x) in [0.0, 0.25, 4f32.ln(), 2f32.ln()].into_iter().enumerate() {
            set(&mut v, "bbox_8", 4 * next + k, x);
        }
        v
    }

    fn view(v: &[(String, Vec<f32>)]) -> Vec<Output<'_>> {
        v.iter().map(|(name, data)| Output { name, data }).collect()
    }

    #[test]
    fn a_face_is_decoded_from_its_cell() {
        let v = outputs();
        let found = decode(&view(&v), 64, 64).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        let d = found[0];
        assert!((d.score - 0.9f32.sqrt()).abs() < 1e-6);
        // Centre (3.25, 2.25) cells, 32 by 16 pixels.
        let b = d.face_box;
        assert!((b.x - (26.0 - 16.0)).abs() < 1e-4, "{b:?}");
        assert!((b.y - (18.0 - 8.0)).abs() < 1e-4, "{b:?}");
        assert!((b.width - 32.0).abs() < 1e-4 && (b.height - 16.0).abs() < 1e-4);
    }

    #[test]
    fn outputs_are_found_by_place_when_unnamed() {
        let v: Vec<(String, Vec<f32>)> = outputs()
            .into_iter()
            .enumerate()
            .map(|(i, (_, d))| (format!("out{i}"), d))
            .collect();
        assert_eq!(decode(&view(&v), 64, 64).unwrap().len(), 1);
    }

    #[test]
    fn a_missing_or_short_output_is_an_error() {
        let mut v = outputs();
        v.retain(|(n, _)| n != "obj_16");
        v.truncate(4);
        assert!(matches!(
            decode(&view(&v), 64, 64),
            Err(DecodeError::Missing(_))
        ));
        // A named set missing one isn't read by place, where another
        // output would stand in for it.
        let mut v = outputs();
        v.retain(|(n, _)| n != "obj_32");
        assert_eq!(
            decode(&view(&v), 64, 64),
            Err(DecodeError::Missing("obj_32".into()))
        );
        let mut v = outputs();
        v.iter_mut().find(|(n, _)| n == "bbox_32").unwrap().1.pop();
        assert!(matches!(
            decode(&view(&v), 64, 64),
            Err(DecodeError::Short { .. })
        ));
    }

    #[test]
    fn weak_and_nan_scores_are_left_out() {
        let mut v = outputs();
        for (n, d) in &mut v {
            if n == "obj_8" {
                d[2 * 8 + 3] = f32::NAN;
                d[2 * 8 + 4] = 0.1;
            }
        }
        assert!(decode(&view(&v), 64, 64).unwrap().is_empty());
    }

    #[test]
    fn the_largest_face_wins() {
        let at = |x: f32, side: f32, score: f32| Detection {
            score,
            face_box: FaceBox {
                x,
                y: 0.0,
                width: side,
                height: side,
            },
        };
        let found = merge(vec![
            at(0.0, 10.0, 0.9),
            at(100.0, 30.0, 0.7),
            at(2.0, 10.0, 0.8),
        ]);
        assert_eq!(found.len(), 2, "the overlapping weaker box goes");
        assert_eq!(largest(&found).unwrap().face_box.x, 100.0);
        assert_eq!(largest(&[]), None);
        let a = at(0.0, 10.0, 1.0).face_box;
        let b = at(5.0, 10.0, 1.0).face_box;
        assert!((overlap(&a, &b) - 1.0 / 3.0).abs() < 1e-6);
    }
}
