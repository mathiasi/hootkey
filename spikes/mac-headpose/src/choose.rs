// SPDX-License-Identifier: GPL-3.0-or-later
//! Which camera, which of its formats and which frames: the choices that
//! need no camera to test.

/// What a camera is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    BuiltIn,
    /// An iPhone used as a webcam. To an app without
    /// `NSCameraUseContinuityCameraDeviceType` in its Info.plist, macOS gives
    /// it a built-in camera's type, so the type alone can't tell them apart.
    Phone,
    External,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Phone => "iPhone",
            Self::External => "external",
        }
    }
}

/// The camera `choice` names. `built-in` is the Mac's own, by what it is,
/// since macOS translates the names. Anything else is a part of a name,
/// ignoring case. An iPhone is only picked by its name, and after the others.
pub fn camera(cameras: &[(Kind, &str)], choice: &str) -> Option<usize> {
    let want = choice.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    if want == "built-in" {
        return cameras.iter().position(|c| c.0 == Kind::BuiltIn);
    }
    let named = |phone: bool| {
        cameras
            .iter()
            .position(|c| (c.0 == Kind::Phone) == phone && c.1.to_lowercase().contains(&want))
    };
    named(false).or_else(|| named(true))
}

/// One of a camera's formats, and the lowest and highest rate of each of its
/// ranges.
#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    /// Its pixels' four-character code.
    pub pixels: u32,
    pub rates: Vec<(f64, f64)>,
}

/// A format, one of its ranges, and the rate to ask for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picked {
    pub format: usize,
    pub range: usize,
    pub fps: f64,
}

pub const NV12: u32 = u32::from_be_bytes(*b"420v");

/// The format nearest to `width`×`height` at `fps`: that size if it's there,
/// else the smallest that covers it, else the largest. Then that rate, else
/// the slowest above it, else the fastest below it.
pub fn format(formats: &[Format], (width, height): (u32, u32), fps: f64) -> Option<Picked> {
    let mut all = Vec::new();
    for (i, f) in formats.iter().enumerate() {
        let area = |w: u32, h: u32| i64::from(w) * i64::from(h);
        let more = area(f.width, f.height) - area(width, height);
        let covers = f.width >= width && f.height >= height;
        for (j, &(low, high)) in f.rates.iter().enumerate() {
            if !(low.is_finite() && high.is_finite() && high > 0.0) {
                continue;
            }
            let rate = fps.clamp(low.min(high), high);
            let key = (
                (!covers, more.abs()),
                (rate < fps - 0.01, (rate - fps).abs()),
                f.pixels != NV12,
            );
            all.push((
                key,
                Picked {
                    format: i,
                    range: j,
                    fps: rate,
                },
            ));
        }
    }
    all.into_iter()
        .min_by(|(a, _), (b, _)| {
            (a.0.cmp(&b.0))
                .then(a.1.0.cmp(&b.1.0))
                .then(a.1.1.total_cmp(&b.1.1))
                .then(a.2.cmp(&b.2))
        })
        .map(|(_, p)| p)
}

/// Lets frames through at `want` a second when the camera can't go that slow.
#[derive(Clone, Debug)]
pub struct Pace {
    /// Seconds between frames let through, and between the camera's.
    every: f64,
    camera: f64,
    due: Option<f64>,
}

impl Pace {
    /// None when the camera is no faster than `want`: every frame is wanted.
    pub fn new(want: f64, camera: f64) -> Option<Self> {
        (want > 0.0 && camera > want * 1.01).then(|| Self {
            every: 1.0 / want,
            camera: 1.0 / camera,
            due: None,
        })
    }

    /// Whether the frame taken at `t` seconds is wanted.
    pub fn take(&mut self, t: f64) -> bool {
        // Frames come a little early or late, so half a frame early is due.
        let due = self.due.unwrap_or(t);
        if t < due - self.camera / 2.0 {
            return false;
        }
        // After a gap it starts again from here, with no burst to catch up.
        let late = t > due + self.every;
        self.due = Some(if late { t } else { due } + self.every);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MJPEG: u32 = u32::from_be_bytes(*b"dmb1");

    #[test]
    fn an_iphone_is_never_the_built_in_camera() {
        let cams = [
            (Kind::Phone, "Some iPhone Camera"),
            (Kind::External, "Logitech StreamCam"),
            (Kind::BuiltIn, "FaceTime HD-kamera"),
        ];
        assert_eq!(camera(&cams, "built-in"), Some(2));
        assert_eq!(camera(&cams[..2], "built-in"), None);
        assert_eq!(camera(&cams, "streamcam"), Some(1));
        // "cam" is in all three names: the phone comes last.
        assert_eq!(camera(&cams, "cam"), Some(1));
        assert_eq!(camera(&cams, "iphone"), Some(0));
        assert_eq!(camera(&cams, "c920"), None);
        assert_eq!(camera(&cams, " "), None);
    }

    fn f(width: u32, height: u32, pixels: u32, rates: &[(f64, f64)]) -> Format {
        Format {
            width,
            height,
            pixels,
            rates: rates.to_vec(),
        }
    }

    #[test]
    fn the_size_comes_first_then_the_rate() {
        let each = |r: &[f64]| r.iter().map(|&r| (r, r)).collect::<Vec<_>>();
        let formats = [
            f(1920, 1080, NV12, &each(&[5.0, 30.0])),
            f(640, 480, MJPEG, &each(&[5.0])),
            f(640, 480, NV12, &each(&[30.0, 10.0, 5.0])),
            f(320, 240, NV12, &each(&[5.0])),
        ];
        let got = |w, h, fps| format(&formats, (w, h), fps).map(|p| (p.format, p.range, p.fps));
        // Both 640×480s have 5 fps; the uncompressed one wins.
        assert_eq!(got(640, 480, 5.0), Some((2, 2, 5.0)));
        // No 7 fps: the slowest above it. No 60: the fastest below it.
        assert_eq!(got(640, 480, 7.0), Some((2, 1, 10.0)));
        assert_eq!(got(640, 480, 60.0), Some((2, 0, 30.0)));
        // No such size: the smallest that covers it, else the largest.
        assert_eq!(got(800, 600, 5.0), Some((0, 0, 5.0)));
        assert_eq!(got(3840, 2160, 5.0), Some((0, 0, 5.0)));
        assert_eq!(format(&[], (640, 480), 5.0), None);
    }

    #[test]
    fn a_range_gives_any_rate_within_it() {
        let formats = [f(640, 480, NV12, &[(1.0, 30.0)])];
        let fps = |want| format(&formats, (640, 480), want).map(|p| p.fps);
        assert_eq!(fps(5.0), Some(5.0));
        assert_eq!(fps(0.5), Some(1.0));
        assert_eq!(fps(60.0), Some(30.0));
    }

    #[test]
    fn a_fast_camera_is_thinned_out_evenly() {
        assert!(Pace::new(5.0, 5.0).is_none());
        assert!(Pace::new(5.0, 2.0).is_none());
        let mut p = Pace::new(5.0, 30.0).unwrap();
        // 10 s at 30 fps, each frame up to 5 ms early or late.
        let taken: Vec<f64> = (0..300)
            .map(|i| f64::from(i) / 30.0 + f64::from(i * 7 % 11 - 5) / 1000.0)
            .filter(|&t| p.take(t))
            .collect();
        assert_eq!(taken.len(), 50);
        assert!(taken.windows(2).all(|w| (w[1] - w[0] - 0.2).abs() < 0.02));
        // After 10 s without frames, one is taken and the next waits.
        assert!(p.take(20.0));
        assert!(!p.take(20.033));
        assert!(p.take(20.2));
    }
}
