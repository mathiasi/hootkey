// SPDX-License-Identifier: GPL-3.0-or-later
//! The corpus format: COCO JSON (the brief's format), with Hootkey's own
//! fields beside COCO's. One file holds a run's monitors, or the fixtures.
//!
//! Executable names, window classes, rectangles, control types and flags:
//! never titles, element names or text.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use hootkey_a11y::geom::ScreenRect;
use serde::{Deserialize, Serialize};

use hootkey_a11y::clickable::{Kind, control_type};

use crate::rules::{CATEGORIES, Rule};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Dataset {
    pub info: Info,
    pub images: Vec<Image>,
    pub annotations: Vec<Annotation>,
    pub categories: Vec<Category>,
    /// Every window that showed, topmost first.
    #[serde(default)]
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Info {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub unix_time: u64,
    /// The windows changed while they were walked.
    #[serde(default)]
    pub changed_during_walks: bool,
    /// The rules whose keys `known` may hold.
    #[serde(default)]
    pub rules: Vec<String>,
}

/// One monitor's screenshot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub id: u32,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    /// `[left, top, right, bottom]` in global physical pixels.
    pub monitor_rect: [i32; 4],
    pub dpi: u32,
    #[serde(default)]
    pub primary: bool,
}

impl Image {
    pub fn rect(&self) -> ScreenRect {
        let r = self.monitor_rect;
        ScreenRect::new(r[0], r[1], r[2], r[3])
    }

    /// Physical pixels per logical one.
    pub fn scale(&self) -> f64 {
        f64::from(self.dpi.max(1)) / 96.0
    }
}

/// One accessibility element, clipped to its window and its monitor, in
/// the monitor's own pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub image_id: u32,
    pub category_id: u32,
    /// `[x, y, width, height]`.
    pub bbox: [i64; 4],
    pub area: i64,
    #[serde(default)]
    pub iscrowd: u8,
    /// Index into [`Dataset::windows`].
    pub window: usize,
    /// UI Automation's control type. On the Mac, the one of its kind
    /// ([`crate::collect::control_type_of`]), with its own role in `role`.
    pub control_type: i32,
    /// The Mac's role, with its subrole after a `/` where it has one, such
    /// as `AXRow/AXOutlineRow`. Empty on Windows.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// M1 gives it a hint.
    pub clickable: bool,
    /// No smaller element lies inside it.
    pub leaf: bool,
    /// The rules that count it as known, by key.
    pub known: Vec<String>,
    /// The share of it that its window shows, 0–1.
    pub shown: f64,
}

impl Annotation {
    /// The box in the image's pixels, as left, top, right, bottom.
    pub fn rect(&self) -> ScreenRect {
        let [x, y, w, h] = self.bbox;
        let c = |v: i64| i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX });
        ScreenRect::new(c(x), c(y), c(x + w), c(y + h))
    }

    pub fn is_known(&self, rule: &str) -> bool {
        self.known.iter().any(|k| k == rule)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub id: u32,
    pub name: String,
    pub supercategory: String,
}

/// The categories in [`CATEGORIES`]'s order, counting from 1.
pub fn categories() -> Vec<Category> {
    CATEGORIES
        .iter()
        .enumerate()
        .map(|(i, name)| Category {
            id: i as u32 + 1,
            name: (*name).into(),
            supercategory: if i < 11 { "clickable" } else { "known" }.into(),
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub z: usize,
    pub exe: String,
    #[serde(default)]
    pub class: String,
    /// `[left, top, right, bottom]` in global physical pixels.
    pub rect: [i32; 4],
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub visible_px: u64,
    /// Known pixels per rule.
    #[serde(default)]
    pub known_px: BTreeMap<String, u64>,
    /// Accessibility sees nothing of it, as on a canvas: its annotations are
    /// what it would report if it did, so they are the truth for scoring,
    /// but none is known.
    #[serde(default)]
    pub blind: bool,
}

impl Window {
    pub fn rect(&self) -> ScreenRect {
        let r = self.rect;
        ScreenRect::new(r[0], r[1], r[2], r[3])
    }
}

pub fn load(path: &Path) -> Result<Dataset, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut ds: Dataset =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    add_rule_d(&mut ds);
    Ok(ds)
}

/// Rule D's key on annotations collected before it (D-047). C counts a
/// leaf of no named kind without an action only as a small leaf, and D
/// doesn't, so D is C less those: exact from what was stored.
pub fn add_rule_d(ds: &mut Dataset) {
    let (c, d) = (Rule::Text.key(), Rule::Named.key());
    if ds.info.rules.iter().any(|r| r == d) {
        return;
    }
    for a in &mut ds.annotations {
        let unnamed = control_type::kind(a.control_type) == Kind::Other && !a.clickable;
        if a.is_known(c) && !unnamed {
            a.known.push(d.into());
        }
    }
    ds.info.rules.push(d.into());
}

pub fn save(path: &Path, ds: &Dataset) -> Result<(), String> {
    let text = serde_json::to_string(ds).map_err(|e| e.to_string())?;
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spike_f_annotations_still_read() {
        // One annotation as Spike F's `collect` wrote it.
        let json = r#"{"area":122880,"bbox":[0,1392,2560,48],"category_id":15,
            "clickable":false,"control_type":50033,"id":1,"image_id":1,
            "iscrowd":0,"known":[],"leaf":false,"shown":1.0,"window":1}"#;
        let a: Annotation = serde_json::from_str(json).unwrap();
        assert_eq!(a.rect(), ScreenRect::new(0, 1392, 2560, 1440));
        assert!(!a.is_known("c-text"));
    }

    #[test]
    fn rule_d_is_added_to_old_annotations_as_c_less_unnamed_leaves() {
        let ann = |control_type, clickable| Annotation {
            control_type,
            clickable,
            leaf: true,
            known: vec!["a-leaf".into(), "c-text".into()],
            ..Annotation::default()
        };
        let mut ds = Dataset {
            info: Info {
                rules: vec!["c-text".into()],
                ..Info::default()
            },
            annotations: vec![
                ann(control_type::PANE, false),
                ann(control_type::PANE, true),
                ann(control_type::TEXT, false),
                Annotation::default(),
            ],
            ..Dataset::default()
        };
        add_rule_d(&mut ds);
        let d: Vec<bool> = ds
            .annotations
            .iter()
            .map(|a| a.is_known("d-named"))
            .collect();
        assert_eq!(d, vec![false, true, true, false]);
        assert!(ds.info.rules.contains(&"d-named".to_string()));
        // Once there, it is left alone.
        ds.annotations[0].known.push("d-named".into());
        add_rule_d(&mut ds);
        assert!(ds.annotations[0].is_known("d-named"));
    }

    #[test]
    fn a_window_is_not_blind_unless_it_says_so() {
        let json = r#"{"z":0,"exe":"a.exe","class":"c","rect":[0,0,10,10],"outcome":"ok","visible_px":100}"#;
        let w: Window = serde_json::from_str(json).unwrap();
        assert!(!w.blind);
    }
}
