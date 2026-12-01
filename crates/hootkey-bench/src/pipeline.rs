// SPDX-License-Identifier: GPL-3.0-or-later
//! One monitor's image through what Hootkey will do with it: per tile,
//! downscale to logical pixels, hash and search; then join the tiles at
//! their seams, and merge with accessibility. Each stage is timed.

use std::time::Instant;

use hootkey_core::merge::{Area, MergeRules, VisionBox, keep_vision};
use hootkey_core::{Point, Rect};
use hootkey_tilecache::TileGrid;
use hootkey_tilecache::pixels;
use hootkey_tilecache::seams::{self, TileDetections};
use hootkey_vision::classic::Params;
use hootkey_vision::{ClassicDetector, Detection, DetectionKind, Detector, TileImage};

use crate::image::Bgra;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub tile: u32,
    pub overlap: u32,
    pub params: Params,
    pub rules: MergeRules,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tile: TileGrid::DEFAULT_TILE,
            overlap: TileGrid::DEFAULT_OVERLAP,
            params: Params::default(),
            rules: MergeRules::default(),
        }
    }
}

/// Times in microseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Times {
    /// Per tile.
    pub downscale: Vec<f64>,
    pub hash: Vec<f64>,
    pub search: Vec<f64>,
    /// Per image.
    pub seams: Vec<f64>,
    pub merge: Vec<f64>,
    /// Per image: downscale, hash and search of all its tiles, one after
    /// another on one core.
    pub monitor: Vec<f64>,
}

impl Times {
    pub fn extend(&mut self, o: &Times) {
        self.downscale.extend(&o.downscale);
        self.hash.extend(&o.hash);
        self.search.extend(&o.search);
        self.seams.extend(&o.seams);
        self.merge.extend(&o.merge);
        self.monitor.extend(&o.monitor);
    }
}

fn us(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e6
}

/// The monitor's size in logical pixels.
pub fn logical(img: &Bgra, scale: f64) -> (u32, u32) {
    (
        (img.w as f64 / scale).round() as u32,
        (img.h as f64 / scale).round() as u32,
    )
}

/// Detections for the whole monitor, in its logical pixels, after seams;
/// and how many tiles it took.
pub fn detect(
    det: &mut ClassicDetector,
    img: &Bgra,
    scale: f64,
    cfg: &Config,
    times: &mut Times,
) -> Result<(Vec<Detection>, usize), String> {
    let size = logical(img, scale);
    let grid = TileGrid::new(size, cfg.tile, cfg.overlap).map_err(|e| e.to_string())?;
    let tiles: Vec<Rect> = grid.tiles().collect();
    let src = img.view();
    let mut buf = Vec::new();
    let mut found: Vec<Vec<Detection>> = Vec::with_capacity(tiles.len());
    let mut monitor = 0.0;
    for t in &tiles {
        let t0 = Instant::now();
        pixels::downscale(&src, scale as f32, *t, &mut buf);
        let d = us(t0);
        let t1 = Instant::now();
        let h = pixels::hash(&buf);
        std::hint::black_box(h);
        let hs = us(t1);
        let tile = TileImage {
            bgra: &buf,
            stride: t.w as usize * 4,
            width: t.w,
            height: t.h,
        };
        let mut out = Vec::new();
        let t2 = Instant::now();
        det.detect(&tile, scale as f32, &mut out)
            .map_err(|e| e.to_string())?;
        let s = us(t2);
        times.downscale.push(d);
        times.hash.push(hs);
        times.search.push(s);
        monitor += d + hs + s;
        found.push(out);
    }
    times.monitor.push(monitor);
    let per: Vec<TileDetections<'_>> = tiles
        .iter()
        .zip(&found)
        .map(|(t, f)| TileDetections {
            tile: *t,
            detections: f,
        })
        .collect();
    let t3 = Instant::now();
    let joined = seams::join(size, &per);
    times.seams.push(us(t3));
    Ok((joined, tiles.len()))
}

/// The whole monitor searched as one image, without tiles: what seams are
/// measured against.
pub fn detect_whole(
    det: &mut ClassicDetector,
    img: &Bgra,
    scale: f64,
) -> Result<Vec<Detection>, String> {
    let (w, h) = logical(img, scale);
    let mut buf = Vec::new();
    pixels::downscale(&img.view(), scale as f32, Rect::new(0, 0, w, h), &mut buf);
    let tile = TileImage {
        bgra: &buf,
        stride: w as usize * 4,
        width: w,
        height: h,
    };
    let mut out = Vec::new();
    det.detect(&tile, scale as f32, &mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

fn phys(v: i32, s: f64) -> i32 {
    (f64::from(v) * s).round() as i32
}

/// A logical rectangle in physical pixels.
pub fn to_physical(r: &Rect, s: f64) -> Rect {
    let (x0, y0) = (phys(r.x, s), phys(r.y, s));
    let x1 = (f64::from(r.x + r.w as i32) * s).round() as i32;
    let y1 = (f64::from(r.y + r.h as i32) * s).round() as i32;
    Rect::new(x0, y0, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32)
}

/// The elements among `dets`, in physical pixels, as the merge takes them.
pub fn boxes(dets: &[Detection], scale: f64) -> Vec<VisionBox> {
    dets.iter()
        .filter(|d| d.kind == DetectionKind::Element)
        .map(|d| VisionBox {
            bounds: to_physical(&d.bounds, scale),
            click_point: Point::new(phys(d.click_point.x, scale), phys(d.click_point.y, scale)),
            confidence: d.confidence,
        })
        .collect()
}

/// The merge, timed: indices into `boxes` of the hints to show.
pub fn merge<G: Area + ?Sized>(
    boxes: &[VisionBox],
    gaps: &G,
    known: &[Rect],
    rules: &MergeRules,
    times: &mut Times,
) -> Vec<usize> {
    let t = Instant::now();
    let kept = keep_vision(boxes, gaps, known, rules);
    times.merge.push(us(t));
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_rectangles_scale_back_to_physical_ones() {
        assert_eq!(
            to_physical(&Rect::new(10, 20, 30, 40), 1.5),
            Rect::new(15, 30, 45, 60)
        );
        assert_eq!(
            to_physical(&Rect::new(1, 1, 1, 1), 1.5),
            Rect::new(2, 2, 1, 1)
        );
        assert_eq!(
            to_physical(&Rect::new(7, 3, 5, 2), 1.0),
            Rect::new(7, 3, 5, 2)
        );
    }

    #[test]
    fn a_blank_monitor_has_nothing_and_every_tile_is_timed() {
        let img = Bgra {
            w: 600,
            h: 300,
            px: vec![200; 600 * 300 * 4],
        };
        let mut times = Times::default();
        let (dets, tiles) = detect(
            &mut ClassicDetector::default(),
            &img,
            1.0,
            &Config::default(),
            &mut times,
        )
        .unwrap();
        assert!(dets.is_empty());
        assert_eq!(tiles, 3 * 2);
        assert_eq!(times.search.len(), tiles);
        assert_eq!(times.monitor.len(), 1);
    }
}
