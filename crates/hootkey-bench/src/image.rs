// SPDX-License-Identifier: GPL-3.0-or-later
//! PNG in and out. Screenshots are BGRA in memory, as capture gives them.

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

/// An image's pixels, BGRA, top row first, without padding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bgra {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Bgra {
    pub fn view(&self) -> hootkey_vision::TileImage<'_> {
        hootkey_vision::TileImage {
            bgra: &self.px,
            stride: self.w * 4,
            width: self.w as u32,
            height: self.h as u32,
        }
    }

    pub fn to_rgb(&self) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(self.w * self.h * 3);
        for p in self.px.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        rgb
    }
}

/// Reads an 8-bit RGB or RGBA PNG.
pub fn load(path: &Path) -> Result<Bgra, String> {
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
    if info.bit_depth != png::BitDepth::Eight {
        return Err(err(&"not 8 bits per channel"));
    }
    buf.truncate(info.buffer_size());
    let (w, h) = (info.width as usize, info.height as usize);
    let px = match info.color_type {
        png::ColorType::Rgb => buf
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect(),
        png::ColorType::Rgba => buf
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
        other => return Err(err(&format!("{other:?}, not RGB or RGBA"))),
    };
    Ok(Bgra { w, h, px })
}

/// Writes 8-bit RGB.
pub fn save_rgb(path: &Path, w: usize, h: usize, rgb: &[u8]) -> Result<(), String> {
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
