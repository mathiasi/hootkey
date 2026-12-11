// SPDX-License-Identifier: GPL-3.0-or-later
//! A camera frame as the backends hand it over, and its conversions: to grey
//! (the luma plane) and to RGB24 (BT.601, limited range, integer maths).
//! Platform-free, so its tests run anywhere. Frames are only ever borrowed
//! here: the output buffers are reused and nothing is kept.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Pix {
    Yuy2,
    Nv12,
}

pub struct Frame<'a> {
    pub pix: Pix,
    pub width: usize,
    pub height: usize,
    /// Bytes per row of the first plane.
    pub stride: usize,
    /// NV12 only: where the UV plane starts in `data`, and its stride.
    pub uv_offset: usize,
    pub uv_stride: usize,
    pub data: &'a [u8],
}

impl Frame<'_> {
    /// Whether `data` holds every row the conversions will read.
    pub fn check(&self) -> Result<(), String> {
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 || w % 2 != 0 {
            return Err(format!("unsupported size {w}x{h}"));
        }
        let need = match self.pix {
            Pix::Yuy2 => {
                if self.stride < 2 * w {
                    return Err(format!("YUY2 stride {} < {}", self.stride, 2 * w));
                }
                (h - 1) * self.stride + 2 * w
            }
            Pix::Nv12 => {
                if self.stride < w || self.uv_stride < w {
                    return Err("NV12 stride below width".into());
                }
                let y_end = (h - 1) * self.stride + w;
                let uv_end = self.uv_offset + (h.div_ceil(2) - 1) * self.uv_stride + w;
                if self.uv_offset < y_end {
                    return Err("NV12 UV plane overlaps Y".into());
                }
                uv_end
            }
        };
        if self.data.len() < need {
            return Err(format!("{} bytes, need {need}", self.data.len()));
        }
        Ok(())
    }
}

/// The luma plane, `width * height` bytes. Call `check` first.
pub fn to_grey(f: &Frame, out: &mut Vec<u8>) {
    let (w, h) = (f.width, f.height);
    out.clear();
    out.reserve(w * h);
    for y in 0..h {
        let row = &f.data[y * f.stride..];
        match f.pix {
            Pix::Yuy2 => out.extend(row[..2 * w].chunks_exact(2).map(|p| p[0])),
            Pix::Nv12 => out.extend_from_slice(&row[..w]),
        }
    }
}

#[inline]
fn clip(x: i32) -> u8 {
    x.clamp(0, 255) as u8
}

#[inline]
fn rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = 298 * (i32::from(y) - 16);
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    [
        clip((c + 409 * e + 128) >> 8),
        clip((c - 100 * d - 208 * e + 128) >> 8),
        clip((c + 516 * d + 128) >> 8),
    ]
}

/// RGB24, `width * height * 3` bytes. Call `check` first.
pub fn to_rgb(f: &Frame, out: &mut Vec<u8>) {
    let (w, h) = (f.width, f.height);
    out.clear();
    out.resize(w * h * 3, 0);
    for y in 0..h {
        let dst = &mut out[y * w * 3..][..w * 3];
        match f.pix {
            Pix::Yuy2 => {
                let src = &f.data[y * f.stride..][..2 * w];
                for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(6)) {
                    d[..3].copy_from_slice(&rgb(s[0], s[1], s[3]));
                    d[3..].copy_from_slice(&rgb(s[2], s[1], s[3]));
                }
            }
            Pix::Nv12 => {
                let ys = &f.data[y * f.stride..][..w];
                let uv = &f.data[f.uv_offset + (y / 2) * f.uv_stride..][..w];
                for (x, d) in dst.chunks_exact_mut(3).enumerate() {
                    let c = x & !1;
                    d.copy_from_slice(&rgb(ys[x], uv[c], uv[c + 1]));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yuy2(data: &[u8], w: usize, h: usize, stride: usize) -> Frame<'_> {
        Frame {
            pix: Pix::Yuy2,
            width: w,
            height: h,
            stride,
            uv_offset: 0,
            uv_stride: 0,
            data,
        }
    }

    #[test]
    fn yuy2_to_grey_takes_every_other_byte() {
        let data = [10, 128, 20, 128, 0, 0, 30, 128, 40, 128, 0, 0];
        let f = yuy2(&data, 2, 2, 6);
        f.check().unwrap();
        let mut out = Vec::new();
        to_grey(&f, &mut out);
        assert_eq!(out, [10, 20, 30, 40]);
    }

    #[test]
    fn nv12_to_grey_skips_row_padding() {
        // Y rows of 2 pixels in a stride of 4, then one UV row.
        let data = [1, 2, 9, 9, 3, 4, 9, 9, 128, 128, 9, 9];
        let f = Frame {
            pix: Pix::Nv12,
            width: 2,
            height: 2,
            stride: 4,
            uv_offset: 8,
            uv_stride: 4,
            data: &data,
        };
        f.check().unwrap();
        let mut out = Vec::new();
        to_grey(&f, &mut out);
        assert_eq!(out, [1, 2, 3, 4]);
        to_rgb(&f, &mut out);
        assert_eq!(out.len(), 12);
    }

    #[test]
    fn limited_range_white_black_and_red() {
        // Y U Y V: white then black, neutral chroma.
        let data = [235, 128, 16, 128];
        let mut out = Vec::new();
        to_rgb(&yuy2(&data, 2, 1, 4), &mut out);
        assert_eq!(out, [255, 255, 255, 0, 0, 0]);
        // BT.601 red: Y 81, U 90, V 240.
        let data = [81, 90, 81, 240];
        to_rgb(&yuy2(&data, 2, 1, 4), &mut out);
        assert_eq!(out, [255, 0, 0, 255, 0, 0]);
    }

    #[test]
    fn check_rejects_short_buffers_and_odd_widths() {
        let data = [0u8; 7];
        assert!(yuy2(&data, 2, 2, 4).check().is_err());
        assert!(yuy2(&data, 3, 1, 6).check().is_err());
        assert!(yuy2(&data[..4], 2, 1, 4).check().is_ok());
    }
}
