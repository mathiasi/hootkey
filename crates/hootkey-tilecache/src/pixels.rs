// SPDX-License-Identifier: GPL-3.0-or-later
//! A tile's pixels: downscaled from the monitor's physical pixels to
//! logical ones, and hashed.

use hootkey_core::{Point, Rect};
use hootkey_vision::TileImage;

/// The xxh3 hash of a tile's pixels, at logical resolution.
pub fn hash(bgra: &[u8]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(bgra)
}

/// Source pixels and their weights, summing to `ONE`, for one output pixel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Taps {
    first: usize,
    weights: Vec<u32>,
}

const ONE: u32 = 1 << 16;

/// Area weights for output pixels `start..start + n` of a row or column
/// scaled by `scale`, over `len` source pixels that begin `offset` physical
/// pixels into the row or column.
fn taps(start: u32, n: u32, scale: f64, offset: f64, len: usize) -> Vec<Taps> {
    (start..start + n)
        .map(|i| {
            let lo = (f64::from(i) * scale - offset).clamp(0.0, len as f64);
            let hi = (f64::from(i + 1) * scale - offset).clamp(0.0, len as f64);
            if hi <= lo {
                // Past the source's edge: repeat its last pixel.
                return Taps {
                    first: len.saturating_sub(1),
                    weights: vec![ONE],
                };
            }
            let first = lo.floor() as usize;
            let last = (hi.ceil() as usize).max(first + 1);
            let span = hi - lo;
            let mut weights: Vec<u32> = (first..last)
                .map(|j| {
                    let a = (j as f64).max(lo);
                    let b = ((j + 1) as f64).min(hi);
                    ((b - a).max(0.0) / span * f64::from(ONE)).round() as u32
                })
                .collect();
            // Rounding can leave the sum a little off; the largest weight
            // takes the difference, so flat areas stay exactly flat.
            let sum: u32 = weights.iter().sum();
            if let Some(big) = weights.iter_mut().max() {
                *big = (*big + ONE).saturating_sub(sum);
            }
            Taps { first, weights }
        })
        .collect()
}

/// Copies the logical rectangle `area` of a physical image `src` into
/// `out` as BGRA, `area.w × area.h` pixels without padding, averaging the
/// physical pixels each logical one covers. `scale` is physical pixels per
/// logical one, at least 1. Parts of `area` past the image repeat its edge.
pub fn downscale(src: &TileImage<'_>, scale: f32, area: Rect, out: &mut Vec<u8>) {
    downscale_from(src, Point::new(0, 0), scale, area, out);
}

/// As [`downscale`], from part of a monitor's image, such as a tile's
/// [`TileCache::area_px`](crate::TileCache::area_px): `src`'s top-left pixel
/// is `origin` in the monitor's physical pixels, and `area` is in the
/// monitor's logical pixels.
pub fn downscale_from(
    src: &TileImage<'_>,
    origin: Point,
    scale: f32,
    area: Rect,
    out: &mut Vec<u8>,
) {
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (ow, oh) = (area.w as usize, area.h as usize);
    out.clear();
    if sw == 0 || sh == 0 || ow == 0 || oh == 0 || src.check().is_err() {
        out.resize(ow * oh * 4, 0);
        return;
    }
    let x0 = area.x.max(0) as u32;
    let y0 = area.y.max(0) as u32;
    if (scale - 1.0).abs() < 1e-6 {
        out.reserve(ow * oh * 4);
        let x0 = (i64::from(area.x) - i64::from(origin.x)).clamp(0, sw as i64 - 1) as usize;
        let y0 = (i64::from(area.y) - i64::from(origin.y)).max(0) as usize;
        let inside = ow.min(sw - x0);
        for y in 0..oh {
            let sy = (y0 + y).min(sh - 1);
            let row = &src.bgra[sy * src.stride..sy * src.stride + sw * 4];
            out.extend_from_slice(&row[x0 * 4..(x0 + inside) * 4]);
            for _ in inside..ow {
                out.extend_from_slice(&row[(sw - 1) * 4..sw * 4]);
            }
        }
        return;
    }
    let s = f64::from(scale.max(1.0));
    let cols = taps(x0, area.w, s, f64::from(origin.x), sw);
    let rows = taps(y0, area.h, s, f64::from(origin.y), sh);
    // The source columns the output needs.
    let cx0 = cols.iter().map(|t| t.first).min().unwrap_or(0);
    let cx1 = cols
        .iter()
        .map(|t| t.first + t.weights.len())
        .max()
        .unwrap_or(0)
        .min(sw);
    let span = (cx1 - cx0) * 4;
    let mut acc = vec![0u32; span];
    let mut column = vec![0u16; span];
    out.resize(ow * oh * 4, 0);
    for (y, t) in rows.iter().enumerate() {
        // Rows first, over whole rows at once, which the compiler can
        // vectorise; the result in 1/256 steps.
        acc.fill(0);
        for (k, &wt) in t.weights.iter().enumerate() {
            let sy = (t.first + k).min(sh - 1);
            let row = &src.bgra[sy * src.stride + cx0 * 4..sy * src.stride + cx1 * 4];
            for (a, &v) in acc.iter_mut().zip(row) {
                *a += u32::from(v) * wt;
            }
        }
        for (c, &a) in column.iter_mut().zip(&acc) {
            *c = ((a + (1 << 7)) >> 8) as u16;
        }
        // Then columns, a few source pixels per output pixel.
        let dst = &mut out[y * ow * 4..(y + 1) * ow * 4];
        for (px, t) in dst.as_chunks_mut::<4>().0.iter_mut().zip(&cols) {
            let base = (t.first - cx0) * 4;
            let mut a = [0u32; 4];
            for (k, &wt) in t.weights.iter().enumerate() {
                let p = &column[base + k * 4..base + k * 4 + 4];
                for c in 0..4 {
                    a[c] += u32::from(p[c]) * wt;
                }
            }
            for c in 0..4 {
                px[c] = ((a[c] + (1 << 23)) >> 24).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let g = f(x, y);
                v.extend_from_slice(&[g, g, g, 255]);
            }
        }
        v
    }

    fn view(px: &[u8], w: usize, h: usize) -> TileImage<'_> {
        TileImage {
            bgra: px,
            stride: w * 4,
            width: w as u32,
            height: h as u32,
        }
    }

    fn grey(out: &[u8]) -> Vec<u8> {
        out.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn at_100_percent_it_copies() {
        let px = image(8, 4, |x, y| (x * 10 + y) as u8);
        let mut out = Vec::new();
        downscale(&view(&px, 8, 4), 1.0, Rect::new(2, 1, 3, 2), &mut out);
        assert_eq!(grey(&out), vec![21, 31, 41, 22, 32, 42]);
    }

    #[test]
    fn at_200_percent_it_averages_blocks_of_four() {
        let px = image(4, 2, |x, _| if x < 2 { 0 } else { 200 });
        let mut out = Vec::new();
        downscale(&view(&px, 4, 2), 2.0, Rect::new(0, 0, 2, 1), &mut out);
        assert_eq!(grey(&out), vec![0, 200]);
    }

    #[test]
    fn at_150_percent_a_flat_area_stays_flat_and_alpha_stays_opaque() {
        let px = image(30, 30, |_, _| 77);
        let mut out = Vec::new();
        downscale(&view(&px, 30, 30), 1.5, Rect::new(0, 0, 20, 20), &mut out);
        assert!(
            out.as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [77, 77, 77, 255])
        );
    }

    #[test]
    fn at_150_percent_three_pixels_make_two() {
        // Physical 0, 90, 180: logical 0 covers 0 and half of 90, logical 1
        // the other half of 90 and 180.
        let px = image(3, 3, |x, _| (x * 90) as u8);
        let mut out = Vec::new();
        downscale(&view(&px, 3, 3), 1.5, Rect::new(0, 0, 2, 2), &mut out);
        assert_eq!(grey(&out), vec![30, 150, 30, 150]);
    }

    #[test]
    fn past_the_edge_it_repeats_the_edge() {
        // Logical 1 is a third of 50 and two of 100; logical 2 lies past
        // the 3 physical pixels.
        let px = image(3, 3, |x, _| (x * 50) as u8);
        let mut out = Vec::new();
        downscale(&view(&px, 3, 3), 1.5, Rect::new(1, 0, 2, 1), &mut out);
        assert_eq!(grey(&out), vec![83, 100]);
    }

    /// The physical pixels `r` of a `w`-wide image.
    fn crop(px: &[u8], w: usize, r: Rect) -> Vec<u8> {
        let (x, y) = (r.x as usize, r.y as usize);
        (y..y + r.h as usize)
            .flat_map(|row| px[(row * w + x) * 4..(row * w + x + r.w as usize) * 4].to_vec())
            .collect()
    }

    #[test]
    fn a_part_of_the_image_downscales_as_the_whole_does() {
        let (w, h) = (60, 50);
        let px = image(w, h, |x, y| ((x * 7 + y * 13) % 251) as u8);
        let area = Rect::new(13, 9, 10, 12);
        // At 150%, logical 13..23 is physical 19.5..34.5, so the part read
        // starts half a physical pixel before it.
        for (scale, part) in [
            (1.0, Rect::new(13, 9, 10, 12)),
            (1.5, Rect::new(19, 13, 16, 19)),
        ] {
            let mut want = Vec::new();
            downscale(&view(&px, w, h), scale, area, &mut want);
            let bytes = crop(&px, w, part);
            let mut got = Vec::new();
            downscale_from(
                &view(&bytes, part.w as usize, part.h as usize),
                Point::new(part.x, part.y),
                scale,
                area,
                &mut got,
            );
            assert_eq!(got, want, "at {scale}");
        }
    }

    #[test]
    fn the_same_pixels_hash_the_same() {
        let a = image(4, 4, |x, y| (x + y) as u8);
        let mut b = a.clone();
        assert_eq!(hash(&a), hash(&b));
        b[5] ^= 1;
        assert_ne!(hash(&a), hash(&b));
    }
}
