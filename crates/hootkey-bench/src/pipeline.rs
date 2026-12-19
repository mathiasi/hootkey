// SPDX-License-Identifier: GPL-3.0-or-later
//! One monitor's image through what Hootkey will do with it: per tile,
//! downscale to logical pixels, hash and search; then join the tiles at
//! their seams, and merge with accessibility. Each stage is timed.

use std::time::Instant;

use hootkey_core::merge::{Area, MergeRules, VisionBox, keep_vision};
use hootkey_core::space::{Image, Logical};
use hootkey_core::{Rect, Scale};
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

/// Detections for the whole monitor, after seams; and how many tiles it
/// took.
pub fn detect(
    det: &mut ClassicDetector,
    img: &Bgra,
    scale: f64,
    cfg: &Config,
    times: &mut Times,
) -> Result<(Vec<Detection<Logical>>, usize), String> {
    let size = logical(img, scale);
    let image = Scale::<Image>::new(scale as f32);
    let grid = TileGrid::new(size, cfg.tile, cfg.overlap).map_err(|e| e.to_string())?;
    let tiles: Vec<Rect<Logical>> = grid.tiles().collect();
    let src = img.view();
    let mut buf = Vec::new();
    let mut found = Vec::with_capacity(tiles.len());
    let mut monitor = 0.0;
    for t in &tiles {
        let t0 = Instant::now();
        pixels::downscale(&src, image, *t, &mut buf);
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
        det.detect(&tile, image, &mut out)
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
) -> Result<Vec<Detection<Logical>>, String> {
    let (w, h) = logical(img, scale);
    let image = Scale::<Image>::new(scale as f32);
    let whole = Rect::at(0, 0, w, h);
    let mut buf = Vec::new();
    pixels::downscale(&img.view(), image, whole, &mut buf);
    let tile = TileImage {
        bgra: &buf,
        stride: w as usize * 4,
        width: w,
        height: h,
    };
    let mut out = Vec::new();
    det.detect(&tile, image, &mut out)
        .map_err(|e| e.to_string())?;
    Ok(out.iter().map(|d| d.on_monitor(&whole)).collect())
}

/// The elements among `dets`, as the merge takes them, and as Hootkey does.
pub fn boxes(dets: &[Detection<Logical>], scale: f64) -> Vec<VisionBox> {
    let scale = Scale::new(scale as f32);
    dets.iter()
        .filter(|d| d.kind == DetectionKind::Element)
        .map(|d| d.to_box(scale))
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
    use hootkey_core::Point;

    use super::*;

    #[test]
    fn boxes_are_the_elements_in_the_monitors_own_pixels() {
        let found = |kind| Detection {
            bounds: Rect::at(1, 1, 1, 1),
            click_point: Point::at(1, 1),
            confidence: 0.5,
            kind,
        };
        let dets = [found(DetectionKind::Word), found(DetectionKind::Element)];
        let want = VisionBox {
            // Every pixel it covers: from 1.5 to 3.
            bounds: Rect::new(1, 1, 2, 2),
            click_point: Point::new(2, 2),
            confidence: 0.5,
        };
        assert_eq!(boxes(&dets, 1.5), [want]);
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
