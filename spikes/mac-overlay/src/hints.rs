// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the hints go, what they say, and their glyphs as bitmaps.

use std::ffi::c_void;

use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFRetained, CFString, CFType, CGFloat,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo,
};
use objc2_core_text::{CTFont, CTFontUIFontType, CTLine, kCTFontAttributeName};

/// M1's default alphabet on a Danish layout.
pub const ALPHABET: [char; 10] = ['A', 'S', 'D', 'F', 'J', 'K', 'L', 'Æ', 'G', 'H'];

/// One label, in points from the display's top-left corner.
#[derive(Clone, Copy, Debug)]
pub struct Hint {
    pub x: f64,
    pub y: f64,
    /// Indices into [`ALPHABET`].
    pub keys: [usize; 2],
    pub len: usize,
}

pub const HINT_H: f64 = 18.0;
pub const GLYPH_W: f64 = 12.0;
pub const GLYPH_H: f64 = 16.0;
pub const PAD: f64 = 3.0;

impl Hint {
    pub fn width(&self) -> f64 {
        self.len as f64 * GLYPH_W + 2.0 * PAD
    }
}

/// A small generator, so that every run has the same hints and intervals.
#[derive(Clone, Copy, Debug)]
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// Below `limit`.
    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit.max(1)
    }
}

/// `n` hints spread over a `w` × `h` display, different for every `seed`.
/// The first ones have one key, as M1's labels do.
pub fn layout(n: usize, w: f64, h: f64, seed: u64) -> Vec<Hint> {
    let mut random = Random::new(seed + 1);
    let mut within = |limit: f64| random.below(limit.max(1.0) as u64) as f64;
    (0..n)
        .map(|i| Hint {
            x: within(w - 40.0),
            y: 40.0 + within(h - 80.0),
            keys: [i % 10, (i / 10) % 10],
            len: if i < 5 { 1 } else { 2 },
        })
        .collect()
}

/// One character, black on nothing, `scale` pixels to the point.
#[derive(Debug)]
pub struct Glyph {
    pub image: Option<CFRetained<CGImage>>,
    /// How much of each pixel is covered, top row first.
    pub coverage: Vec<u8>,
    pub w: usize,
    pub h: usize,
}

pub fn glyphs(scale: f64) -> Vec<Glyph> {
    ALPHABET.iter().map(|&c| glyph(c, scale)).collect()
}

fn glyph(c: char, scale: f64) -> Glyph {
    let (w, h) = ((GLYPH_W * scale) as usize, (GLYPH_H * scale) as usize);
    let mut pixels = vec![0u8; w * h * 4];
    let mut out = Glyph {
        image: None,
        coverage: vec![0; w * h],
        w,
        h,
    };
    let Some(space) = CGColorSpace::new_device_rgb() else {
        return out;
    };
    // SAFETY: the buffer has the size that the width, height and row length
    // say, and outlives the context.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    };
    let Some(context) = context else {
        return out;
    };
    // SAFETY: a UI font of a fixed kind and size, with no language.
    let font = unsafe {
        CTFont::new_ui_font_for_language(
            CTFontUIFontType::EmphasizedSystem,
            12.0 * scale as CGFloat,
            None,
        )
    };
    let Some(font) = font else {
        return out;
    };
    // SAFETY: a constant of the framework's.
    let key = unsafe { kCTFontAttributeName };
    let font: &CFType = &font;
    let attributes = CFDictionary::<CFString, CFType>::from_slices(&[key], &[font]);
    let text = CFString::from_str(&c.to_string());
    // SAFETY: the attributes are a CTFont under the font's key.
    let string =
        unsafe { CFAttributedString::new(None, Some(&text), Some(attributes.as_opaque())) };
    let Some(string) = string else {
        return out;
    };
    // SAFETY: the string and the context are alive, and no bounds are asked
    // for through pointers.
    unsafe {
        let line = CTLine::with_attributed_string(&string);
        let width = line.typographic_bounds(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        CGContext::set_text_position(Some(&context), (w as f64 - width) / 2.0, h as f64 * 0.25);
        line.draw(&context);
    }
    out.image = CGBitmapContextCreateImage(Some(&context));
    drop(context);
    for (to, from) in out.coverage.iter_mut().zip(pixels.as_chunks::<4>().0) {
        *to = from[3];
    }
    out
}

/// The marker's colours: each channel fully on or off, so that they survive
/// the display's colour profile. Code 0 is none of them.
pub const COLORS: [[f64; 3]; 6] = [
    [1.0, 0.0, 0.0],
    [0.0, 1.0, 0.0],
    [0.0, 0.0, 1.0],
    [0.0, 1.0, 1.0],
    [1.0, 0.0, 1.0],
    [1.0, 1.0, 0.0],
];

/// The marker's side, in points.
pub const MARKER: f64 = 12.0;

/// Which of [`COLORS`], from 1, a pixel is; 0 for anything else.
pub fn code(r: u8, g: u8, b: u8) -> u8 {
    let mut key = [0.0; 3];
    for (k, v) in key.iter_mut().zip([r, g, b]) {
        *k = match v {
            0..=85 => 0.0,
            170..=255 => 1.0,
            _ => return 0,
        };
    }
    COLORS
        .iter()
        .position(|c| *c == key)
        .map_or(0, |i| i as u8 + 1)
}
