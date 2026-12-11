// SPDX-License-Identifier: GPL-3.0-or-later
//! What the detectors share: a detection, overlap, NMS, and picking the
//! face to use. Platform-free.

#[derive(Clone, Debug)]
pub struct Det {
    pub score: f32,
    /// x, y, w, h in the frame's pixels.
    pub bbox: [f32; 4],
    /// The detector's keypoints, in the frame's pixels.
    pub kps: Vec<[f32; 2]>,
}

pub fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let uni = a[2] * a[3] + b[2] * b[3] - inter;
    if uni <= 0.0 { 0.0 } else { inter / uni }
}

/// Greedy NMS: the best first, then each that overlaps a kept one by more
/// than `thresh` is dropped.
pub fn nms(mut v: Vec<Det>, thresh: f32) -> Vec<Det> {
    v.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Det> = Vec::new();
    for d in v {
        if keep.iter().all(|k| iou(&k.bbox, &d.bbox) <= thresh) {
            keep.push(d);
        }
    }
    keep
}

/// M4: with more than one face, the largest is used.
pub fn largest(v: &[Det]) -> Option<&Det> {
    v.iter()
        .max_by(|a, b| (a.bbox[2] * a.bbox[3]).total_cmp(&(b.bbox[2] * b.bbox[3])))
}

/// Orders a pair of points left to right in the image.
pub fn lr(a: [f32; 2], b: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    if a[0] <= b[0] { (a, b) } else { (b, a) }
}

pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x.clamp(-100.0, 100.0)).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(score: f32, x: f32) -> Det {
        Det {
            score,
            bbox: [x, 0.0, 10.0, 10.0],
            kps: vec![],
        }
    }

    #[test]
    fn nms_keeps_the_best_of_overlapping_boxes() {
        let kept = nms(vec![d(0.7, 1.0), d(0.9, 0.0), d(0.8, 50.0)], 0.3);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].score, 0.9);
        assert_eq!(kept[1].score, 0.8);
        assert!((iou(&[0.0, 0.0, 10.0, 10.0], &[5.0, 0.0, 10.0, 10.0]) - 1.0 / 3.0).abs() < 1e-6);
    }
}
