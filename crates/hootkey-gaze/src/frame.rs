// SPDX-License-Identifier: GPL-3.0-or-later
//! A camera frame, lent for one read (D-063: YUY2 at 640×480), and the two
//! face models' inputs, sampled straight from it (D-066): YuNet's
//! half-size BGR image, and the 3DMM's 128×128 RGB crop of the face. No
//! whole-frame RGB copy is made, as Spike N's was.
//!
//! The frame is only borrowed. The inputs' buffers are reused, each frame
//! overwriting the last: nothing is kept past the next frame, and nothing
//! here writes to a file.
//!
//! The colours are BT.601, limited range, in integers, as Spike N converted
//! them; YuNet's 2×2 means and the 3DMM's bilinear samples are Spike N's
//! too, so the models see the numbers they saw there. Pixel centres are at
//! i + 0.5.

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::face::FaceBox;

/// How the camera lays out its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    /// Y, U, Y, V: two pixels in four bytes.
    Yuy2,
    /// A plane of Y, then one of U and V together at half size.
    Nv12,
}

/// One frame, borrowed for the length of a read.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub format: PixelFormat,
    pub width: usize,
    pub height: usize,
    /// Bytes from one row to the next, in each plane.
    pub stride: usize,
    /// The rows are stored bottom up.
    pub bottom_up: bool,
    pub data: &'a [u8],
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum FrameError {
    #[error("a {width}×{height} frame can't be read: the width must be even and neither may be 0")]
    Size { width: usize, height: usize },
    #[error("the frame's stride of {stride} bytes is too short for its width of {width}")]
    Stride { stride: usize, width: usize },
    #[error("the frame has {have} bytes and needs {need}")]
    Short { have: usize, need: usize },
}

impl Frame<'_> {
    /// Whether `data` holds every byte the sampling reads.
    pub fn check(&self) -> Result<(), FrameError> {
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 || w % 2 != 0 {
            return Err(FrameError::Size {
                width: w,
                height: h,
            });
        }
        let row = match self.format {
            PixelFormat::Yuy2 => 2 * w,
            PixelFormat::Nv12 => w,
        };
        if self.stride < row {
            return Err(FrameError::Stride {
                stride: self.stride,
                width: w,
            });
        }
        let rows = match self.format {
            PixelFormat::Yuy2 => h,
            PixelFormat::Nv12 => h + h.div_ceil(2),
        };
        let need = (rows - 1) * self.stride + row;
        if self.data.len() < need {
            return Err(FrameError::Short {
                have: self.data.len(),
                need,
            });
        }
        Ok(())
    }

    /// Where row `y` of a plane of `rows` rows starts, from `base`.
    fn row(&self, base: usize, rows: usize, y: usize) -> usize {
        let y = if self.bottom_up { rows - 1 - y } else { y };
        base + y * self.stride
    }

    /// The pixel at column `x` and row `y`, as RGB. Call [`Frame::check`]
    /// first; `x` and `y` must be inside.
    fn rgb(&self, x: usize, y: usize) -> [u8; 3] {
        let (luma, u, v) = match self.format {
            PixelFormat::Yuy2 => {
                let r = self.row(0, self.height, y) + 4 * (x / 2);
                (
                    self.data[r + 2 * (x % 2)],
                    self.data[r + 1],
                    self.data[r + 3],
                )
            }
            PixelFormat::Nv12 => {
                let luma = self.data[self.row(0, self.height, y) + x];
                let uv =
                    self.row(self.stride * self.height, self.height.div_ceil(2), y / 2) + (x & !1);
                (luma, self.data[uv], self.data[uv + 1])
            }
        };
        rgb(luma, u, v)
    }

    /// The bilinear sample at a point, with pixel centres at i + 0.5. The
    /// point is clamped to the frame first.
    fn sample(&self, u: f32, v: f32) -> [f32; 3] {
        let x = (u - 0.5).clamp(0.0, (self.width - 1) as f32);
        let y = (v - 0.5).clamp(0.0, (self.height - 1) as f32);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as usize, y0 as usize);
        let mut acc = [0f32; 3];
        for (yy, wy) in [(y0, 1.0 - fy), (y0 + 1, fy)] {
            if yy >= self.height || wy == 0.0 {
                continue;
            }
            for (xx, wx) in [(x0, 1.0 - fx), (x0 + 1, fx)] {
                if xx >= self.width || wx == 0.0 {
                    continue;
                }
                let p = self.rgb(xx, yy);
                for c in 0..3 {
                    acc[c] += wx * wy * f32::from(p[c]);
                }
            }
        }
        acc
    }
}

fn clip(x: i32) -> u8 {
    x.clamp(0, 255) as u8
}

/// BT.601, limited range, in integers.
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

/// YuNet's input size for a frame: half of it, each side padded up to a
/// multiple of 32. 640×480 gives 320×256.
pub fn half_size(width: usize, height: usize) -> (usize, usize) {
    let pad = |v: usize| v.div_ceil(32) * 32;
    (pad(width / 2), pad(height / 2))
}

/// YuNet's input: the frame at half size, each pixel the mean of a 2×2
/// block, BGR, 0 to 255, planar (NCHW), black in the padding. Call
/// [`Frame::check`] first.
pub fn half_bgr(frame: &Frame<'_>, out: &mut Vec<f32>) {
    let (w, h) = half_size(frame.width, frame.height);
    let plane = w * h;
    out.clear();
    out.resize(3 * plane, 0.0);
    for y in 0..frame.height / 2 {
        for x in 0..frame.width / 2 {
            let mut sum = [0u16; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = frame.rgb(2 * x + dx, 2 * y + dy);
                for c in 0..3 {
                    sum[c] += u16::from(p[c]);
                }
            }
            let i = y * w + x;
            // BGR: blue in the first plane.
            for (c, s) in sum.iter().rev().enumerate() {
                out[c * plane + i] = f32::from((s + 2) / 4);
            }
        }
    }
}

/// The 3DMM's crop of a face box, in the frame's pixels: the box clamped
/// to the frame, then 10% larger if that still fits, as Qualcomm's app
/// crops it. Left, top, right and bottom are inclusive pixel indices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crop {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Crop {
    /// The crop for `b`, or None if nothing of it is in the frame.
    pub fn of(b: FaceBox, width: usize, height: usize) -> Option<Self> {
        // `max` and `min` would turn a NaN into the frame's edge.
        if ![b.x, b.y, b.width, b.height].iter().all(|v| v.is_finite()) {
            return None;
        }
        let (iw, ih) = (width as f32, height as f32);
        let mut l = b.x.floor().max(0.0);
        let mut t = b.y.floor().max(0.0);
        let mut r = (b.x + b.width).floor().min(iw - 1.0);
        let mut bo = (b.y + b.height).floor().min(ih - 1.0);
        let (w, h) = (r - l, bo - t);
        let (bl, bt, bw, bh) = (
            l - (w * 0.05).floor(),
            t - (h * 0.05).floor(),
            (w * 1.1).floor(),
            (h * 1.1).floor(),
        );
        // Only if it fits and holds every pixel of the clamped crop: a box
        // under 10 pixels would lose its last row and column.
        if bw >= 1.0
            && bh >= 1.0
            && bl >= 0.0
            && bt >= 0.0
            && bw - 1.0 + bl < iw
            && bh - 1.0 + bt < ih
            && bw - 1.0 + bl >= r
            && bh - 1.0 + bt >= bo
        {
            (l, t, r, bo) = (bl, bt, bw - 1.0 + bl, bh - 1.0 + bt);
        }
        (r >= l && bo >= t).then_some(Self {
            left: l,
            top: t,
            right: r,
            bottom: bo,
        })
    }

    pub fn width(&self) -> f32 {
        self.right - self.left + 1.0
    }

    pub fn height(&self) -> f32 {
        self.bottom - self.top + 1.0
    }

    /// A point the 3DMM gives, in its `size`×`size` input's pixels with
    /// the origin at the centre, in the frame's pixels.
    pub fn to_frame(self, p: [f32; 2], size: usize) -> [f32; 2] {
        let s = size as f32;
        [
            (p[0] + s / 2.0) * self.width() / s + self.left,
            (p[1] + s / 2.0) * self.height() / s + self.top,
        ]
    }
}

/// The 3DMM's input: `crop` resized to `size`×`size`, bilinear, sampled
/// only from inside the crop, so its edge pixels repeat rather than blend
/// with pixels outside. RGB, 0 to 1, planar (NCHW). Call [`Frame::check`]
/// first.
pub fn crop_rgb(frame: &Frame<'_>, crop: &Crop, size: usize, out: &mut Vec<f32>) {
    let plane = size * size;
    out.clear();
    out.resize(3 * plane, 0.0);
    let (kx, ky) = (crop.width() / size as f32, crop.height() / size as f32);
    for y in 0..size {
        let v = (ky * (y as f32 + 0.5) + crop.top).clamp(crop.top + 0.5, crop.bottom + 0.5);
        for x in 0..size {
            let u = (kx * (x as f32 + 0.5) + crop.left).clamp(crop.left + 0.5, crop.right + 0.5);
            let p = frame.sample(u, v);
            for (c, pc) in p.iter().enumerate() {
                out[c * plane + y * size + x] = pc / 255.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landmarks::SIZE;

    /// A YUY2 frame whose luma rises left to right and whose chroma is
    /// neutral: grey, brighter to the right.
    fn ramp(w: usize, h: usize, stride: usize) -> Vec<u8> {
        let mut data = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                data[y * stride + 2 * x] = (16 + x * 219 / (w - 1)) as u8;
                data[y * stride + 2 * x + 1] = 128;
            }
        }
        data
    }

    fn yuy2(data: &[u8], w: usize, h: usize, stride: usize) -> Frame<'_> {
        Frame {
            format: PixelFormat::Yuy2,
            width: w,
            height: h,
            stride,
            bottom_up: false,
            data,
        }
    }

    #[test]
    fn the_colours_are_bt601_limited_range() {
        assert_eq!(rgb(16, 128, 128), [0, 0, 0]);
        assert_eq!(rgb(235, 128, 128), [255, 255, 255]);
        // Red, as BT.601 codes it.
        let [r, g, b] = rgb(81, 90, 240);
        assert!(r > 250 && g < 5 && b < 5, "{r} {g} {b}");
    }

    #[test]
    fn a_frame_too_short_or_odd_is_refused() {
        let data = ramp(8, 4, 16);
        assert_eq!(yuy2(&data, 8, 4, 16).check(), Ok(()));
        assert_eq!(
            yuy2(&data[..data.len() - 1], 8, 4, 16).check(),
            Err(FrameError::Short { have: 63, need: 64 })
        );
        assert!(matches!(
            yuy2(&data, 7, 4, 16).check(),
            Err(FrameError::Size { .. })
        ));
        assert!(matches!(
            yuy2(&data, 8, 4, 12).check(),
            Err(FrameError::Stride { .. })
        ));
        let nv12 = Frame {
            format: PixelFormat::Nv12,
            data: &[0; 8 * 4 + 8 * 2],
            stride: 8,
            ..yuy2(&data, 8, 4, 16)
        };
        assert_eq!(nv12.check(), Ok(()));
    }

    #[test]
    fn nv12_and_yuy2_give_the_same_colours() {
        // 4×2 pixels: Y 16..=235 across, one chroma pair per 2×2 block.
        let ys = [16u8, 90, 160, 235];
        let (us, vs) = ([90u8, 200], [240u8, 60]);
        let mut y2 = Vec::new();
        for _ in 0..2 {
            for b in 0..2 {
                y2.extend([ys[2 * b], us[b], ys[2 * b + 1], vs[b]]);
            }
        }
        let mut nv = Vec::new();
        for _ in 0..2 {
            nv.extend(ys);
        }
        nv.extend([us[0], vs[0], us[1], vs[1]]);
        let a = yuy2(&y2, 4, 2, 8);
        let b = Frame {
            format: PixelFormat::Nv12,
            stride: 4,
            data: &nv,
            ..a
        };
        b.check().unwrap();
        for y in 0..2 {
            for x in 0..4 {
                assert_eq!(a.rgb(x, y), b.rgb(x, y), "({x}, {y})");
            }
        }
    }

    #[test]
    fn bottom_up_rows_are_turned_the_right_way() {
        // Row 0 black, row 1 white, stored bottom up.
        let mut data = vec![128u8; 2 * 4 * 2];
        for x in 0..2 {
            data[2 * x] = 235;
            data[8 + 2 * x] = 16;
        }
        let f = Frame {
            bottom_up: true,
            ..yuy2(&data, 2, 2, 8)
        };
        assert_eq!(f.rgb(0, 0), [0, 0, 0]);
        assert_eq!(f.rgb(1, 1), [255, 255, 255]);
    }

    #[test]
    fn yunets_input_is_the_half_size_frame_in_bgr_padded() {
        let (w, h) = (640, 480);
        let data = ramp(w, h, 2 * w + 32);
        let f = yuy2(&data, w, h, 2 * w + 32);
        f.check().unwrap();
        assert_eq!(half_size(w, h), (320, 256));
        let mut out = Vec::new();
        half_bgr(&f, &mut out);
        assert_eq!(out.len(), 3 * 320 * 256);
        let plane = 320 * 256;
        // Grey: the three planes agree, and brighten to the right.
        let row = &out[..320];
        assert!(row.windows(2).all(|p| p[1] >= p[0]), "{row:?}");
        assert_eq!(out[0], 0.0);
        assert!((out[319] - 255.0).abs() <= 1.0, "{}", out[319]);
        for i in [0, 100, 319, 239 * 320 + 7] {
            assert_eq!(out[i], out[plane + i]);
            assert_eq!(out[i], out[2 * plane + i]);
        }
        // The padding, rows 240 to 255, is black.
        assert!(out[240 * 320..plane].iter().all(|v| *v == 0.0));
        // Each pixel is the rounded mean of its 2×2 block.
        let block = [f.rgb(20, 10), f.rgb(21, 10), f.rgb(20, 11), f.rgb(21, 11)];
        let sum: u16 = block.iter().map(|p| u16::from(p[0])).sum();
        assert_eq!(out[2 * plane + 5 * 320 + 10], f32::from((sum + 2) / 4));
    }

    #[test]
    fn half_bgr_puts_blue_first_and_red_last() {
        let (w, h) = (640, 480);
        // Reddish: V above 128, U below, so red and blue differ.
        let data: Vec<u8> = [128u8, 64, 128, 200]
            .iter()
            .copied()
            .cycle()
            .take(2 * w * h)
            .collect();
        let f = yuy2(&data, w, h, 2 * w);
        f.check().unwrap();
        let [r, g, b] = f.rgb(0, 0);
        assert!(r > b + 50, "{r} {b}");
        let mut out = Vec::new();
        half_bgr(&f, &mut out);
        let plane = 320 * 256;
        for i in [0, 7 * 320 + 9] {
            assert_eq!(
                [out[i], out[plane + i], out[2 * plane + i]],
                [f32::from(b), f32::from(g), f32::from(r)]
            );
        }
    }

    #[test]
    fn the_crop_is_the_box_10_percent_larger_if_it_fits() {
        let b = FaceBox {
            x: 200.4,
            y: 100.0,
            width: 200.0,
            height: 240.0,
        };
        let c = Crop::of(b, 640, 480).unwrap();
        // 200 by 240, made 220 by 264 about the same corner less 5%.
        assert_eq!(
            c,
            Crop {
                left: 190.0,
                top: 88.0,
                right: 409.0,
                bottom: 351.0
            }
        );
        assert_eq!((c.width(), c.height()), (220.0, 264.0));
        // At the frame's edge it isn't enlarged, only clamped.
        let edge = FaceBox { x: -10.0, ..b };
        let c = Crop::of(edge, 640, 480).unwrap();
        assert_eq!((c.left, c.right), (0.0, 190.0));
        // A small box keeps its pixels: 100 to 108 stays 100 to 108, where
        // the rule alone would end at 107.
        let small = FaceBox {
            x: 100.0,
            y: 100.0,
            width: 8.0,
            height: 8.0,
        };
        let c = Crop::of(small, 640, 480).unwrap();
        assert_eq!(
            (c.left, c.right, c.top, c.bottom),
            (100.0, 108.0, 100.0, 108.0)
        );
        // Wholly outside, or not numbers: no crop.
        let out = FaceBox { x: 700.0, ..b };
        assert_eq!(Crop::of(out, 640, 480), None);
        let nan = FaceBox { x: f32::NAN, ..b };
        assert_eq!(Crop::of(nan, 640, 480), None);
    }

    #[test]
    fn the_crop_maps_the_models_points_back() {
        let c = Crop {
            left: 100.0,
            top: 50.0,
            right: 355.0,
            bottom: 177.0,
        };
        // The 3DMM's input: its centre is the crop's centre; its corner,
        // the crop's.
        let (size, half) = (SIZE, SIZE as f32 / 2.0);
        assert_eq!(c.to_frame([0.0, 0.0], size), [228.0, 114.0]);
        assert_eq!(c.to_frame([-half, -half], size), [100.0, 50.0]);
        assert_eq!(c.to_frame([half, half], size), [356.0, 178.0]);
    }

    #[test]
    fn the_3dmms_input_reads_only_inside_the_crop() {
        // Black, with white columns just left and right of the crop.
        let (w, h) = (32, 16);
        let mut data = vec![0u8; 2 * w * h];
        for y in 0..h {
            for x in 0..w {
                data[y * 2 * w + 2 * x] = if x == 7 || x == 16 { 235 } else { 16 };
                data[y * 2 * w + 2 * x + 1] = 128;
            }
        }
        let f = yuy2(&data, w, h, 2 * w);
        f.check().unwrap();
        let crop = Crop {
            left: 8.0,
            top: 4.0,
            right: 15.0,
            bottom: 11.0,
        };
        let mut out = Vec::new();
        crop_rgb(&f, &crop, 16, &mut out);
        assert_eq!(out.len(), 3 * 16 * 16);
        assert!(out.iter().all(|v| *v == 0.0), "{out:?}");
        // A crop over the white column sees it, scaled to 0 to 1.
        let wide = Crop {
            right: 16.0,
            ..crop
        };
        crop_rgb(&f, &wide, 16, &mut out);
        let max = out.iter().copied().fold(0.0, f32::max);
        assert!((max - 1.0).abs() < 1e-6, "{max}");
    }
}
