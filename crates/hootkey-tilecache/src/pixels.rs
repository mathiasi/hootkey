// SPDX-License-Identifier: GPL-3.0-or-later
//! A tile's pixels: downscaled from the monitor's physical pixels to
//! logical ones, and hashed.

use hootkey_core::space::{Image, Logical};
use hootkey_core::{Point, Rect, Scale};
use hootkey_vision::TileImage;

/// The xxh3 hash of a tile's pixels, at logical resolution.
pub fn hash(bgra: &[u8]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(bgra)
}

const ONE: u32 = 1 << 16;

/// The area weights of a row's or a column's output pixels. Output pixel
/// `i` averages the `n` source pixels from `first[i]` on, with the weights
/// `weights[i * n..(i + 1) * n]`, which sum to `ONE`. A pixel that needs
/// fewer than `n` pads with weight 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Taps {
    n: usize,
    first: Vec<usize>,
    weights: Vec<u32>,
    /// One past the last source pixel with a weight.
    end: usize,
}

impl Taps {
    fn of(&self, i: usize) -> (usize, &[u32]) {
        (self.first[i], &self.weights[i * self.n..(i + 1) * self.n])
    }
}

/// `x.floor()`, `x.ceil()` and `x.round()` for `x` from 0 to well under
/// 2^32, the same, but without a call into the maths library: SSE2 has no
/// instruction for them.
fn floor(x: f64) -> usize {
    x as usize
}

fn ceil(x: f64) -> usize {
    let t = x as usize;
    if (t as f64) < x { t + 1 } else { t }
}

fn round(x: f64) -> u32 {
    let t = x as u32;
    // Exact: `t` is at least half of `x`, or 0.
    if x - f64::from(t) >= 0.5 { t + 1 } else { t }
}

/// Area weights for output pixels `start..start + n` of a row or column
/// scaled by `scale`, over `len` source pixels that begin `offset` physical
/// pixels into the row or column. At least 2 taps a pixel.
fn taps(start: u32, n: u32, scale: f64, offset: f64, len: usize) -> Taps {
    let mut first = Vec::with_capacity(n as usize);
    let mut count = Vec::with_capacity(n as usize);
    let mut flat: Vec<u32> = Vec::with_capacity(n as usize * 3);
    for i in start..start + n {
        let lo = (f64::from(i) * scale - offset).clamp(0.0, len as f64);
        let hi = (f64::from(i + 1) * scale - offset).clamp(0.0, len as f64);
        if hi <= lo {
            // Past the source's edge: repeat its last pixel.
            first.push(len.saturating_sub(1));
            count.push(1);
            flat.push(ONE);
            continue;
        }
        let f = floor(lo);
        let last = ceil(hi).max(f + 1);
        let span = hi - lo;
        let at = flat.len();
        flat.extend((f..last).map(|j| {
            let a = (j as f64).max(lo);
            let b = ((j + 1) as f64).min(hi);
            round((b - a).max(0.0) / span * f64::from(ONE))
        }));
        // Rounding can leave the sum a little off; the largest weight
        // takes the difference, so flat areas stay exactly flat.
        let weights = &mut flat[at..];
        let sum: u32 = weights.iter().sum();
        if let Some(big) = weights.iter_mut().max() {
            *big = (*big + ONE).saturating_sub(sum);
        }
        first.push(f);
        count.push(last - f);
    }
    let taps = count.iter().copied().max().unwrap_or(1).max(2);
    let mut weights = vec![0; first.len() * taps];
    let mut end = 0;
    let mut at = 0;
    for (i, (&f, &c)) in first.iter().zip(&count).enumerate() {
        weights[i * taps..i * taps + c].copy_from_slice(&flat[at..at + c]);
        at += c;
        end = end.max(f + c);
    }
    Taps {
        n: taps,
        first,
        weights,
        end,
    }
}

/// One output row, from the `K` source rows `rows` with weights `w`
/// (`256 * a + b`): their weighted sum at each byte, in 1/256 steps,
/// rounded. All in 16 bits, which the compiler vectorises 8 lanes wide:
/// `Σ r·w / 256 = Σ r·a + Σ r·b / 256`, and `r·b` is split into its high
/// and low byte so no sum overflows. The same as summing in 32 bits.
#[inline(always)]
fn sum_rows<const K: usize>(rows: [&[u8]; K], w: [u32; K], out: &mut [u16]) {
    let rows = rows.map(|r| &r[..out.len()]);
    let a = w.map(|w| (w >> 8) as u16);
    let b = w.map(|w| (w & 0xff) as u16);
    if K == 2 {
        // With two weights summing to `ONE`, `b` sums to 0 or 256, so
        // `Σ r·b` fits as it is.
        for (c, o) in out.iter_mut().enumerate() {
            let (r0, r1) = (u16::from(rows[0][c]), u16::from(rows[1][c]));
            *o = r0 * a[0] + r1 * a[1] + ((r0 * b[0] + r1 * b[1] + 0x80) >> 8);
        }
        return;
    }
    for (c, o) in out.iter_mut().enumerate() {
        let (mut sa, mut sh, mut sl) = (0u16, 0u16, 0u16);
        for k in 0..K {
            let r = u16::from(rows[k][c]);
            sa += r * a[k];
            let rb = r * b[k];
            sh += rb >> 8;
            sl += rb & 0xff;
        }
        *o = sa + sh + ((sl + 0x80) >> 8);
    }
}

/// One tap's share of a byte, `v·w` for `v` in 1/256 steps and a weight
/// `w` under `ONE`, added to the sum so far: the products' high halves in
/// `hi`, their low halves in `lo`, and the carries out of `lo` in `carry`.
/// The sum's high half is `hi + carry`, all in 16 bits.
#[inline(always)]
fn add_tap(v: u16, w: u16, hi: &mut u16, lo: &mut u16, carry: &mut u16) {
    let m = u32::from(v) * u32::from(w);
    *hi += (m >> 16) as u16;
    // Not `overflowing_add`, which the compiler leaves unvectorised.
    let s = lo.wrapping_add(m as u16);
    *carry += u16::from(s < *lo);
    *lo = s;
}

/// The byte from a sum kept as [`add_tap`] keeps it, rounded.
#[inline(always)]
fn to_byte(hi: u16, carry: u16) -> u8 {
    ((hi + carry + 0x80) >> 8) as u8
}

/// One output row's bytes from the row of source pixels `column` (values
/// in 1/256 steps, 4 a pixel): output pixel `x` sums the `K` pixels from
/// `first[x]` on. The weights go by pairs of output pixels: pair `p`'s tap
/// `k` has 8 at `w[(p * K + k) * 8..]`, 4 for each pixel. Two output
/// pixels at a time, 8 lanes, which the compiler vectorises.
#[inline(always)]
fn sum_cols<const K: usize>(column: &[u16], first: &[u32], w: &[u16], out: &mut [u8]) {
    // Clamped, so the compiler knows each read is inside `column`; no
    // index is past `last`.
    let last = column.len() - 4 * K;
    let at = |f: u32| -> &[u16] {
        let i = (f as usize * 4).min(last);
        &column[i..i + 4 * K]
    };
    let (pairs, rest) = out.as_chunks_mut::<8>();
    let (fp, fr) = first.as_chunks::<2>();
    for ((o, f), w) in pairs.iter_mut().zip(fp).zip(w.chunks_exact(8 * K)) {
        let (a, b) = (at(f[0]), at(f[1]));
        let (mut hi, mut lo, mut carry) = ([0u16; 8], [0u16; 8], [0u16; 8]);
        for k in 0..K {
            let w = &w[8 * k..8 * k + 8];
            for i in 0..4 {
                add_tap(a[4 * k + i], w[i], &mut hi[i], &mut lo[i], &mut carry[i]);
                let j = i + 4;
                add_tap(b[4 * k + i], w[j], &mut hi[j], &mut lo[j], &mut carry[j]);
            }
        }
        for i in 0..8 {
            o[i] = to_byte(hi[i], carry[i]);
        }
    }
    if let (Some(&f), false) = (fr.first(), rest.is_empty()) {
        let (a, w) = (at(f), &w[pairs.len() * 8 * K..]);
        let (mut hi, mut lo, mut carry) = ([0u16; 4], [0u16; 4], [0u16; 4]);
        for k in 0..K {
            for i in 0..4 {
                add_tap(
                    a[4 * k + i],
                    w[8 * k + i],
                    &mut hi[i],
                    &mut lo[i],
                    &mut carry[i],
                );
            }
        }
        for i in 0..4 {
            rest[i] = to_byte(hi[i], carry[i]);
        }
    }
}

/// [`sum_rows`] for any number of taps, one tap at a time.
fn sum_rows_any(rows: &[&[u8]], w: &[u32], out: &mut [u16], acc: &mut Vec<u16>) {
    acc.clear();
    acc.resize(3 * out.len(), 0);
    let (sa, rest) = acc.split_at_mut(out.len());
    let (sh, sl) = rest.split_at_mut(out.len());
    for (row, &w) in rows.iter().zip(w) {
        let (a, b) = ((w >> 8) as u16, (w & 0xff) as u16);
        for (c, &v) in row[..out.len()].iter().enumerate() {
            let r = u16::from(v);
            sa[c] += r * a;
            let rb = r * b;
            sh[c] += rb >> 8;
            sl[c] += rb & 0xff;
        }
    }
    for (c, o) in out.iter_mut().enumerate() {
        *o = sa[c] + sh[c] + ((sl[c] + 0x80) >> 8);
    }
}

/// [`sum_cols`] for any number of taps `n`, a byte at a time.
fn sum_cols_any(column: &[u16], first: &[u32], w: &[u16], n: usize, out: &mut [u8]) {
    for (x, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let f = first[x] as usize * 4;
        let v = &column[f..f + 4 * n];
        for (i, o) in px.iter_mut().enumerate() {
            let (mut hi, mut lo, mut carry) = (0, 0, 0);
            for k in 0..n {
                let w = w[((x / 2) * n + k) * 8 + (x % 2) * 4 + i];
                add_tap(v[4 * k + i], w, &mut hi, &mut lo, &mut carry);
            }
            *o = to_byte(hi, carry);
        }
    }
}

/// One row of the weighted sums of `rows`, as [`sum_rows`] or, past 4
/// rows, [`sum_rows_any`] gives them.
fn rows_into(rows: &[&[u8]], w: &[u32], out: &mut [u16], acc: &mut Vec<u16>) {
    match *rows {
        [a, b] => sum_rows([a, b], [w[0], w[1]], out),
        [a, b, c] => sum_rows([a, b, c], [w[0], w[1], w[2]], out),
        [a, b, c, d] => sum_rows([a, b, c, d], [w[0], w[1], w[2], w[3]], out),
        _ => sum_rows_any(rows, w, out, acc),
    }
}

/// A row's output pixels as [`sum_cols`] takes them: each one's first
/// source pixel, and its taps' weights in 16 bits. A weight of `ONE`
/// doesn't fit, so a pixel with one, which only repeats one source pixel,
/// gets weights of 0 and is in `whole`, with that pixel.
#[derive(Debug)]
struct ColWeights {
    n: usize,
    first: Vec<u32>,
    w: Vec<u16>,
    whole: Vec<(usize, usize)>,
}

impl ColWeights {
    /// For `cols`, with source pixel `cx0` as `column`'s first.
    fn new(cols: &Taps, cx0: usize) -> Self {
        let (n, ow) = (cols.n, cols.first.len());
        let mut first = Vec::with_capacity(ow);
        let mut w = vec![0u16; ow.div_ceil(2) * n * 8];
        let mut whole = Vec::new();
        for x in 0..ow {
            let (f, ws) = cols.of(x);
            first.push((f - cx0) as u32);
            match ws.iter().position(|&w| w == ONE) {
                Some(k) => whole.push((x, f - cx0 + k)),
                None => {
                    for (k, &wt) in ws.iter().enumerate() {
                        let at = ((x / 2) * n + k) * 8 + (x % 2) * 4;
                        w[at..at + 4].fill(wt as u16);
                    }
                }
            }
        }
        Self { n, first, w, whole }
    }

    /// One output row's bytes from `column`, a row of source pixels in
    /// 1/256 steps with room for `n` more past the last one read.
    fn sum(&self, column: &[u16], out: &mut [u8]) {
        let (first, w) = (&self.first, &self.w);
        match self.n {
            2 => sum_cols::<2>(column, first, w, out),
            3 => sum_cols::<3>(column, first, w, out),
            4 => sum_cols::<4>(column, first, w, out),
            n => sum_cols_any(column, first, w, n, out),
        }
        for &(x, p) in &self.whole {
            for c in 0..4 {
                out[x * 4 + c] = to_byte(column[p * 4 + c], 0);
            }
        }
    }
}

/// Copies the logical rectangle `area` of a monitor's image `src` into
/// `out` as BGRA, `area.w × area.h` pixels without padding, averaging the
/// image's pixels that each logical one covers. Parts of `area` past the
/// image repeat its edge.
pub fn downscale(src: &TileImage<'_>, scale: Scale<Image>, area: Rect<Logical>, out: &mut Vec<u8>) {
    downscale_from(src, Point::at(0, 0), scale, area, out);
}

/// As [`downscale`], from part of a monitor's image, such as a tile's
/// [`TileCache::area_px`](crate::TileCache::area_px): `src`'s top-left pixel
/// is `origin` in the image.
pub fn downscale_from(
    src: &TileImage<'_>,
    origin: Point<Image>,
    scale: Scale<Image>,
    area: Rect<Logical>,
    out: &mut Vec<u8>,
) {
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (ow, oh) = (area.w as usize, area.h as usize);
    if sw == 0 || sh == 0 || ow == 0 || oh == 0 || src.check().is_err() {
        out.clear();
        out.resize(ow * oh * 4, 0);
        return;
    }
    let x0 = area.x.max(0) as u32;
    let y0 = area.y.max(0) as u32;
    let s = scale.get();
    if (s - 1.0).abs() < 1e-6 {
        out.clear();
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
    let cols = taps(x0, area.w, s, f64::from(origin.x), sw);
    let rows = taps(y0, area.h, s, f64::from(origin.y), sh);
    // The source columns the output needs.
    let cx0 = cols.first.iter().copied().min().unwrap_or(0);
    let cx1 = cols.end.min(sw);
    let span = (cx1 - cx0) * 4;
    let weights = ColWeights::new(&cols, cx0);
    // Room past the last pixel for the taps of weight 0.
    let mut column = vec![0u16; span + 4 * cols.n];
    let (mut few, mut many, mut acc): ([&[u8]; 4], Vec<&[u8]>, Vec<u16>) = Default::default();
    // Every byte is written below, so a buffer of the right size from the
    // last tile needn't be cleared first.
    out.resize(ow * oh * 4, 0);
    let row = |sy: usize| {
        let sy = sy.min(sh - 1);
        &src.bgra[sy * src.stride + cx0 * 4..sy * src.stride + cx1 * 4]
    };
    for y in 0..oh {
        // Rows first, over whole rows at once, which the compiler can
        // vectorise; the result in 1/256 steps.
        let (f, w) = rows.of(y);
        let source: &[&[u8]] = if rows.n <= few.len() {
            for (k, r) in few.iter_mut().take(rows.n).enumerate() {
                *r = row(f + k);
            }
            &few[..rows.n]
        } else {
            many.clear();
            many.extend((0..rows.n).map(|k| row(f + k)));
            &many
        };
        rows_into(source, w, &mut column[..span], &mut acc);
        // Then columns.
        weights.sum(&column, &mut out[y * ow * 4..(y + 1) * ow * 4]);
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
        downscale(
            &view(&px, 8, 4),
            Scale::new(1.0),
            Rect::at(2, 1, 3, 2),
            &mut out,
        );
        assert_eq!(grey(&out), vec![21, 31, 41, 22, 32, 42]);
    }

    #[test]
    fn at_200_percent_it_averages_blocks_of_four() {
        let px = image(4, 2, |x, _| if x < 2 { 0 } else { 200 });
        let mut out = Vec::new();
        downscale(
            &view(&px, 4, 2),
            Scale::new(2.0),
            Rect::at(0, 0, 2, 1),
            &mut out,
        );
        assert_eq!(grey(&out), vec![0, 200]);
    }

    #[test]
    fn at_150_percent_a_flat_area_stays_flat_and_alpha_stays_opaque() {
        let px = image(30, 30, |_, _| 77);
        let mut out = Vec::new();
        downscale(
            &view(&px, 30, 30),
            Scale::new(1.5),
            Rect::at(0, 0, 20, 20),
            &mut out,
        );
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
        downscale(
            &view(&px, 3, 3),
            Scale::new(1.5),
            Rect::at(0, 0, 2, 2),
            &mut out,
        );
        assert_eq!(grey(&out), vec![30, 150, 30, 150]);
    }

    #[test]
    fn past_the_edge_it_repeats_the_edge() {
        // Logical 1 is a third of 50 and two of 100; logical 2 lies past
        // the 3 physical pixels.
        let px = image(3, 3, |x, _| (x * 50) as u8);
        let mut out = Vec::new();
        downscale(
            &view(&px, 3, 3),
            Scale::new(1.5),
            Rect::at(1, 0, 2, 1),
            &mut out,
        );
        assert_eq!(grey(&out), vec![83, 100]);
    }

    /// The pixels `r` of a `w`-wide image.
    fn crop(px: &[u8], w: usize, r: Rect<Image>) -> Vec<u8> {
        let (x, y) = (r.x as usize, r.y as usize);
        (y..y + r.h as usize)
            .flat_map(|row| px[(row * w + x) * 4..(row * w + x + r.w as usize) * 4].to_vec())
            .collect()
    }

    #[test]
    fn a_part_of_the_image_downscales_as_the_whole_does() {
        let (w, h) = (60, 50);
        let px = image(w, h, |x, y| ((x * 7 + y * 13) % 251) as u8);
        let area = Rect::at(13, 9, 10, 12);
        // At 150%, logical 13..23 is physical 19.5..34.5, so the part read
        // starts half a physical pixel before it.
        for (scale, part) in [
            (1.0, Rect::at(13, 9, 10, 12)),
            (1.5, Rect::at(19, 13, 16, 19)),
        ] {
            let mut want = Vec::new();
            let s = Scale::new(scale);
            downscale(&view(&px, w, h), s, area, &mut want);
            let bytes = crop(&px, w, part);
            let mut got = Vec::new();
            downscale_from(
                &view(&bytes, part.w as usize, part.h as usize),
                Point::at(part.x, part.y),
                s,
                area,
                &mut got,
            );
            assert_eq!(got, want, "at {scale}");
        }
    }

    /// The downscale before D-053, which summed in 32 bits: what the 16-bit
    /// sums must give, byte for byte.
    mod before {
        use super::super::ONE;
        use hootkey_core::space::{Image, Logical};
        use hootkey_core::{Point, Rect, Scale};
        use hootkey_vision::TileImage;

        struct Taps {
            first: usize,
            weights: Vec<u32>,
        }

        fn taps(start: u32, n: u32, scale: f64, offset: f64, len: usize) -> Vec<Taps> {
            (start..start + n)
                .map(|i| {
                    let lo = (f64::from(i) * scale - offset).clamp(0.0, len as f64);
                    let hi = (f64::from(i + 1) * scale - offset).clamp(0.0, len as f64);
                    if hi <= lo {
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
                    let sum: u32 = weights.iter().sum();
                    if let Some(big) = weights.iter_mut().max() {
                        *big = (*big + ONE).saturating_sub(sum);
                    }
                    Taps { first, weights }
                })
                .collect()
        }

        /// The scaled part of `downscale_from`, for a valid image.
        pub fn downscale_from(
            src: &TileImage<'_>,
            origin: Point<Image>,
            scale: Scale<Image>,
            area: Rect<Logical>,
        ) -> Vec<u8> {
            let (sw, sh) = (src.width as usize, src.height as usize);
            let (ow, oh) = (area.w as usize, area.h as usize);
            let x0 = area.x.max(0) as u32;
            let y0 = area.y.max(0) as u32;
            let s = scale.get();
            let cols = taps(x0, area.w, s, f64::from(origin.x), sw);
            let rows = taps(y0, area.h, s, f64::from(origin.y), sh);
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
            let mut out = vec![0; ow * oh * 4];
            for (y, t) in rows.iter().enumerate() {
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
            out
        }
    }

    #[test]
    fn the_16_bit_sums_give_what_32_bit_ones_did() {
        let (w, h) = (61, 47);
        // Noise in all four bytes, from a fixed seed.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let noise: Vec<u8> = (0..w * h * 4)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        let images = [
            noise,
            // The largest sums, which in debug builds would overflow if a
            // 16-bit bound were wrong.
            vec![255; w * h * 4],
            image(w, h, |x, y| if (x + y) % 2 == 0 { 0 } else { 255 }),
            image(w, h, |x, _| if x % 3 == 1 { 255 } else { 0 }),
        ];
        let mut out = Vec::new();
        let mut cases = 0;
        // 2, 3 and 4 taps a pixel take their own loops, 5 and more another.
        for scale in [1.1f32, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 3.5, 4.5, 6.0, 9.0] {
            let lw = (w as f32 / scale) as i32;
            let lh = (h as f32 / scale) as i32;
            for area in [
                Rect::at(0, 0, lw as u32, lh as u32),
                Rect::at(1, 2, 7, 5),
                Rect::at(3, 1, 1, 1),
                // Past the image's right and bottom edges.
                Rect::at(lw - 2, lh - 3, 6, 7),
            ] {
                for origin in [Point::at(0, 0), Point::at(-3, 2), Point::at(5, -1)] {
                    for (i, px) in images.iter().enumerate() {
                        let src = view(px, w, h);
                        let s = Scale::new(scale);
                        let want = before::downscale_from(&src, origin, s, area);
                        downscale_from(&src, origin, s, area, &mut out);
                        assert_eq!(out, want, "image {i} at {scale}, {area:?} from {origin:?}");
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 11 * 4 * 3 * 4);
    }

    /// A fixed sequence of numbers below `n`.
    struct Seq(u64);

    impl Seq {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }

        /// `k` weights that sum to `ONE`, some of them 0.
        fn weights(&mut self, k: usize) -> Vec<u32> {
            let mut cuts: Vec<u32> = (1..k)
                .map(|_| self.below(u64::from(ONE) + 1) as u32)
                .collect();
            cuts.push(0);
            cuts.push(ONE);
            cuts.sort_unstable();
            cuts.windows(2).map(|c| c[1] - c[0]).collect()
        }
    }

    #[test]
    fn two_rows_sum_as_in_32_bits_for_every_pair_of_bytes() {
        let (r0, r1): (Vec<u8>, Vec<u8>) = (0..=255u8)
            .flat_map(|a| (0..=255u8).map(move |b| (a, b)))
            .unzip();
        let mut out = vec![0u16; r0.len()];
        let mut acc = Vec::new();
        let at_150 = [43691, 21845];
        for w0 in (0..=ONE)
            .step_by(4099)
            .chain(at_150)
            .chain([1, 255, 256, 32768, ONE])
        {
            let w = [w0, ONE - w0];
            rows_into(&[&r0, &r1], &w, &mut out, &mut acc);
            for (c, &o) in out.iter().enumerate() {
                let sum = u32::from(r0[c]) * w[0] + u32::from(r1[c]) * w[1];
                assert_eq!(
                    u32::from(o),
                    (sum + 0x80) >> 8,
                    "{} and {} at {w:?}",
                    r0[c],
                    r1[c]
                );
            }
        }
    }

    #[test]
    fn more_rows_sum_as_in_32_bits() {
        let mut seq = Seq(0x2545_f491_4f6c_dd1d);
        let mut out = vec![0u16; 1024];
        let mut acc = Vec::new();
        for k in 3..=7 {
            for round in 0..200 {
                let rows: Vec<Vec<u8>> = (0..k)
                    .map(|_| {
                        (0..out.len())
                            .map(|_| match round % 3 {
                                0 => 255,
                                _ => seq.below(256) as u8,
                            })
                            .collect()
                    })
                    .collect();
                let rs: Vec<&[u8]> = rows.iter().map(Vec::as_slice).collect();
                let w = seq.weights(k);
                rows_into(&rs, &w, &mut out, &mut acc);
                for (c, &o) in out.iter().enumerate() {
                    let sum: u32 = rs.iter().zip(&w).map(|(r, &w)| u32::from(r[c]) * w).sum();
                    assert_eq!(u32::from(o), (sum + 0x80) >> 8, "{k} rows, {w:?}");
                }
            }
        }
    }

    #[test]
    fn columns_sum_as_in_32_bits() {
        let mut seq = Seq(0x9e37_79b9_7f4a_7c15);
        let mut out = Vec::new();
        for n in 2..=7 {
            for round in 0..300 {
                // Output pixels of 1 to `n` taps; those of 1 have a whole
                // weight.
                let ow = 1 + seq.below(40) as usize;
                let mut first = Vec::new();
                let mut weights = vec![0; ow * n];
                for x in 0..ow {
                    first.push(seq.below(12) as usize);
                    let k = 1 + seq.below(n as u64) as usize;
                    let w = seq.weights(k);
                    weights[x * n..x * n + w.len()].copy_from_slice(&w);
                }
                let end = first.iter().max().map_or(0, |f| f + n);
                let taps = Taps {
                    n,
                    first,
                    weights,
                    end,
                };
                // Values in 1/256 steps, up to 255's; every third round all
                // at the largest.
                let column: Vec<u16> = (0..(end + n) * 4)
                    .map(|_| match round % 3 {
                        0 => 255 * 256,
                        _ => seq.below(255 * 256 + 1) as u16,
                    })
                    .collect();
                out.clear();
                out.resize(ow * 4, 0);
                ColWeights::new(&taps, 0).sum(&column, &mut out);
                for (i, &o) in out.iter().enumerate() {
                    let (x, c) = (i / 4, i % 4);
                    let (f, w) = taps.of(x);
                    let sum: u64 = (0..n)
                        .map(|k| u64::from(column[(f + k) * 4 + c]) * u64::from(w[k]))
                        .sum();
                    assert_eq!(u64::from(o), (sum + (1 << 23)) >> 24, "{n} taps, {w:?}");
                }
            }
        }
    }

    #[test]
    fn a_buffer_from_a_bigger_tile_is_rewritten_whole() {
        let px = image(30, 30, |x, y| ((x * 31 + y * 17) % 256) as u8);
        let src = view(&px, 30, 30);
        let mut out = vec![7; 4 * 20 * 20];
        downscale(&src, Scale::new(1.5), Rect::at(2, 3, 9, 8), &mut out);
        let mut fresh = Vec::new();
        downscale(&src, Scale::new(1.5), Rect::at(2, 3, 9, 8), &mut fresh);
        assert_eq!(out, fresh);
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
