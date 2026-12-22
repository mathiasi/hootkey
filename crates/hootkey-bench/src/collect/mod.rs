// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey-bench collect`, on Windows and the Mac, only when the user runs
//! it: saves each monitor as PNG, every element of every visible window as
//! a COCO box with the rules that count it as known, and pictures of the
//! gaps under each rule, into a new folder of the git-ignored
//! `corpus/local/` (docs/PLAN.md, open question 3; M3 plan, open question
//! 12). Moved here from Spike F's tool.
//!
//! The walks use Hootkey's own (`hootkey_a11y::win::inspect`,
//! `hootkey_a11y::mac::inspect`). The annotations carry executable names,
//! window classes or subroles, rectangles, control types, the Mac's roles
//! and flags: never titles, element names or text.
//!
//! This part is platform-free: building the annotations from a walk.

#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(windows)]
pub mod win;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use hootkey_a11y::clickable::{Kind, RawElement, control_type as ct};
use hootkey_a11y::geom::ScreenRect;
use hootkey_core::Role;

use crate::coco::{self, Annotation, Dataset, Image, Info, Window};
use crate::image::Bgra;
use crate::masks::{Gaps, Owner};
use crate::rules::{self, RULES, category, counts};

/// One visible window and its newest good walk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Walked {
    pub exe: String,
    pub class: String,
    pub rect: ScreenRect,
    pub foreground: bool,
    /// `ok`, `timeout`, `failed` or `hung`: the last walk's.
    pub outcome: String,
    pub elements: Vec<RawElement>,
    /// Each element's UI Automation control type, in the same order. On
    /// the Mac, its kind's ([`control_type_of`]).
    pub control_types: Vec<i32>,
    /// On the Mac, each element's role, in the same order; empty on
    /// Windows.
    pub roles: Vec<String>,
}

/// The control type of `kind`, for a platform without UI Automation, so
/// that the corpus's rules and categories, which read control types, see
/// what Hootkey's provider saw: `control_type::kind` gives `kind` back.
pub fn control_type_of(kind: Kind) -> i32 {
    match kind {
        Kind::Interactive(role) => match role {
            Role::Button => ct::BUTTON,
            Role::Link => ct::HYPERLINK,
            Role::MenuItem => ct::MENU_ITEM,
            Role::Tab => ct::TAB_ITEM,
            Role::CheckBox => ct::CHECK_BOX,
            Role::RadioButton => ct::RADIO_BUTTON,
            Role::ComboBox => ct::COMBO_BOX,
            Role::Edit => ct::EDIT,
            Role::ListItem => ct::LIST_ITEM,
            Role::TreeItem => ct::TREE_ITEM,
            Role::Other => ct::HEADER_ITEM,
        },
        Kind::Text => ct::TEXT,
        Kind::Edit => ct::EDIT,
        Kind::Image => ct::IMAGE,
        Kind::Document => ct::DOCUMENT,
        Kind::Other => ct::PANE,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub rect: ScreenRect,
    pub dpi: u32,
    pub primary: bool,
}

pub fn image_file(i: usize) -> String {
    format!("m{i}.png")
}

/// The annotations for `windows` (topmost first) over `monitors` (left to
/// right): every element with some of it showing, clipped to its window and
/// monitor, in the monitor's own pixels (D-001).
pub fn dataset(
    label: &str,
    unix_time: u64,
    changed_during_walks: bool,
    monitors: &[Monitor],
    windows: &[Walked],
) -> Dataset {
    let rects: Vec<ScreenRect> = windows.iter().map(|w| w.rect).collect();
    let prepared: Vec<Vec<rules::Prepared>> = windows
        .iter()
        .map(|w| rules::prepare(&w.elements, w.rect))
        .collect();
    let mut images = Vec::new();
    let mut annotations = Vec::new();
    let mut visible = vec![0u64; windows.len()];
    for (mi, m) in monitors.iter().enumerate() {
        let r = m.rect;
        images.push(Image {
            id: mi as u32 + 1,
            file_name: image_file(mi),
            width: r.width() as u32,
            height: r.height() as u32,
            monitor_rect: [r.left, r.top, r.right, r.bottom],
            dpi: m.dpi,
            primary: m.primary,
        });
        let owner = Owner::new(r, &rects);
        for (wi, v) in visible.iter_mut().enumerate() {
            *v += owner.shown(wi, &rects[wi]);
        }
        for (wi, elements) in prepared.iter().enumerate() {
            for e in elements {
                let Some(c) = e.bounds.intersect(&r) else {
                    continue;
                };
                let seen = owner.shown(wi, &c);
                if seen == 0 {
                    continue;
                }
                annotations.push(Annotation {
                    id: annotations.len() as u64 + 1,
                    image_id: mi as u32 + 1,
                    category_id: category(e),
                    bbox: [
                        i64::from(c.left - r.left),
                        i64::from(c.top - r.top),
                        c.width(),
                        c.height(),
                    ],
                    area: c.area(),
                    iscrowd: 0,
                    window: wi,
                    control_type: windows[wi].control_types.get(e.index).copied().unwrap_or(0),
                    role: windows[wi].roles.get(e.index).cloned().unwrap_or_default(),
                    clickable: e.clickable,
                    leaf: e.leaf,
                    known: RULES
                        .iter()
                        .filter(|rule| counts(**rule, e))
                        .map(|rule| rule.key().to_string())
                        .collect(),
                    shown: (seen as f64 / c.area() as f64 * 1000.0).round() / 1000.0,
                });
            }
        }
    }
    let mut ds = Dataset {
        info: Info {
            description:
                "Hootkey local corpus: accessibility boxes over screenshots. Never committed."
                    .into(),
            version: "bench-1".into(),
            label: label.into(),
            unix_time,
            changed_during_walks,
            rules: RULES.iter().map(|r| r.key().to_string()).collect(),
        },
        images,
        annotations,
        categories: coco::categories(),
        windows: windows
            .iter()
            .zip(&visible)
            .enumerate()
            .map(|(z, (w, &v))| window(z, w, v))
            .collect(),
    };
    count_known(&mut ds);
    ds
}

/// A walked window as the annotations have it, before its known pixels are
/// counted.
fn window(z: usize, w: &Walked, visible_px: u64) -> Window {
    Window {
        z,
        exe: w.exe.clone(),
        class: w.class.clone(),
        rect: [w.rect.left, w.rect.top, w.rect.right, w.rect.bottom],
        outcome: w.outcome.clone(),
        visible_px,
        known_px: BTreeMap::new(),
        blind: false,
    }
}

/// Known pixels per window and rule, from the masks.
fn count_known(ds: &mut Dataset) {
    for rule in RULES {
        let mut known = vec![0u64; ds.windows.len()];
        for img in &ds.images {
            let g = Gaps::new(ds, img, rule.key());
            for (p, &o) in g.owner.at.iter().enumerate() {
                if o != crate::masks::NOBODY && g.known[p] == 1 {
                    known[usize::from(o)] += 1;
                }
            }
        }
        for (w, k) in ds.windows.iter_mut().zip(known) {
            w.known_px.insert(rule.key().to_string(), k);
        }
    }
}

/// The corpus folder ignores everything in it, itself included, so its
/// pictures can't be committed even from a branch whose `.gitignore`
/// doesn't list it.
pub fn ensure_ignored(root: &Path) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let ignore = root.join(".gitignore");
    if !ignore.exists() {
        fs::write(
            &ignore,
            "# Screenshots of real apps: never committed (docs/PLAN.md).\n*\n",
        )
        .map_err(|e| format!("{}: {e}", ignore.display()))?;
    }
    Ok(())
}

/// Writes the screenshots, the annotations and the gap pictures under each
/// candidate rule into `dir`.
pub fn write(dir: &Path, ds: &Dataset, shots: &[Bgra]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let overlays = dir.join("overlays");
    fs::create_dir_all(&overlays).map_err(|e| format!("{}: {e}", overlays.display()))?;
    for (i, (img, px)) in ds.images.iter().zip(shots).enumerate() {
        crate::image::save_rgb(&dir.join(&img.file_name), px.w, px.h, &px.to_rgb())?;
        for rule in RULES.iter().skip(1) {
            let g = Gaps::new(ds, img, rule.key());
            crate::draw::gaps(&overlays.join(format!("m{i}-{}.png", rule.key())), px, &g)?;
        }
    }
    coco::save(&dir.join(crate::run::ANNOTATIONS), ds)
}

/// Letters, digits, `-` and `_`, so a label is safe in a file name.
pub fn clean(label: &str) -> String {
    let s: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    if s.is_empty() { "run".into() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(control_type: i32, l: i32, t: i32, r: i32, b: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(l, t, r, b),
            kind: ct::kind(control_type),
            enabled: true,
            has_action: false,
        }
    }

    #[test]
    fn covered_elements_are_left_out_and_the_rest_clipped_to_the_monitor() {
        let monitors = [
            Monitor {
                rect: ScreenRect::new(-100, 0, 0, 100),
                dpi: 96,
                primary: false,
            },
            Monitor {
                rect: ScreenRect::new(0, 0, 100, 100),
                dpi: 144,
                primary: true,
            },
        ];
        let windows = [
            Walked {
                exe: "top.exe".into(),
                class: "c".into(),
                rect: ScreenRect::new(-100, 0, -50, 100),
                foreground: true,
                outcome: "ok".into(),
                elements: vec![],
                control_types: vec![],
                roles: vec![],
            },
            Walked {
                exe: "app.exe".into(),
                class: "c".into(),
                rect: ScreenRect::new(-100, 0, 100, 100),
                foreground: false,
                outcome: "ok".into(),
                elements: vec![
                    // Under top.exe: left out.
                    el(ct::BUTTON, -90, 10, -60, 30),
                    // Across both monitors: one box on each.
                    el(ct::TEXT, -20, 50, 20, 60),
                ],
                control_types: vec![ct::BUTTON, ct::TEXT],
                roles: vec!["AXButton".into(), "AXStaticText".into()],
            },
        ];
        let ds = dataset("t", 0, false, &monitors, &windows);
        let boxes: Vec<(u32, [i64; 4])> = ds
            .annotations
            .iter()
            .map(|a| (a.image_id, a.bbox))
            .collect();
        assert_eq!(boxes, vec![(1, [80, 50, 20, 10]), (2, [0, 50, 20, 10])]);
        assert!(ds.annotations.iter().all(|a| a.is_known("c-text")));
        assert!(ds.annotations.iter().all(|a| a.control_type == ct::TEXT));
        assert!(ds.annotations.iter().all(|a| a.role == "AXStaticText"));
        assert_eq!(ds.windows[1].visible_px, 50 * 100 + 100 * 100);
        assert_eq!(ds.windows[1].known_px["c-text"], 2 * 20 * 10);
    }

    #[test]
    fn a_kinds_control_type_gives_the_kind_back() {
        let kinds = [
            Role::Button,
            Role::Link,
            Role::MenuItem,
            Role::Tab,
            Role::CheckBox,
            Role::RadioButton,
            Role::ComboBox,
            Role::ListItem,
            Role::TreeItem,
            Role::Other,
        ]
        .map(Kind::Interactive)
        .into_iter()
        .chain([
            Kind::Text,
            Kind::Edit,
            Kind::Image,
            Kind::Document,
            Kind::Other,
        ]);
        for k in kinds {
            assert_eq!(ct::kind(control_type_of(k)), k, "{k:?}");
        }
        // Edit is a kind of its own, never an interactive role.
        assert_eq!(
            ct::kind(control_type_of(Kind::Interactive(Role::Edit))),
            Kind::Edit
        );
    }

    #[test]
    fn labels_are_safe_file_names() {
        assert_eq!(clean("run 1/bambu"), "run-1-bambu");
        assert_eq!(clean(""), "run");
    }
}
