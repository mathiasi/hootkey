// SPDX-License-Identifier: GPL-3.0-or-later
//! Hand labels for blind windows (docs/plans/M5.md, "What counts as truth"):
//! which of the merge's hints there are on a control, for apps whose
//! accessibility can't say. Boxes only, with no name or text.
//!
//! A hint is on the smallest label that holds its click point, of the window
//! that shows there:
//! - on a control: **right**, or a **second** hint if the control has one;
//! - on something the labeller couldn't tell: neither right nor wrong;
//! - on none: on **nothing**.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hootkey_core::Point;
use hootkey_core::merge::{Area, VisionBox};
use serde::{Deserialize, Serialize};

use crate::masks::Gaps;
use crate::run::Loaded;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Labels {
    pub labels: Vec<Label>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Label {
    /// The dataset's folder.
    pub run: String,
    pub image_id: u32,
    /// Index into the dataset's windows.
    pub window: usize,
    /// `[x, y, width, height]` in the image's pixels.
    pub bbox: [i64; 4],
    /// Certainly a control. If not, it counts for neither side.
    pub sure: bool,
    /// A kind to group by, such as `toolbar`.
    #[serde(default)]
    pub tag: String,
}

impl Label {
    fn contains(&self, p: Point) -> bool {
        let [x, y, w, h] = self.bbox;
        let (px, py) = (i64::from(p.x), i64::from(p.y));
        px >= x && px < x + w && py >= y && py < y + h
    }

    /// Whether its window shows in a gap anywhere in it, so that a hint could
    /// be on it.
    fn reachable(&self, gaps: &Gaps) -> bool {
        let [x, y, w, h] = self.bbox;
        let (x1, y1) = (gaps.owner.w as i64, gaps.owner.h as i64);
        (y.max(0)..(y + h).min(y1)).any(|py| {
            (x.max(0)..(x + w).min(x1)).any(|px| {
                let p = Point::new(px as i32, py as i32);
                gaps.owner.get(p.x, p.y) == Some(self.window) && gaps.contains(p)
            })
        })
    }

    fn area(&self) -> i64 {
        self.bbox[2] * self.bbox[3]
    }
}

/// Counts for the labelled windows of one image, one app or all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blind {
    pub controls: usize,
    /// Controls at least partly in a gap. The merge drops a box on any other,
    /// whatever finds it.
    pub in_gap: usize,
    /// Controls with a hint on them.
    pub right: usize,
    /// Further hints on those.
    pub second: usize,
    /// Hints on nothing that clicks.
    pub nothing: usize,
    /// Hints on what the labeller couldn't tell.
    pub unclear: usize,
}

impl Blind {
    pub fn add(&mut self, o: &Blind) {
        self.controls += o.controls;
        self.in_gap += o.in_gap;
        self.right += o.right;
        self.second += o.second;
        self.nothing += o.nothing;
        self.unclear += o.unclear;
    }
}

/// One image's counts per labelled window, and per window and tag the
/// controls and how many of them have a hint.
pub type Scored = (
    BTreeMap<usize, Blind>,
    BTreeMap<(usize, String), (usize, usize)>,
);

impl Labels {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// An error if a label is for an image or a window that `loaded` doesn't
    /// have: a misspelt run would otherwise only lower the counts.
    pub fn check(&self, loaded: &[Loaded]) -> Result<(), String> {
        for l in &self.labels {
            let known = loaded.iter().any(|d| {
                d.label == l.run
                    && l.window < d.ds.windows.len()
                    && d.ds.images.iter().any(|i| i.id == l.image_id)
            });
            if !known {
                return Err(format!(
                    "--labels: a label for window {} on image {} of {}, which isn't in this run",
                    l.window, l.image_id, l.run
                ));
            }
        }
        Ok(())
    }

    /// The hints `kept` of `boxes` on one image. A hint in a window without
    /// labels isn't counted.
    pub fn score(
        &self,
        run: &str,
        image_id: u32,
        gaps: &Gaps,
        boxes: &[VisionBox],
        kept: &[usize],
    ) -> Scored {
        let labels: Vec<&Label> = self
            .labels
            .iter()
            .filter(|l| l.run == run && l.image_id == image_id)
            .collect();
        let mut per: BTreeMap<usize, Blind> = BTreeMap::new();
        let mut tags: BTreeMap<(usize, String), (usize, usize)> = BTreeMap::new();
        for l in &labels {
            let w = per.entry(l.window).or_default();
            if l.sure {
                w.controls += 1;
                w.in_gap += usize::from(l.reachable(gaps));
                tags.entry((l.window, l.tag.clone())).or_default().0 += 1;
            }
        }
        let mut hinted = BTreeSet::new();
        for &k in kept {
            let p = boxes[k].click_point;
            let Some(shown) = gaps.owner.get(p.x, p.y) else {
                continue;
            };
            let Some(b) = per.get_mut(&shown) else {
                continue;
            };
            let on = labels
                .iter()
                .enumerate()
                .filter(|(_, l)| l.window == shown && l.contains(p))
                .min_by_key(|(_, l)| l.area());
            match on {
                None => b.nothing += 1,
                Some((_, l)) if !l.sure => b.unclear += 1,
                Some((i, l)) if hinted.insert(i) => {
                    b.right += 1;
                    tags.entry((l.window, l.tag.clone())).or_default().1 += 1;
                }
                Some(_) => b.second += 1,
            }
        }
        (per, tags)
    }
}

#[cfg(test)]
mod tests {
    use hootkey_a11y::geom::ScreenRect;
    use hootkey_core::Rect;

    use super::*;
    use crate::masks::Owner;

    fn label(window: usize, bbox: [i64; 4], sure: bool) -> Label {
        Label {
            run: "run".into(),
            image_id: 1,
            window,
            bbox,
            sure,
            tag: "icon".into(),
        }
    }

    fn at(x: i32, y: i32) -> VisionBox {
        VisionBox {
            bounds: Rect::new(x - 2, y - 2, 4, 4),
            click_point: Point::new(x, y),
            confidence: 0.9,
        }
    }

    /// Window 0 on the left half with labels, window 1 on the right without.
    /// Accessibility knows the left one's top 30 px.
    fn gaps() -> Gaps {
        let owner = Owner::new(
            ScreenRect::new(0, 0, 200, 100),
            &[
                ScreenRect::new(0, 0, 100, 100),
                ScreenRect::new(100, 0, 200, 100),
            ],
        );
        let known = (0..200 * 100)
            .map(|p| u8::from(p / 200 < 30 && p % 200 < 100))
            .collect();
        Gaps {
            owner,
            known,
            known_rects: vec![Rect::new(0, 0, 100, 30)],
        }
    }

    #[test]
    fn hints_are_right_second_on_nothing_or_unclear() {
        let l = Labels {
            labels: vec![
                label(0, [10, 10, 40, 20], true),
                label(0, [30, 12, 10, 10], true),
                label(0, [10, 60, 40, 20], false),
            ],
        };
        // On the first control twice, the small one in it, the unclear one,
        // nothing, and the window without labels.
        let boxes = [
            at(12, 15),
            at(48, 25),
            at(35, 15),
            at(20, 70),
            at(80, 90),
            at(150, 50),
        ];
        let (per, tags) = l.score("run", 1, &gaps(), &boxes, &[0, 1, 2, 3, 4, 5]);
        let want = Blind {
            controls: 2,
            in_gap: 0,
            right: 2,
            second: 1,
            nothing: 1,
            unclear: 1,
        };
        assert_eq!(per, BTreeMap::from([(0, want)]));
        assert_eq!(tags[&(0, "icon".to_string())], (2, 2));
    }

    #[test]
    fn hints_the_merge_dropped_and_other_images_labels_do_not_count() {
        let l = Labels {
            labels: vec![
                label(0, [10, 10, 40, 20], true),
                Label {
                    image_id: 2,
                    ..label(0, [60, 60, 20, 20], true)
                },
            ],
        };
        let (per, _) = l.score("run", 1, &gaps(), &[at(12, 15), at(70, 70)], &[1]);
        assert_eq!(
            (per[&0].controls, per[&0].right, per[&0].nothing),
            (1, 0, 1)
        );
    }

    #[test]
    fn a_hint_is_not_on_a_control_of_the_window_behind() {
        // Window 1's control reaches under window 0, which shows there.
        let l = Labels {
            labels: vec![
                label(0, [10, 60, 20, 20], true),
                label(1, [60, 60, 80, 20], true),
            ],
        };
        let (per, tags) = l.score("run", 1, &gaps(), &[at(70, 70)], &[0]);
        assert_eq!((per[&0].right, per[&0].nothing), (0, 1));
        assert_eq!(per[&1].right, 0);
        assert_eq!(tags[&(1, "icon".to_string())], (1, 0));
    }

    #[test]
    fn a_control_partly_in_a_gap_can_have_a_hint() {
        // Its middle, at y 25, is known. Its last 5 px aren't.
        let l = Labels {
            labels: vec![label(0, [10, 15, 40, 20], true)],
        };
        let (per, _) = l.score("run", 1, &gaps(), &[at(20, 32)], &[0]);
        assert_eq!((per[&0].in_gap, per[&0].right), (1, 1));
    }

    #[test]
    fn a_control_that_accessibility_covers_is_in_no_gap() {
        let l = Labels {
            labels: vec![
                label(0, [10, 5, 40, 20], true),
                label(0, [10, 60, 40, 20], true),
                label(0, [60, 60, 20, 20], false),
            ],
        };
        let (per, _) = l.score("run", 1, &gaps(), &[], &[]);
        assert_eq!((per[&0].controls, per[&0].in_gap), (2, 1));
    }
}
