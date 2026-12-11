// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera as the gaze thread sees it, and the choices made about it
//! that need no camera to test: which device, and which of its formats
//! (D-063, D-066). The Windows reader is in `win/camera.rs`.

#![forbid(unsafe_code)]

use std::fmt;

use crate::frame::{Frame, PixelFormat};

/// The size gaze reads at (D-063).
pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 480;
/// The rate it asks for (D-066).
pub const FPS: u32 = 5;
/// The slowest rate it takes. A pause waits for the read to return, and
/// closing took 469 ms in D-068's one live run: slower, M4's release
/// within 1 s would be out of reach even when reads don't stall.
pub const MIN_FPS: f64 = 2.0;

/// A camera the system lists.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CameraInfo {
    /// The device's ID: on Windows, Media Foundation's symbolic link. The
    /// calibration is tied to it (M4, "Calibration").
    pub id: String,
    /// Its friendly name, such as "HD Pro Webcam C920".
    pub name: String,
}

/// The camera `choice` names: the one whose ID is `choice`, ignoring case,
/// else the first whose name holds it, ignoring case.
pub fn pick_camera<'a>(cameras: &'a [CameraInfo], choice: &str) -> Option<&'a CameraInfo> {
    let want = choice.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    cameras
        .iter()
        .find(|c| c.id.to_lowercase() == want)
        .or_else(|| {
            cameras
                .iter()
                .find(|c| c.name.to_lowercase().contains(&want))
        })
}

/// One of the formats a camera offers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub pixels: PixelFormat,
    pub width: u32,
    pub height: u32,
    /// Frames a second.
    pub fps: f64,
}

/// The format to read: [`WIDTH`]×[`HEIGHT`] in YUY2, else NV12; at
/// [`FPS`] if offered, else the slowest rate above it, else the fastest of
/// at least [`MIN_FPS`].
/// At a faster rate the gaze thread drops frames without running the
/// models on them.
pub fn pick_format(formats: &[Format]) -> Option<usize> {
    let want = f64::from(FPS);
    for pixels in [PixelFormat::Yuy2, PixelFormat::Nv12] {
        let sized: Vec<usize> = (0..formats.len())
            .filter(|&i| {
                let f = &formats[i];
                f.pixels == pixels
                    && f.width == WIDTH
                    && f.height == HEIGHT
                    && f.fps.is_finite()
                    && f.fps >= MIN_FPS
            })
            .collect();
        let rate = |i: &usize| formats[*i].fps;
        // 5 fps, the nearest of those within 0.01: 5/1 before 5000/1001.
        let off = |i: &&usize| (rate(i) - want).abs();
        if let Some(&i) = sized
            .iter()
            .filter(|i| off(i) < 0.01)
            .min_by(|a, b| off(a).total_cmp(&off(b)))
        {
            return Some(i);
        }
        if let Some(&i) = sized
            .iter()
            .filter(|i| rate(i) > want)
            .min_by(|a, b| rate(a).total_cmp(&rate(b)))
        {
            return Some(i);
        }
        if let Some(&i) = sized.iter().max_by(|a, b| rate(a).total_cmp(&rate(b))) {
            return Some(i);
        }
    }
    None
}

/// Why the camera can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraError {
    /// No camera matches the choice: unplugged, or never there.
    NotFound(String),
    /// Another app is reading it: the first read failed with
    /// `MF_E_HW_MFT_FAILED_START_STREAMING` (D-063).
    Busy,
    /// It offers no format gaze reads.
    NoFormat,
    /// A call failed: which step, and the system's code and words.
    Failed {
        step: &'static str,
        code: u32,
        message: String,
    },
}

impl fmt::Display for CameraError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(choice) => write!(f, "no camera matches {choice:?}"),
            Self::Busy => write!(f, "another app is using the camera"),
            Self::NoFormat => write!(
                f,
                "the camera offers no {WIDTH}×{HEIGHT} YUY2 or NV12 format at {MIN_FPS} fps or more"
            ),
            Self::Failed {
                step,
                code,
                message,
            } => write!(f, "{step} failed with 0x{code:08X}: {message}"),
        }
    }
}

/// An open camera. Dropping it closes it and lets the device go.
pub trait Camera {
    /// Waits for the next frame and lends it to `f`. False if the read
    /// gave no frame. After an error the camera is dropped, not read
    /// again.
    fn read(&mut self, f: &mut dyn FnMut(&Frame<'_>)) -> Result<bool, CameraError>;

    /// The rate the camera was set to, frames a second, if known.
    fn frame_rate(&self) -> Option<f64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(id: &str, name: &str) -> CameraInfo {
        CameraInfo {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn a_camera_is_picked_by_its_id_then_its_name() {
        let cams = [
            cam(r"\\?\usb#vid_04f2&pid_b7b4", "Integrated Camera"),
            cam(r"\\?\usb#vid_046d&pid_082d", "HD Pro Webcam C920"),
            cam(r"\\?\usb#vid_04f2&pid_b7b5", "Integrated IR Camera"),
        ];
        assert_eq!(pick_camera(&cams, "c920"), Some(&cams[1]));
        assert_eq!(
            pick_camera(&cams, r"\\?\USB#VID_04F2&PID_B7B5"),
            Some(&cams[2])
        );
        assert_eq!(pick_camera(&cams, "camera"), Some(&cams[0]));
        assert_eq!(pick_camera(&cams, "brio"), None);
        assert_eq!(pick_camera(&cams, "  "), None);
    }

    fn f(pixels: PixelFormat, width: u32, fps: f64) -> Format {
        Format {
            pixels,
            width,
            height: width * 3 / 4,
            fps,
        }
    }

    #[test]
    fn yuy2_at_640_and_5_fps_is_picked_first() {
        use PixelFormat::{Nv12, Yuy2};
        let formats = [
            f(Yuy2, 640, 30.0),
            f(Nv12, 640, 5.0),
            f(Yuy2, 320, 5.0),
            f(Yuy2, 640, 5.0),
            f(Yuy2, 640, 10.0),
        ];
        assert_eq!(pick_format(&formats), Some(3));
        // An exact 5 fps before one a hair under it, in either order.
        let ntsc = f(Yuy2, 640, 5000.0 / 1001.0);
        let five = f(Yuy2, 640, 5.0);
        assert_eq!(pick_format(&[ntsc, five]), Some(1));
        assert_eq!(pick_format(&[five, ntsc]), Some(0));
        assert_eq!(pick_format(&[ntsc]), Some(0));
        // Without 5 fps, the slowest above it; without one above, the
        // fastest.
        assert_eq!(pick_format(&formats[..3]), Some(0));
        assert_eq!(
            pick_format(&[f(Yuy2, 640, 10.0), f(Yuy2, 640, 15.0)]),
            Some(0)
        );
        assert_eq!(
            pick_format(&[f(Yuy2, 640, 2.0), f(Yuy2, 640, 3.0)]),
            Some(1)
        );
        // NV12 only if there is no YUY2 at the size.
        assert_eq!(pick_format(&formats[1..3]), Some(0));
        assert_eq!(pick_format(&[f(Yuy2, 1280, 5.0)]), None);
        assert_eq!(pick_format(&[f(Yuy2, 640, f64::NAN)]), None);
        // Under 2 fps a pause could hold the camera past 1 s.
        assert_eq!(
            pick_format(&[f(Yuy2, 640, 1.0), f(Yuy2, 640, 2.0)]),
            Some(1)
        );
        assert_eq!(pick_format(&[f(Yuy2, 640, 1.0)]), None);
    }

    #[test]
    fn errors_say_what_failed() {
        let e = CameraError::Failed {
            step: "read",
            code: 0xC00D_3EA2,
            message: "gone".into(),
        };
        assert_eq!(e.to_string(), "read failed with 0xC00D3EA2: gone");
        assert_eq!(
            CameraError::NotFound("C920".into()).to_string(),
            "no camera matches \"C920\""
        );
        assert_eq!(
            CameraError::NoFormat.to_string(),
            "the camera offers no 640×480 YUY2 or NV12 format at 2 fps or more"
        );
    }
}
