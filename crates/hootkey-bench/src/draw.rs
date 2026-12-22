// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures to look at, never committed for real apps: they are written
//! only into the folder given, which for a corpus is inside the git-ignored
//! `corpus/local/`.

use std::path::Path;

use hootkey_core::Rect;

use crate::coco::{Dataset, Image};
use crate::image::{self, Bgra};
use crate::masks::Gaps;
use crate::run::ImageResult;
use crate::score;

const GAP: [u8; 3] = [255, 0, 200];
const TARGET: [u8; 3] = [0, 200, 0];
const MISSED: [u8; 3] = [230, 0, 0];
const DETECTION: [u8; 3] = [0, 140, 255];
const HINT: [u8; 3] = [255, 140, 0];

/// Mixes `c` into the pixel at `share` of 256.
fn tint(rgb: &mut [u8], p: usize, c: [u8; 3], share: u16) {
    for k in 0..3 {
        let v = &mut rgb[p * 3 + k];
        *v = ((u16::from(*v) * (256 - share) + u16::from(c[k]) * share) >> 8) as u8;
    }
}

fn outline(rgb: &mut [u8], w: usize, h: usize, r: &Rect, c: [u8; 3], thick: i32) {
    let mut set = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            let p = (y as usize * w + x as usize) * 3;
            rgb[p..p + 3].copy_from_slice(&c);
        }
    };
    let (x0, y0) = (r.x, r.y);
    let (x1, y1) = (r.x + r.w as i32 - 1, r.y + r.h as i32 - 1);
    for t in 0..thick {
        for x in x0..=x1 {
            set(x, y0 + t);
            set(x, y1 - t);
        }
        for y in y0..=y1 {
            set(x0 + t, y);
            set(x1 - t, y);
        }
    }
}

/// The screenshot with the gaps under the run's rule tinted, accessibility's
/// targets in green if found and red if not, every element detection at
/// the threshold in thin blue, and the hints the merge keeps in thick
/// orange, a dot at each click point.
pub fn detections(
    path: &Path,
    px: &Bgra,
    ds: &Dataset,
    img: &Image,
    r: &ImageResult,
    threshold: f32,
) -> Result<(), String> {
    let (w, h) = (px.w, px.h);
    let mut rgb = px.to_rgb();
    gaps_into(&mut rgb, &r.gaps);
    for a in ds
        .annotations
        .iter()
        .filter(|a| a.image_id == img.id && score::is_target(a, ds, img))
    {
        let [x, y, bw, bh] = a.bbox;
        let rect = Rect::new(x as i32, y as i32, bw as u32, bh as u32);
        let found = r.boxes.iter().any(|b| {
            b.confidence >= threshold
                && rect.contains(b.click_point)
                && r.gaps.owner.get(b.click_point.x, b.click_point.y) == Some(a.window)
        });
        outline(
            &mut rgb,
            w,
            h,
            &rect,
            if found { TARGET } else { MISSED },
            1,
        );
    }
    for b in r.boxes.iter().filter(|b| b.confidence >= threshold) {
        outline(&mut rgb, w, h, &b.bounds, DETECTION, 1);
    }
    for &k in &r.kept {
        let b = &r.boxes[k];
        outline(&mut rgb, w, h, &b.bounds, HINT, 2);
        let dot = Rect::new(b.click_point.x - 2, b.click_point.y - 2, 5, 5);
        for t in 0..3 {
            let ring = Rect::new(dot.x + t, dot.y + t, 5 - 2 * t as u32, 5 - 2 * t as u32);
            outline(&mut rgb, w, h, &ring, HINT, 1);
        }
    }
    image::save_rgb(path, w, h, &rgb)
}

fn gaps_into(rgb: &mut [u8], g: &Gaps) {
    for p in 0..g.owner.w * g.owner.h {
        if g.owner.at[p] != crate::masks::NOBODY && g.known[p] == 0 {
            tint(rgb, p, GAP, 96);
        }
    }
}

/// The screenshot with one rule's gaps tinted, as Spike F drew them.
pub fn gaps(path: &Path, px: &Bgra, g: &Gaps) -> Result<(), String> {
    let mut rgb = px.to_rgb();
    gaps_into(&mut rgb, g);
    image::save_rgb(path, px.w, px.h, &rgb)
}

/// The hints the merge keeps, beside their picture, for a look by eye:
/// positions, its window's executable and, for the classical detector's, the
/// rule that made each. No pixels and no text.
pub fn hints(path: &Path, ds: &Dataset, r: &ImageResult, classical: bool) -> Result<(), String> {
    let list: Vec<serde_json::Value> = r
        .kept
        .iter()
        .map(|&k| {
            let b = &r.boxes[k];
            let window = r.gaps.owner.get(b.click_point.x, b.click_point.y);
            serde_json::json!({
                "box": [b.bounds.x, b.bounds.y, b.bounds.w, b.bounds.h],
                "click": [b.click_point.x, b.click_point.y],
                "rule": classical.then(|| hootkey_vision::classic::confidence::rule(b.confidence)),
                "exe": window.and_then(|w| ds.windows.get(w)).map_or("?", |w| w.exe.as_str()),
            })
        })
        .collect();
    let text = serde_json::to_string(&list).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}
