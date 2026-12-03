// SPDX-License-Identifier: GPL-3.0-or-later
//! Recall and extras against accessibility (docs/PLAN.md, "Bench and
//! fixtures"):
//! - **recall:** targets with a detection's click point inside them. A
//!   target is an element M1 hints, smaller than a quarter of its window,
//!   at least half of it showing, and at least 6 logical px each way.
//! - **extras:** detections whose click point is in no element: neither a
//!   target nor anything known under Hootkey's rule. These are the hints nobody
//!   wants.
//!
//! A detection counts for the window that shows at its click point, and only
//! that window's elements can be found by it.

use std::collections::BTreeMap;

use hootkey_core::Point;
use hootkey_core::merge::VisionBox;
use serde::{Deserialize, Serialize};

use crate::coco::{Annotation, Dataset, Image};
use crate::masks::Owner;
use crate::rules::CHOSEN;

/// Counts for one image, one app or everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub targets: usize,
    /// Targets with an element detection's click point inside.
    pub found: usize,
    /// Element detections at or above the threshold.
    pub detections: usize,
    pub extras: usize,
    pub words: usize,
    /// Detections the merge keeps: the hints vision would add.
    pub hints: usize,
    /// Of those, in no element.
    pub hint_extras: usize,
    /// Targets a kept hint's click point is in. Only a blind window's can
    /// be: elsewhere targets are known, so the merge drops what's on them.
    pub hint_found: usize,
}

impl Score {
    pub fn add(&mut self, o: &Score) {
        self.targets += o.targets;
        self.found += o.found;
        self.detections += o.detections;
        self.extras += o.extras;
        self.words += o.words;
        self.hints += o.hints;
        self.hint_extras += o.hint_extras;
        self.hint_found += o.hint_found;
    }

    pub fn recall(&self) -> Option<f64> {
        (self.targets > 0).then(|| self.found as f64 / self.targets as f64)
    }
}

pub fn is_target(a: &Annotation, ds: &Dataset, img: &Image) -> bool {
    let Some(w) = ds.windows.get(a.window) else {
        return false;
    };
    let min = (6.0 * img.scale()).round() as i64;
    a.clickable
        && a.area < w.rect().area() / 4
        && a.shown >= 0.5
        && a.bbox[2] >= min
        && a.bbox[3] >= min
}

/// Something accessibility accounts for: a target, or known under
/// Hootkey's rule.
pub fn is_element(a: &Annotation, ds: &Dataset, img: &Image) -> bool {
    a.is_known(CHOSEN.key()) || is_target(a, ds, img)
}

fn inside(a: &Annotation, p: Point) -> bool {
    let [x, y, w, h] = a.bbox;
    let (px, py) = (i64::from(p.x), i64::from(p.y));
    px >= x && px < x + w && py >= y && py < y + h
}

/// One image's score, and per window. `boxes` are the element detections
/// in physical pixels, all of them; those under `threshold` are left out.
/// `kept` indexes the merge's hints into `boxes`.
pub fn image(
    ds: &Dataset,
    img: &Image,
    owner: &Owner,
    boxes: &[VisionBox],
    kept: &[usize],
    words: usize,
    threshold: f32,
) -> (Score, BTreeMap<usize, Score>) {
    let anns: Vec<&Annotation> = ds
        .annotations
        .iter()
        .filter(|a| a.image_id == img.id)
        .collect();
    let targets: Vec<&Annotation> = anns
        .iter()
        .copied()
        .filter(|a| is_target(a, ds, img))
        .collect();
    let elements: Vec<&Annotation> = anns
        .iter()
        .copied()
        .filter(|a| is_element(a, ds, img))
        .collect();
    let owner_at = |p: Point| owner.get(p.x, p.y);

    let mut per: BTreeMap<usize, Score> = BTreeMap::new();
    let mut total = Score {
        words,
        ..Score::default()
    };
    for t in &targets {
        per.entry(t.window).or_default().targets += 1;
        total.targets += 1;
    }
    let shown: Vec<&VisionBox> = boxes.iter().filter(|b| b.confidence >= threshold).collect();
    let on = |a: &Annotation, p: Point| owner_at(p) == Some(a.window) && inside(a, p);
    for t in &targets {
        if shown.iter().any(|b| on(t, b.click_point)) {
            per.entry(t.window).or_default().found += 1;
            total.found += 1;
        }
        if kept.iter().any(|&k| on(t, boxes[k].click_point)) {
            per.entry(t.window).or_default().hint_found += 1;
            total.hint_found += 1;
        }
    }
    for b in &shown {
        let Some(w) = owner_at(b.click_point) else {
            continue;
        };
        let s = per.entry(w).or_default();
        s.detections += 1;
        total.detections += 1;
        if !elements.iter().any(|a| on(a, b.click_point)) {
            s.extras += 1;
            total.extras += 1;
        }
    }
    for &k in kept {
        let p = boxes[k].click_point;
        let Some(w) = owner_at(p) else {
            continue;
        };
        let s = per.entry(w).or_default();
        s.hints += 1;
        total.hints += 1;
        if !elements.iter().any(|a| on(a, p)) {
            s.hint_extras += 1;
            total.hint_extras += 1;
        }
    }
    (total, per)
}

/// Each target of the image, by its index in `ds.annotations`, and
/// whether an element detection at the threshold has its click point in it.
pub fn targets_found(
    ds: &Dataset,
    img: &Image,
    owner: &Owner,
    boxes: &[VisionBox],
    threshold: f32,
) -> Vec<(usize, bool)> {
    ds.annotations
        .iter()
        .enumerate()
        .filter(|(_, a)| a.image_id == img.id && is_target(a, ds, img))
        .map(|(i, a)| {
            let found = boxes.iter().any(|b| {
                b.confidence >= threshold
                    && owner.get(b.click_point.x, b.click_point.y) == Some(a.window)
                    && inside(a, b.click_point)
            });
            (i, found)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use hootkey_core::Rect;

    use super::*;
    use crate::coco::Window;

    fn ann(window: usize, bbox: [i64; 4], clickable: bool, known: &[&str]) -> Annotation {
        Annotation {
            image_id: 1,
            window,
            bbox,
            area: bbox[2] * bbox[3],
            clickable,
            known: known.iter().map(|k| (*k).to_string()).collect(),
            shown: 1.0,
            ..Annotation::default()
        }
    }

    fn vb(x: i32, y: i32) -> VisionBox {
        VisionBox {
            bounds: Rect::new(x - 5, y - 5, 10, 10),
            click_point: Point::new(x, y),
            confidence: 0.8,
        }
    }

    fn setup(annotations: Vec<Annotation>) -> (Dataset, Image, Owner) {
        let img = Image {
            id: 1,
            width: 200,
            height: 100,
            monitor_rect: [0, 0, 200, 100],
            dpi: 96,
            ..Image::default()
        };
        let ds = Dataset {
            images: vec![img.clone()],
            annotations,
            windows: vec![Window {
                exe: "a.exe".into(),
                rect: [0, 0, 200, 100],
                ..Window::default()
            }],
            ..Dataset::default()
        };
        let owner = Owner::new(img.rect(), &[ds.windows[0].rect()]);
        (ds, img, owner)
    }

    #[test]
    fn a_detection_on_a_button_finds_it_and_one_on_nothing_is_an_extra() {
        let (ds, img, owner) = setup(vec![
            ann(0, [10, 10, 40, 20], true, &[CHOSEN.key()]),
            ann(0, [100, 10, 40, 20], false, &[CHOSEN.key()]),
        ]);
        let boxes = [vb(20, 20), vb(110, 20), vb(170, 80)];
        let (s, _) = image(&ds, &img, &owner, &boxes, &[], 0, 0.5);
        assert_eq!((s.targets, s.found, s.detections, s.extras), (1, 1, 3, 1));
    }

    #[test]
    fn weak_detections_are_left_out() {
        let (ds, img, owner) = setup(vec![ann(0, [10, 10, 40, 20], true, &[])]);
        let mut b = vb(20, 20);
        b.confidence = 0.3;
        let (s, _) = image(&ds, &img, &owner, &[b], &[], 0, 0.5);
        assert_eq!((s.found, s.detections), (0, 0));
    }

    #[test]
    fn a_large_clickable_is_not_a_target_and_does_not_hide_extras() {
        // A group over the whole window with a pattern, as Slack has.
        let (ds, img, owner) = setup(vec![ann(0, [0, 0, 200, 100], true, &[])]);
        let (s, _) = image(&ds, &img, &owner, &[vb(50, 50)], &[0], 0, 0.5);
        assert_eq!((s.targets, s.extras, s.hints, s.hint_extras), (0, 1, 1, 1));
    }

    #[test]
    fn a_hint_on_a_blind_windows_button_finds_it() {
        let (ds, img, owner) = setup(vec![ann(0, [10, 10, 40, 20], true, &[CHOSEN.key()])]);
        let (s, _) = image(&ds, &img, &owner, &[vb(20, 20)], &[0], 0, 0.5);
        assert_eq!((s.hint_found, s.hint_extras), (1, 0));
    }
}
