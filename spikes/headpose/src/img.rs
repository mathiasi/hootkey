// SPDX-License-Identifier: GPL-3.0-or-later
//! What the models are fed: an RGB frame, a pyramid of halves, and a
//! tensor sampled from it through an affine map, for crops, letterboxes
//! and rotated face boxes. Platform-free. Frames are only borrowed and
//! the buffers reused: nothing is kept past the frame.
//!
//! Coordinates are continuous, with pixel centres at i + 0.5, so a point
//! at level L of the pyramid is the level-0 point divided by 2^L.

#[derive(Clone, Default)]
pub struct Rgb {
    pub w: usize,
    pub h: usize,
    /// RGB24, `w * h * 3` bytes, no padding.
    pub px: Vec<u8>,
}

impl Rgb {
    /// Each 2×2 block averaged into one pixel.
    pub fn half_into(&self, out: &mut Rgb) {
        let (w, h) = (self.w / 2, self.h / 2);
        out.w = w;
        out.h = h;
        out.px.clear();
        out.px.resize(w * h * 3, 0);
        let s = &self.px;
        let row = self.w * 3;
        for y in 0..h {
            for x in 0..w {
                let i = (2 * y) * row + (2 * x) * 3;
                for c in 0..3 {
                    let v = u16::from(s[i + c])
                        + u16::from(s[i + 3 + c])
                        + u16::from(s[i + row + c])
                        + u16::from(s[i + row + 3 + c]);
                    out.px[(y * w + x) * 3 + c] = ((v + 2) / 4) as u8;
                }
            }
        }
    }

    /// Bilinear at a continuous point; black outside.
    #[inline]
    pub fn sample(&self, u: f32, v: f32) -> [f32; 3] {
        // Outside these, no pixel of the frame is a neighbour; NaN fails too.
        // Checked before the casts, which saturate on far-off points.
        let (w, h) = (self.w as f32, self.h as f32);
        if !(u > -0.5 && u < w + 0.5 && v > -0.5 && v < h + 0.5) {
            return [0.0; 3];
        }
        let x = u - 0.5;
        let y = v - 0.5;
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        let (x0, y0) = (x0 as isize, y0 as isize);
        let mut acc = [0f32; 3];
        for (dy, wy) in [(0, 1.0 - fy), (1, fy)] {
            let yy = y0 + dy;
            if yy < 0 || yy >= self.h as isize || wy == 0.0 {
                continue;
            }
            for (dx, wx) in [(0, 1.0 - fx), (1, fx)] {
                let xx = x0 + dx;
                if xx < 0 || xx >= self.w as isize || wx == 0.0 {
                    continue;
                }
                let i = (yy as usize * self.w + xx as usize) * 3;
                let w = wx * wy;
                acc[0] += w * f32::from(self.px[i]);
                acc[1] += w * f32::from(self.px[i + 1]);
                acc[2] += w * f32::from(self.px[i + 2]);
            }
        }
        acc
    }
}

/// The frame and its halves, down to `levels` of them.
#[derive(Default)]
pub struct Pyramid {
    pub levels: Vec<Rgb>,
}

impl Pyramid {
    pub fn build(&mut self, levels: usize) {
        for l in 1..levels {
            if self.levels.len() <= l {
                self.levels.push(Rgb::default());
            }
            let (a, b) = self.levels.split_at_mut(l);
            a[l - 1].half_into(&mut b[0]);
        }
    }

    pub fn base(&self) -> &Rgb {
        &self.levels[0]
    }
}

/// Maps a destination point to a source point at level 0:
/// `x' = a x + b y + c`, `y' = d x + e y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine(pub [f64; 6]);

impl Affine {
    pub fn apply(&self, p: [f64; 2]) -> [f64; 2] {
        let m = &self.0;
        [
            m[0] * p[0] + m[1] * p[1] + m[2],
            m[3] * p[0] + m[4] * p[1] + m[5],
        ]
    }

    /// Source pixels per destination pixel.
    pub fn scale(&self) -> f64 {
        let m = &self.0;
        (m[0] * m[4] - m[1] * m[3]).abs().sqrt()
    }

    /// A `dw`×`dh` destination holding the whole `sw`×`sh` source, scaled to
    /// fit and centred, with black bars.
    pub fn letterbox(sw: f64, sh: f64, dw: f64, dh: f64) -> (Self, f64) {
        let k = (dw / sw).min(dh / sh);
        let ox = (dw - sw * k) / 2.0;
        let oy = (dh - sh * k) / 2.0;
        (Affine([1.0 / k, 0.0, -ox / k, 0.0, 1.0 / k, -oy / k]), k)
    }

    /// A `d`×`d` destination holding the square of side `size` at `centre`,
    /// turned by `angle` radians (clockwise in the image), so that the
    /// destination is upright.
    pub fn square(centre: [f64; 2], size: f64, angle: f64, d: f64) -> Self {
        let k = size / d;
        let (s, c) = angle.sin_cos();
        // src = centre + R(angle) * k * (dst - d/2)
        Affine([
            c * k,
            -s * k,
            centre[0] - (c - s) * k * d / 2.0,
            s * k,
            c * k,
            centre[1] - (s + c) * k * d / 2.0,
        ])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Rgb,
    Bgr,
}

/// How a model wants its input: size, layout, channel order, and
/// `value = pixel * scale + offset`.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub w: usize,
    pub h: usize,
    pub nchw: bool,
    pub order: Order,
    pub scale: f32,
    pub offset: f32,
    /// If set, samples come only from these pixels of the frame: left, top,
    /// right, bottom, inclusive. Past the edge, the edge pixel repeats, as
    /// resizing a cropped image does.
    pub clip: Option<[f32; 4]>,
}

/// Samples the destination through `m` from the pyramid level whose scale
/// is nearest without going below 1, and writes the tensor.
pub fn tensor(pyr: &Pyramid, m: Affine, spec: &Spec, out: &mut Vec<f32>) {
    let s = m.scale();
    let mut l = 0;
    // A clipped input reads the full frame: a smaller level's pixels already
    // average in pixels from outside the clip.
    while spec.clip.is_none() && l + 1 < pyr.levels.len() && s >= f64::from(1u32 << (l + 1)) {
        l += 1;
    }
    let src = &pyr.levels[l];
    let k = 1.0 / f64::from(1u32 << l);
    let mm = m.0.map(|v| v * k);
    let (w, h) = (spec.w, spec.h);
    out.clear();
    out.resize(w * h * 3, 0.0);
    let plane = w * h;
    // The clip's pixel centres at this level, as limits on the sample point.
    let lim = spec.clip.map(|[l, t, r, b]| {
        let at = |p: f32| ((f64::from(p) + 0.5) * k) as f32;
        [at(l), at(t), at(r), at(b)]
    });
    for y in 0..h {
        let yc = y as f64 + 0.5;
        for x in 0..w {
            let xc = x as f64 + 0.5;
            let mut u = (mm[0] * xc + mm[1] * yc + mm[2]) as f32;
            let mut v = (mm[3] * xc + mm[4] * yc + mm[5]) as f32;
            if let Some([l, t, r, b]) = lim {
                // max then min: an empty clip can't panic here.
                u = u.max(l).min(r);
                v = v.max(t).min(b);
            }
            let p = src.sample(u, v);
            let p = match spec.order {
                Order::Rgb => p,
                Order::Bgr => [p[2], p[1], p[0]],
            };
            for (c, pc) in p.iter().enumerate() {
                let val = pc * spec.scale + spec.offset;
                if spec.nchw {
                    out[c * plane + y * w + x] = val;
                } else {
                    out[(y * w + x) * 3 + c] = val;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: usize, h: usize) -> Rgb {
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                px.extend([(x * 255 / (w - 1)) as u8, (y * 255 / (h - 1)) as u8, 7]);
            }
        }
        Rgb { w, h, px }
    }

    #[test]
    fn letterbox_maps_corners_and_bars() {
        let (m, k) = Affine::letterbox(640.0, 480.0, 128.0, 128.0);
        assert!((k - 0.2).abs() < 1e-12);
        // Destination (0, 16) is the source's top-left corner.
        let p = m.apply([0.0, 16.0]);
        assert!(p[0].abs() < 1e-9 && p[1].abs() < 1e-9, "{p:?}");
        let q = m.apply([128.0, 112.0]);
        assert!((q[0] - 640.0).abs() < 1e-9 && (q[1] - 480.0).abs() < 1e-9);
    }

    #[test]
    fn square_turns_about_its_centre() {
        let m = Affine::square([100.0, 50.0], 40.0, std::f64::consts::FRAC_PI_2, 20.0);
        // The destination's centre is the box's centre.
        let c = m.apply([10.0, 10.0]);
        assert!((c[0] - 100.0).abs() < 1e-9 && (c[1] - 50.0).abs() < 1e-9);
        // Turned 90° clockwise: the destination's right is the image's down.
        let r = m.apply([20.0, 10.0]);
        assert!(
            (r[0] - 100.0).abs() < 1e-9 && (r[1] - 70.0).abs() < 1e-9,
            "{r:?}"
        );
        assert!((m.scale() - 2.0).abs() < 1e-12);
    }

    #[test]
    fn tensor_layouts_and_pyramid_level() {
        let mut pyr = Pyramid {
            levels: vec![ramp(64, 48)],
        };
        pyr.build(3);
        assert_eq!((pyr.levels[2].w, pyr.levels[2].h), (16, 12));
        let spec = Spec {
            w: 16,
            h: 12,
            nchw: true,
            order: Order::Bgr,
            scale: 1.0,
            offset: 0.0,
            clip: None,
        };
        let (m, _) = Affine::letterbox(64.0, 48.0, 16.0, 12.0);
        let mut out = Vec::new();
        tensor(&pyr, m, &spec, &mut out);
        assert_eq!(out.len(), 16 * 12 * 3);
        // BGR, planar: the first plane is blue, constant 7.
        assert!(out[..16 * 12].iter().all(|v| (*v - 7.0).abs() < 0.6));
        // Red rises left to right in the last plane.
        let red = &out[2 * 16 * 12..2 * 16 * 12 + 16];
        assert!(red.windows(2).all(|w| w[1] >= w[0]), "{red:?}");
        let nhwc = Spec {
            nchw: false,
            order: Order::Rgb,
            ..spec
        };
        tensor(&pyr, m, &nhwc, &mut out);
        assert!((out[2] - 7.0).abs() < 0.6);
    }

    #[test]
    fn a_clip_keeps_pixels_outside_the_crop_out() {
        // Black, with a white column just left of the crop and one just
        // right of it.
        let (w, h) = (32, 16);
        let mut px = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in [7, 16] {
                px[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&[255; 3]);
            }
        }
        let pyr = Pyramid {
            levels: vec![Rgb { w, h, px }],
        };
        // The crop is columns 8 to 15, rows 4 to 11, scaled up to 16×16:
        // the outer samples fall between the crop's edge and its neighbours.
        let m = Affine([0.5, 0.0, 8.0, 0.0, 0.5, 4.0]);
        let spec = Spec {
            w: 16,
            h: 16,
            nchw: false,
            order: Order::Rgb,
            scale: 1.0,
            offset: 0.0,
            clip: None,
        };
        let mut out = Vec::new();
        tensor(&pyr, m, &spec, &mut out);
        assert!(
            out.iter().any(|v| *v > 0.0),
            "unclipped, the white leaks in"
        );
        let clipped = Spec {
            clip: Some([8.0, 4.0, 15.0, 11.0]),
            ..spec
        };
        tensor(&pyr, m, &clipped, &mut out);
        assert!(out.iter().all(|v| *v == 0.0), "{out:?}");
    }

    #[test]
    fn far_and_nan_points_are_black() {
        let px = vec![200u8; 4 * 4 * 3];
        let f = Rgb { w: 4, h: 4, px };
        for (u, v) in [
            (f32::NAN, 1.0),
            (1.0, f32::INFINITY),
            (1e20, 1.0),
            (1.0, -1e20),
            (-0.5, 1.0),
            (4.5, 1.0),
        ] {
            assert_eq!(f.sample(u, v), [0.0; 3], "{u}, {v}");
        }
        // Half a pixel past the edge still reads a quarter of the edge.
        assert_eq!(f.sample(-0.25, 2.0), [50.0; 3]);
    }

    #[test]
    fn a_clip_isnt_undone_by_a_smaller_level() {
        // Black, white in column 8, just left of a crop from column 9. At
        // half size, column 4 averages columns 8 and 9: a clip read at that
        // level can't keep column 8 out.
        let (w, h) = (64, 32);
        let mut px = vec![0u8; w * h * 3];
        for y in 0..h {
            px[(y * w + 8) * 3..(y * w + 8) * 3 + 3].copy_from_slice(&[255; 3]);
        }
        let mut pyr = Pyramid {
            levels: vec![Rgb { w, h, px }],
        };
        pyr.build(3);
        // Columns 9 to 24, rows 0 to 15, down to 8×8: a scale of 2, which
        // would pick the half-size level.
        let m = Affine([2.0, 0.0, 9.0, 0.0, 2.0, 0.0]);
        let spec = Spec {
            w: 8,
            h: 8,
            nchw: false,
            order: Order::Rgb,
            scale: 1.0,
            offset: 0.0,
            clip: Some([9.0, 0.0, 24.0, 15.0]),
        };
        let mut out = Vec::new();
        tensor(&pyr, m, &spec, &mut out);
        assert!(out.iter().all(|v| *v == 0.0), "{out:?}");
    }
}
