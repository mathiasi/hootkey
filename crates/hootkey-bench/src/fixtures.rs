// SPDX-License-Identifier: GPL-3.0-or-later
//! The committed fixtures: pages of our own, rendered by `scripts/
//! fixtures.ps1` in headless Chrome, light and dark, at 100% and 150%. Each
//! page writes its own truth: every element's box from the page's layout,
//! which is what Chrome gives its accessibility tree, and its kind. This
//! turns those into one COCO file, with the same rules as `collect`.
//!
//! The page drawn as normal elements is a window accessibility sees; the
//! one drawn on a canvas is a blind window: its truth is what it would
//! report if it were normal elements, and none of it is known.
//!
//! The Mac's fixtures, in a folder of their own ([`MAC`]), are the same
//! pages rendered at 2×, shown on a 2× display and captured by Hootkey's
//! own backend at points (`scripts/capture-run.sh fixtures`): the window
//! server's scaling is part of what they test (D-050).

use std::fs;
use std::path::Path;

use hootkey_a11y::clickable::{RawElement, control_type as ct};
use hootkey_a11y::geom::ScreenRect;
use serde::Deserialize;

use crate::coco::{self, Annotation, Dataset, Image, Info, Window};
use crate::rules::{self, DOCUMENT, IMAGE, RULES, category, counts};

/// The Mac's fixtures' folder, inside the fixtures'.
pub const MAC: &str = "mac";

/// What a page writes about itself.
#[derive(Clone, Debug, Deserialize)]
pub struct Raw {
    pub page: String,
    pub theme: String,
    pub dpr: f64,
    pub width: u32,
    pub height: u32,
    pub elements: Vec<RawBox>,
}

/// In physical pixels.
#[derive(Clone, Debug, Deserialize)]
pub struct RawBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(rename = "type")]
    pub kind: String,
}

impl Raw {
    /// The same page at one pixel per CSS pixel, as the Mac's capture
    /// delivers it from a display of any scale (D-050). Edges are rounded,
    /// as the page rounds them.
    pub fn at_points(&self) -> Self {
        let edge = |v: i32| (f64::from(v) / self.dpr).round() as i32;
        let size = |v: u32| (f64::from(v) / self.dpr).round() as u32;
        let elements = self.elements.iter().map(|b| {
            let (x, y) = (edge(b.x), edge(b.y));
            RawBox {
                x,
                y,
                w: edge(b.x + b.w) - x,
                h: edge(b.y + b.h) - y,
                kind: b.kind.clone(),
            }
        });
        Self {
            page: self.page.clone(),
            theme: self.theme.clone(),
            dpr: 1.0,
            width: size(self.width),
            height: size(self.height),
            elements: elements.collect(),
        }
    }
}

fn control_type(kind: &str) -> Result<i32, String> {
    Ok(match kind {
        "button" => ct::BUTTON,
        "link" => ct::HYPERLINK,
        "edit" => ct::EDIT,
        "checkbox" => ct::CHECK_BOX,
        "radio" => ct::RADIO_BUTTON,
        "combo" => ct::COMBO_BOX,
        "tab" => ct::TAB_ITEM,
        "list_item" => ct::LIST_ITEM,
        "menu_item" => ct::MENU_ITEM,
        "text" => ct::TEXT,
        "image" => IMAGE,
        "group" => ct::GROUP,
        "document" => DOCUMENT,
        other => return Err(format!("unknown element type {other:?}")),
    })
}

/// Images go side by side in global space, this far apart.
const SPACING: i32 = 10_000;

/// The dataset for `raws`, whose images are `<page>-<theme>-<percent>.png`.
pub fn dataset(raws: &[Raw]) -> Result<Dataset, String> {
    let mut images = Vec::new();
    let mut windows = Vec::new();
    let mut annotations = Vec::new();
    for (i, r) in raws.iter().enumerate() {
        let left = i as i32 * SPACING;
        let rect = ScreenRect::new(left, 0, left + r.width as i32, r.height as i32);
        images.push(Image {
            id: i as u32 + 1,
            file_name: file_name(r),
            width: r.width,
            height: r.height,
            monitor_rect: [rect.left, rect.top, rect.right, rect.bottom],
            dpi: (96.0 * r.dpr).round() as u32,
            primary: false,
        });
        windows.push(Window {
            z: i,
            exe: format!("fixture-{}", r.page),
            class: r.theme.clone(),
            rect: [rect.left, rect.top, rect.right, rect.bottom],
            outcome: "ok".into(),
            visible_px: rect.area() as u64,
            blind: r.page == "canvas",
            ..Window::default()
        });
        let control_types: Vec<i32> = r
            .elements
            .iter()
            .map(|b| control_type(&b.kind))
            .collect::<Result<_, String>>()?;
        let raw: Vec<RawElement> = r
            .elements
            .iter()
            .zip(&control_types)
            .map(|(b, &t)| RawElement {
                bounds: ScreenRect::new(left + b.x, b.y, left + b.x + b.w, b.y + b.h),
                kind: ct::kind(t),
                enabled: true,
                has_action: false,
            })
            .collect();
        for e in rules::prepare(&raw, rect) {
            let c = e.bounds;
            annotations.push(Annotation {
                id: annotations.len() as u64 + 1,
                image_id: i as u32 + 1,
                category_id: category(&e),
                bbox: [
                    i64::from(c.left - left),
                    i64::from(c.top),
                    c.width(),
                    c.height(),
                ],
                area: c.area(),
                iscrowd: 0,
                window: i,
                control_type: control_types[e.index],
                role: String::new(),
                clickable: e.clickable,
                leaf: e.leaf,
                known: RULES
                    .iter()
                    .filter(|rule| counts(**rule, &e))
                    .map(|rule| rule.key().to_string())
                    .collect(),
                shown: 1.0,
            });
        }
    }
    Ok(Dataset {
        info: Info {
            description: "Hootkey fixtures: our own pages, with the truth from their layout."
                .into(),
            version: "bench-1".into(),
            label: "fixtures".into(),
            unix_time: 0,
            changed_during_walks: false,
            rules: RULES.iter().map(|r| r.key().to_string()).collect(),
        },
        images,
        annotations,
        categories: coco::categories(),
        windows,
    })
}

pub fn file_name(r: &Raw) -> String {
    format!(
        "{}-{}-{}.png",
        r.page,
        r.theme,
        (r.dpr * 100.0).round() as u32
    )
}

/// What a page wrote about itself, from its file.
pub fn load_raw(path: &Path) -> Result<Raw, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads every `*.json` in `raw_dir`, sorted, and writes the fixtures'
/// annotations into `out_dir`, after checking each image is there and of
/// the size its page says.
pub fn assemble(raw_dir: &Path, out_dir: &Path) -> Result<usize, String> {
    let mut paths: Vec<_> = fs::read_dir(raw_dir)
        .map_err(|e| format!("{}: {e}", raw_dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    let mut raws = Vec::new();
    for p in &paths {
        let r = load_raw(p)?;
        let png = out_dir.join(file_name(&r));
        let img = crate::image::load(&png)?;
        if (img.w, img.h) != (r.width as usize, r.height as usize) {
            return Err(format!(
                "{}: {}×{}, the page says {}×{}",
                png.display(),
                img.w,
                img.h,
                r.width,
                r.height
            ));
        }
        raws.push(r);
    }
    let ds = dataset(&raws)?;
    coco::save(&out_dir.join(crate::run::ANNOTATIONS), &ds)?;
    Ok(raws.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(page: &str) -> Raw {
        Raw {
            page: page.into(),
            theme: "dark".into(),
            dpr: 1.5,
            width: 300,
            height: 200,
            elements: vec![
                RawBox {
                    x: 10,
                    y: 10,
                    w: 60,
                    h: 30,
                    kind: "button".into(),
                },
                RawBox {
                    x: 10,
                    y: 60,
                    w: 200,
                    h: 20,
                    kind: "text".into(),
                },
            ],
        }
    }

    #[test]
    fn a_canvas_page_is_blind_and_the_other_is_not() {
        let ds = dataset(&[raw("elements"), raw("canvas")]).unwrap();
        assert_eq!(ds.images[1].file_name, "canvas-dark-150.png");
        assert_eq!(ds.images[1].dpi, 144);
        assert_eq!(ds.images[1].monitor_rect, [SPACING, 0, SPACING + 300, 200]);
        assert!(!ds.windows[0].blind);
        assert!(ds.windows[1].blind);
        let second: Vec<_> = ds.annotations.iter().filter(|a| a.image_id == 2).collect();
        assert_eq!(second[0].bbox, [10, 10, 60, 30]);
        assert!(second[0].clickable && second[0].is_known("c-text"));
        assert!(!second[1].clickable && second[1].is_known("c-text"));
    }

    #[test]
    fn a_page_at_points_has_its_edges_rounded() {
        let mut r = raw("canvas");
        r.dpr = 2.0;
        r.elements[0] = RawBox {
            x: 11,
            y: 10,
            w: 60,
            h: 30,
            kind: "button".into(),
        };
        let p = r.at_points();
        assert_eq!((p.dpr, p.width, p.height), (1.0, 150, 100));
        let b = &p.elements[0];
        // 5.5 to 35.5, and 5 to 20.
        assert_eq!((b.x, b.y, b.w, b.h), (6, 5, 30, 15));
        assert_eq!(file_name(&p), "canvas-dark-100.png");
    }

    #[test]
    fn an_unknown_type_is_an_error() {
        let mut r = raw("elements");
        r.elements[0].kind = "slider".into();
        assert!(dataset(&[r]).is_err());
    }
}
