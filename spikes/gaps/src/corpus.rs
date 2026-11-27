// SPDX-License-Identifier: GPL-3.0-or-later
//! `collect`'s output: each monitor as PNG, every element's box as COCO
//! JSON (the brief's format), and pictures of the gaps under each rule,
//! all into one folder of a git-ignored corpus. Only written when the user
//! runs `collect`; pixels are never logged.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::Path;

use hootkey_a11y::geom::ScreenRect;
use serde_json::{Value, json};

use crate::analyse::Analysis;
use crate::cover::{Masks, NOBODY};
use crate::model::{Run, rect};
use crate::rules::{CATEGORIES, N, RULES, category};

/// The corpus folder ignores everything in it, itself included, so its
/// pictures can't be committed even where `.gitignore` doesn't list it.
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

pub fn write_rgb(path: &Path, w: usize, h: usize, rgb: &[u8]) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = File::create(path).map_err(|e| err(&e))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut writer = enc.write_header().map_err(|e| err(&e))?;
    writer.write_image_data(rgb).map_err(|e| err(&e))?;
    writer.finish().map_err(|e| err(&e))
}

pub fn bgra_to_rgb(bgra: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(bgra.len() / 4 * 3);
    for px in bgra.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    rgb
}

const GAP: [u8; 3] = [255, 0, 200];
const CLICKABLE: [u8; 3] = [0, 220, 0];

/// The screenshot with the gaps under `rule` tinted magenta and M1's
/// clickable elements outlined in green, each on its own window's pixels.
pub fn overlay(rgb: &[u8], m: &Masks, rule: usize, a: &Analysis) -> Vec<u8> {
    let mut out = rgb.to_vec();
    for p in 0..m.w * m.h {
        if m.is_gap(rule, p) {
            for c in 0..3 {
                let v = &mut out[p * 3 + c];
                *v = ((u16::from(*v) + u16::from(GAP[c])) / 2) as u8;
            }
        }
    }
    for (i, prepared) in a.prepared.iter().enumerate() {
        for e in prepared.iter().filter(|e| e.clickable) {
            outline(&mut out, m, i, &e.bounds);
        }
    }
    out
}

fn outline(out: &mut [u8], m: &Masks, window: usize, r: &ScreenRect) {
    let Some(c) = r.intersect(&m.monitor) else {
        return;
    };
    let (x0, y0) = (
        (c.left - m.monitor.left) as usize,
        (c.top - m.monitor.top) as usize,
    );
    let (x1, y1) = (
        (c.right - m.monitor.left) as usize,
        (c.bottom - m.monitor.top) as usize,
    );
    let mut set = |x: usize, y: usize| {
        let p = y * m.w + x;
        if usize::from(m.owner[p]) == window {
            out[p * 3..p * 3 + 3].copy_from_slice(&CLICKABLE);
        }
    };
    for x in x0..x1 {
        set(x, y0);
        set(x, y1 - 1);
    }
    for y in y0..y1 {
        set(x0, y);
        set(x1 - 1, y);
    }
}

/// Pixels of `r` on this monitor that its own window shows.
fn shown(m: &Masks, window: usize, r: &ScreenRect) -> u64 {
    let Some(c) = r.intersect(&m.monitor) else {
        return 0;
    };
    let (x0, x1) = (
        (c.left - m.monitor.left) as usize,
        (c.right - m.monitor.left) as usize,
    );
    let mut n = 0;
    for y in (c.top - m.monitor.top) as usize..(c.bottom - m.monitor.top) as usize {
        n += m.owner[y * m.w + x0..y * m.w + x1]
            .iter()
            .filter(|&&o| o != NOBODY && usize::from(o) == window)
            .count() as u64;
    }
    n
}

/// COCO JSON for the monitors' images: every element of every visible
/// window with some of it showing, clipped to its window and monitor, in
/// the monitor's own pixels (D-001). Besides COCO's fields, each box says
/// its window, control type, whether M1 hints it, whether it is a leaf,
/// which candidate rules count it as known, and how much of it shows.
pub fn coco(run: &Run, a: &Analysis, files: &[String]) -> Value {
    let images: Vec<Value> = run
        .monitors
        .iter()
        .zip(files)
        .enumerate()
        .map(|(i, (m, file))| {
            let r = rect(m.rect);
            json!({
                "id": i + 1,
                "file_name": file,
                "width": r.width(),
                "height": r.height(),
                "monitor_rect": m.rect,
                "dpi": m.dpi,
                "primary": m.primary,
            })
        })
        .collect();
    let mut annotations = Vec::new();
    for (mi, m) in a.masks.iter().enumerate() {
        for (wi, prepared) in a.prepared.iter().enumerate() {
            for e in prepared {
                let Some(c) = e.bounds.intersect(&m.monitor) else {
                    continue;
                };
                let seen = shown(m, wi, &c);
                if seen == 0 {
                    continue;
                }
                let known: Vec<&str> = RULES
                    .iter()
                    .filter(|r| crate::rules::counts(**r, e))
                    .map(|r| r.key())
                    .collect();
                annotations.push(json!({
                    "id": annotations.len() + 1,
                    "image_id": mi + 1,
                    "category_id": category(e),
                    "bbox": [c.left - m.monitor.left, c.top - m.monitor.top, c.width(), c.height()],
                    "area": c.area(),
                    "iscrowd": 0,
                    "window": wi,
                    "control_type": e.control_type,
                    "clickable": e.clickable,
                    "leaf": e.leaf,
                    "known": known,
                    "shown": (seen as f64 / c.area() as f64 * 1000.0).round() / 1000.0,
                }));
            }
        }
    }
    let windows: Vec<Value> = run
        .windows
        .iter()
        .enumerate()
        .map(|(z, w)| {
            json!({
                "z": z,
                "exe": w.exe,
                "class": w.class,
                "rect": w.rect,
                "outcome": w.outcome,
                "visible_px": a.windows[z].cover.visible,
                "known_px": RULES.iter().map(|r| (r.key(), a.windows[z].cover.known[r.index()])).collect::<std::collections::BTreeMap<_, _>>(),
            })
        })
        .collect();
    let categories: Vec<Value> = CATEGORIES
        .iter()
        .enumerate()
        .map(|(i, name)| json!({ "id": i + 1, "name": name, "supercategory": if i < 11 { "clickable" } else { "known" } }))
        .collect();
    json!({
        "info": {
            "description": "Hootkey local corpus: accessibility boxes over screenshots. Never committed.",
            "version": "spike-f-1",
            "label": run.label,
            "unix_time": run.unix_time,
            "changed_during_walks": run.changed_during,
            "rules": RULES.iter().map(|r| r.key()).collect::<Vec<_>>(),
        },
        "images": images,
        "annotations": annotations,
        "categories": categories,
        "windows": windows,
    })
}

fn image_file(i: usize) -> String {
    format!("m{i}.png")
}

/// Writes the images, overlays and annotations of one run into `dir`.
/// `shots` are each monitor's BGRA pixels, in the run's monitor order.
pub fn write(dir: &Path, run: &Run, a: &Analysis, shots: &[Vec<u8>]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut images = Vec::new();
    for (i, (m, bgra)) in a.masks.iter().zip(shots).enumerate() {
        let rgb = bgra_to_rgb(bgra);
        write_rgb(&dir.join(image_file(i)), m.w, m.h, &rgb)?;
        images.push(rgb);
    }
    annotate(dir, run, a, &images)
}

/// Draws the overlays and writes the annotations again from the saved
/// images, after the rules changed.
pub fn redraw(dir: &Path, run: &Run, a: &Analysis) -> Result<(), String> {
    let mut images = Vec::new();
    for (i, m) in a.masks.iter().enumerate() {
        let (w, h, rgb) = read_rgb(&dir.join(image_file(i)))?;
        if (w, h) != (m.w, m.h) {
            return Err(format!(
                "{}: {w}×{h}, not the monitor's {}×{}",
                image_file(i),
                m.w,
                m.h
            ));
        }
        images.push(rgb);
    }
    annotate(dir, run, a, &images)
}

fn annotate(dir: &Path, run: &Run, a: &Analysis, images: &[Vec<u8>]) -> Result<(), String> {
    let overlays = dir.join("overlays");
    fs::create_dir_all(&overlays).map_err(|e| format!("{}: {e}", overlays.display()))?;
    for (i, (m, rgb)) in a.masks.iter().zip(images).enumerate() {
        for rule in RULES.iter().skip(1) {
            let o = overlay(rgb, m, rule.index(), a);
            write_rgb(
                &overlays.join(format!("m{i}-{}.png", rule.key())),
                m.w,
                m.h,
                &o,
            )?;
        }
    }
    let files: Vec<String> = (0..images.len()).map(image_file).collect();
    let path = dir.join("annotations.json");
    let text = serde_json::to_string(&coco(run, a, &files)).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    debug_assert_eq!(N, RULES.len());
    Ok(())
}

fn read_rgb(path: &Path) -> Result<(usize, usize, Vec<u8>), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(|e| err(&e))?;
    let mut reader = png::Decoder::new(BufReader::new(file))
        .read_info()
        .map_err(|e| err(&e))?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| err(&"too large"))?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf).map_err(|e| err(&e))?;
    if info.color_type != png::ColorType::Rgb || info.bit_depth != png::BitDepth::Eight {
        return Err(err(&"not 8-bit RGB"));
    }
    buf.truncate(info.buffer_size());
    Ok((info.width as usize, info.height as usize, buf))
}
