// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera as the gaze thread sees it, and the choices Windows makes
//! about it that need no camera to test: which device, and which of its
//! formats (D-063, D-066). The readers are in `win/camera.rs` and
//! `mac/camera.rs`, and the Mac's choices in `mac_camera.rs`.

#![forbid(unsafe_code)]

use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use thiserror::Error;

#[cfg(any(windows, test))]
use crate::frame::PixelFormat;

/// The size gaze reads at (D-063).
pub const WIDTH: u32 = 640;
pub const HEIGHT: u32 = 480;
/// The rate it reads at (D-066, D-m94gc): Windows asks the camera for it,
/// and the Mac skips frames.
pub const FPS: u32 = 5;
/// The slowest rate Windows takes (D-068). It was set when a pause waited for
/// the read to return; a pause now ends the wait at once (D-071), and the
/// floor stays.
#[cfg(any(windows, test))]
pub const MIN_FPS: f64 = 2.0;

/// A camera the system lists.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CameraInfo {
    /// The device's ID: on Windows, Media Foundation's symbolic link, and on
    /// the Mac the device's unique ID. The calibration is tied to it (M4,
    /// "Calibration").
    pub id: String,
    /// Its friendly name, such as "HD Pro Webcam C920".
    pub name: String,
}

impl CameraInfo {
    /// `why` this camera can't be read, after its name: the user may not have
    /// picked it (D-rfmhg).
    pub fn cant(&self, why: impl fmt::Display) -> String {
        match self.name.trim() {
            "" => why.to_string(),
            name => format!("{name}: {why}"),
        }
    }
}

/// `camera` in the config for a camera that Windows' Hootkey picks itself
/// (D-rfmhg), whatever its letters' case.
pub const AUTO: &str = "auto";

/// `camera` in the default config before [`AUTO`]. Configs written then have
/// it, whatever webcam their user has.
#[cfg(any(windows, test))]
const OLD_DEFAULT: &str = "C920";

/// Where a camera sits, as far as Windows says.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    /// Plugged into the computer.
    External,
    /// The computer's own, or one Windows says nothing about.
    BuiltIn,
    /// The computer's own on its back, as a tablet has.
    Rear,
    /// No camera at all, but a program that acts as one, as far as Windows
    /// says.
    Virtual,
}

#[cfg(any(windows, test))]
impl Place {
    /// From the camera's ID, whether Windows counts it as part of the
    /// computer, and its place there, ACPI's `_PLD`. None for what Windows
    /// doesn't say.
    pub fn of(id: &str, in_computer: Option<bool>, pld: Option<&[u8]>) -> Self {
        // A device's ID starts with what lists it: `usb`, `acpi`, or for one
        // that only software makes, `swd` or `root`. One with a place in the
        // computer is a real camera all the same.
        let id = id.to_lowercase();
        let lister = id.trim_start_matches(['\\', '?']).split('#').next();
        if matches!(lister, Some("swd" | "root")) && pld.is_none() {
            return Self::Virtual;
        }
        // `_PLD`'s bits 67 to 69 are the panel: 4 is the front, 5 the back.
        let back = pld.and_then(|p| p.get(8)).map(|b| (b >> 3) & 7) == Some(5);
        match in_computer {
            Some(false) => Self::External,
            _ if back => Self::Rear,
            _ => Self::BuiltIn,
        }
    }
}

/// Whether [`AUTO`] leaves a camera with this name out: an infrared one, one
/// on the back, or a program. Windows hides an infrared camera from the list
/// only if its maker says so. One that says "RGB-IR" sees colours too.
#[cfg(any(windows, test))]
fn left_out(name: &str) -> bool {
    let name = name.to_lowercase();
    let has = |word: &str| {
        name.split(|c: char| !c.is_alphanumeric())
            .any(|w| w == word)
    };
    has("rear") || has("virtual") || ((has("ir") || has("infrared")) && !has("rgb"))
}

/// The camera Windows' Hootkey reads for `choice`, the config's `camera`, of
/// those listed (D-rfmhg). `calibrated` is the ID of the camera the calibration
/// was made with; None while calibrating, or without a calibration.
///
/// - **A name or an ID:** the one whose ID is `choice`, else the first whose
///   name holds it, both ignoring case.
/// - **[`AUTO`]:** the calibration's camera and no other, so the pick doesn't
///   change until the user calibrates again. Without one, the first external
///   camera, else the first of the computer's own; never one on the back, an
///   infrared one or a virtual one.
/// - **[`OLD_DEFAULT`]:** as [`AUTO`], but for a new calibration the camera
///   it names comes first.
#[cfg(any(windows, test))]
pub fn pick_camera<'a>(
    cameras: &'a [(Place, CameraInfo)],
    choice: &str,
    calibrated: Option<&str>,
) -> Result<&'a CameraInfo, CameraError> {
    let choice = choice.trim();
    let old = choice == OLD_DEFAULT;
    if !old && !choice.eq_ignore_ascii_case(AUTO) {
        return named(cameras, choice).ok_or_else(|| CameraError::NotFound(choice.to_owned()));
    }
    if let Some(id) = calibrated {
        return cameras
            .iter()
            .map(|(_, c)| c)
            .find(|c| c.id == id)
            .ok_or(CameraError::CalibratedGone);
    }
    match named(cameras, choice).filter(|_| old) {
        Some(c) => Ok(c),
        None => by_itself(cameras),
    }
}

#[cfg(any(windows, test))]
fn named<'a>(cameras: &'a [(Place, CameraInfo)], choice: &str) -> Option<&'a CameraInfo> {
    let want = choice.to_lowercase();
    if want.is_empty() {
        return None;
    }
    let first = |f: &dyn Fn(&CameraInfo) -> bool| cameras.iter().map(|(_, c)| c).find(|c| f(c));
    first(&|c| c.id.to_lowercase() == want)
        .or_else(|| first(&|c| c.name.to_lowercase().contains(&want)))
}

/// [`AUTO`]'s pick for a new calibration.
#[cfg(any(windows, test))]
fn by_itself(cameras: &[(Place, CameraInfo)]) -> Result<&CameraInfo, CameraError> {
    let first = |place: Place| {
        cameras
            .iter()
            .find(|(p, c)| *p == place && !left_out(&c.name))
            .map(|(_, c)| c)
    };
    first(Place::External)
        .or_else(|| first(Place::BuiltIn))
        .ok_or_else(|| {
            CameraError::NoneByItself(cameras.iter().map(|(_, c)| c.name.clone()).collect())
        })
}

/// Why there is no camera to read.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum NoCamera {
    #[error("the cameras can't be listed: {0}")]
    Unlisted(CameraError),
    /// They were listed, and none of them is the one.
    #[error("{0}")]
    NotThere(CameraError),
}

/// The camera gaze would read today, for a check of the calibration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraNow {
    /// The one with this ID.
    Reads(String),
    /// None: the one it would read isn't plugged in.
    Unplugged,
    /// None, as the calibration's isn't plugged in; but a new calibration
    /// would pick another.
    #[cfg(any(windows, test))]
    OthersOnly,
}

/// What [`pick_camera`] gives for a calibration made with the camera
/// `calibrated`.
#[cfg(any(windows, test))]
pub fn camera_now(cameras: &[(Place, CameraInfo)], choice: &str, calibrated: &str) -> CameraNow {
    match pick_camera(cameras, choice, Some(calibrated)) {
        Ok(c) => CameraNow::Reads(c.id.clone()),
        Err(_) if pick_camera(cameras, choice, None).is_ok() => CameraNow::OthersOnly,
        Err(_) => CameraNow::Unplugged,
    }
}

/// One of the formats a camera offers.
#[cfg(any(windows, test))]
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
#[cfg(any(windows, test))]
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

/// What to do about [`CameraError::NoMediaFoundation`]. It follows "the
/// camera can't start: " in the tray's tooltip, which cuts what is longer.
#[cfg(any(windows, test))]
pub const NO_MEDIA_FOUNDATION: &str =
    "add the Media Feature Pack under Optional features in Settings, then restart Windows";

/// Why the camera can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraError {
    /// No camera matches the choice: unplugged, or never there.
    NotFound(String),
    /// [`AUTO`] picks none to calibrate with. The names of those listed,
    /// which it leaves out.
    #[cfg(any(windows, test))]
    NoneByItself(Vec<String>),
    /// [`AUTO`] waits for the calibration's camera, which isn't listed.
    #[cfg(any(windows, test))]
    CalibratedGone,
    /// Another app is reading it: the first read failed with
    /// `MF_E_HW_MFT_FAILED_START_STREAMING` (D-063).
    #[cfg_attr(
        target_os = "macos",
        allow(dead_code, reason = "on a Mac, apps share a camera")
    )]
    Busy,
    /// Windows has no Media Foundation, as an N edition without its Media
    /// Feature Pack hasn't (D-s5rax).
    #[cfg(any(windows, test))]
    NoMediaFoundation,
    /// It offers no format gaze reads.
    #[cfg(any(windows, test))]
    NoFormat,
    /// The Mac's user hasn't let Hootkey use the camera.
    #[cfg(any(target_os = "macos", test))]
    NotAllowed,
    /// The Mac's camera doesn't have this, which it needs to be read.
    #[cfg(any(target_os = "macos", test))]
    Missing(&'static str),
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
            #[cfg(any(windows, test))]
            Self::NoneByItself(listed) if listed.is_empty() => write!(f, "no webcam found"),
            #[cfg(any(windows, test))]
            Self::NoneByItself(listed) => write!(
                f,
                "no webcam found but {}; to use it, put its name in the config as camera",
                listed.join(", ")
            ),
            #[cfg(any(windows, test))]
            Self::CalibratedGone => {
                write!(
                    f,
                    "the camera it was calibrated with isn't plugged in where it was"
                )
            }
            Self::Busy => write!(f, "another app is using the camera"),
            #[cfg(any(windows, test))]
            Self::NoMediaFoundation => write!(f, "{NO_MEDIA_FOUNDATION}"),
            #[cfg(any(windows, test))]
            Self::NoFormat => write!(
                f,
                "the camera offers no {WIDTH}×{HEIGHT} YUY2 or NV12 format at {MIN_FPS} fps or more"
            ),
            #[cfg(any(target_os = "macos", test))]
            Self::NotAllowed => write!(f, "Hootkey isn't allowed to use the camera"),
            #[cfg(any(target_os = "macos", test))]
            Self::Missing(what) => write!(f, "the camera has no {what}"),
            Self::Failed {
                step,
                code,
                message,
            } => write!(f, "{step} failed with 0x{code:08X}: {message}"),
        }
    }
}

/// An open camera. Dropping it closes it and lets the device go.
pub trait Camera: 'static {
    /// What a read lends: on Windows the pixels, as `frame::Frame`, and on
    /// the Mac the system's own sample.
    type Frame<'a>;

    /// Waits up to `timeout` for the next frame and lends it to `f`. False
    /// if no frame came: the read gave none, the time ran out, or the
    /// camera's [`Camera::waker`] ended the wait. A frame still on its way
    /// is kept for the next call: see [`Camera::asked`]. After an error the
    /// camera is dropped, not read again.
    fn read(
        &mut self,
        timeout: Duration,
        f: &mut dyn FnMut(&Self::Frame<'_>),
    ) -> Result<bool, CameraError>;

    /// Ends a read's wait from another thread, or the next read's if none
    /// is waiting.
    fn waker(&self) -> Arc<dyn Wake>;

    /// A frame was asked for and hasn't come: the last read ended before it
    /// did, and the next gets it. False once a read has had its answer,
    /// a frame or none, and for a camera that waits for each frame in the
    /// read itself.
    fn asked(&self) -> bool {
        false
    }

    /// The rate its frames come at, frames a second, if known: on Windows
    /// the rate the camera was set to, on the Mac after Hootkey's own
    /// skipping.
    fn frame_rate(&self) -> Option<f64> {
        None
    }
}

/// Ends a wait from another thread: the gaze thread's control calls it on
/// each change the thread must see (D-071).
pub trait Wake: Send + Sync + fmt::Debug {
    fn wake(&self);
}

/// What a camera's read waits on: the next thing its system hands over
/// from another thread, such as Media Foundation's sample, or a [`Wake`].
#[derive(Debug)]
pub struct Mailbox<T> {
    inbox: Mutex<Inbox<T>>,
    changed: Condvar,
}

#[derive(Debug)]
struct Inbox<T> {
    item: Option<T>,
    woken: bool,
    closed: bool,
}

/// How a wait on a [`Mailbox`] ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited<T> {
    Got(T),
    /// A wake. Anything in the box stays for the next wait.
    Woken,
    TimedOut,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self {
            inbox: Mutex::new(Inbox {
                item: None,
                woken: false,
                closed: false,
            }),
            changed: Condvar::new(),
        }
    }
}

impl<T> Mailbox<T> {
    fn inbox(&self) -> MutexGuard<'_, Inbox<T>> {
        self.inbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Leaves `item` for the read, in place of one not taken yet. Once
    /// the box is closed, `item` is dropped at once.
    pub fn put(&self, item: T) {
        let mut inbox = self.inbox();
        if inbox.closed {
            return;
        }
        inbox.item = Some(item);
        self.changed.notify_all();
    }

    /// Waits up to `timeout` for an item or a wake, the wake first. A wake
    /// that came while no one waited ends the next wait at once, so a
    /// change just before a read isn't missed.
    pub fn wait(&self, timeout: Duration) -> Waited<T> {
        let inbox = self.inbox();
        let (mut inbox, _) = self
            .changed
            .wait_timeout_while(inbox, timeout, |i| i.item.is_none() && !i.woken)
            .unwrap_or_else(PoisonError::into_inner);
        if std::mem::take(&mut inbox.woken) {
            return Waited::Woken;
        }
        inbox.item.take().map_or(Waited::TimedOut, Waited::Got)
    }

    /// Drops what is there: the camera stopped for a moment, and the next
    /// read gets what comes after that.
    #[cfg(any(target_os = "macos", test))]
    pub fn clear(&self) {
        let item = self.inbox().item.take();
        drop(item);
    }

    /// Waits up to `timeout` for a wake, and leaves it for the next wait.
    /// True if there is one.
    #[cfg(any(target_os = "macos", test))]
    pub fn woken_within(&self, timeout: Duration) -> bool {
        let inbox = self.inbox();
        let (inbox, _) = self
            .changed
            .wait_timeout_while(inbox, timeout, |i| !i.woken)
            .unwrap_or_else(PoisonError::into_inner);
        inbox.woken
    }

    /// The camera is closing: drops what is there, and anything put later,
    /// so nothing of a closed camera is kept.
    pub fn close(&self) {
        let mut inbox = self.inbox();
        inbox.closed = true;
        let item = inbox.item.take();
        drop(inbox);
        drop(item);
    }
}

impl<T: Send + fmt::Debug> Wake for Mailbox<T> {
    fn wake(&self) {
        self.inbox().woken = true;
        self.changed.notify_all();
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

    const OWN: &str = r"\\?\usb#vid_04f2&pid_b7b4";
    const C920: &str = r"\\?\usb#vid_046d&pid_082d";
    const IR: &str = r"\\?\usb#vid_04f2&pid_b7b5";
    const STREAMCAM: &str = r"\\?\usb#vid_046d&pid_0893";

    /// The maintainer's laptop, with a webcam on a monitor.
    fn laptop_and_c920() -> Vec<(Place, CameraInfo)> {
        vec![
            (Place::BuiltIn, cam(OWN, "Integrated Camera")),
            (Place::External, cam(C920, "HD Pro Webcam C920")),
            (Place::BuiltIn, cam(IR, "Integrated IR Camera")),
        ]
    }

    /// The ID [`pick_camera`] gives.
    fn pick<'a>(
        cams: &'a [(Place, CameraInfo)],
        choice: &str,
        calibrated: Option<&str>,
    ) -> Result<&'a str, CameraError> {
        pick_camera(cams, choice, calibrated).map(|c| c.id.as_str())
    }

    #[test]
    fn a_camera_is_picked_by_its_id_then_its_name() {
        let cams = laptop_and_c920();
        let not_found = |choice: &str| Err(CameraError::NotFound(choice.into()));
        // Whatever the calibration was made with.
        for calibrated in [None, Some(OWN), Some("gone")] {
            let pick = |choice| pick(&cams, choice, calibrated);
            assert_eq!(pick("c920"), Ok(C920));
            assert_eq!(pick(r"\\?\USB#VID_04F2&PID_B7B5"), Ok(IR));
            assert_eq!(pick("camera"), Ok(OWN));
            assert_eq!(pick("brio"), not_found("brio"));
            assert_eq!(pick("  "), not_found(""));
        }
    }

    #[test]
    fn auto_calibrates_an_external_webcam_then_the_computers_own() {
        let cams = laptop_and_c920();
        assert_eq!(pick(&cams, "auto", None), Ok(C920));
        assert_eq!(pick(&cams, " Auto ", None), Ok(C920));
        // One webcam, whichever it is.
        assert_eq!(pick(&cams[..1], "auto", None), Ok(OWN));
        assert_eq!(pick(&cams[1..2], "auto", None), Ok(C920));
        // Two external ones: the first listed.
        let two = [
            (Place::BuiltIn, cam(OWN, "Integrated Camera")),
            (Place::External, cam(STREAMCAM, "Logitech StreamCam")),
            (Place::External, cam(C920, "HD Pro Webcam C920")),
        ];
        assert_eq!(pick(&two, "auto", None), Ok(STREAMCAM));
    }

    #[test]
    fn auto_never_calibrates_an_infrared_a_rear_or_a_virtual_camera() {
        let left_out = [
            (Place::BuiltIn, cam(IR, "Integrated IR Camera")),
            (Place::External, cam("a", "Infrared webcam")),
            (Place::Rear, cam("b", "Camera")),
            (Place::BuiltIn, cam("c", "Microsoft Camera Rear")),
            (Place::Virtual, cam("d", "Phone")),
            (Place::External, cam("e", "OBS Virtual Camera")),
        ];
        for one in &left_out {
            assert_eq!(
                pick(std::slice::from_ref(one), "auto", None),
                Err(CameraError::NoneByItself(vec![one.1.name.clone()]))
            );
            // Named, it is read.
            let id = one.1.id.as_str();
            assert_eq!(pick(&left_out, id, None), Ok(id));
        }
        // They don't hide one that is fine, and part of a word isn't one:
        // "Mirror" and "AIR". One that says it sees colours too is fine.
        for name in ["Mirror AIR Camera", "HP TrueVision FHD RGB-IR"] {
            let mut cams = left_out.to_vec();
            cams.push((Place::BuiltIn, cam(OWN, name)));
            assert_eq!(pick(&cams, "auto", None), Ok(OWN), "{name}");
        }
        assert_eq!(
            pick(&[], "auto", None),
            Err(CameraError::NoneByItself(Vec::new()))
        );
    }

    #[test]
    fn auto_keeps_to_the_calibrations_camera() {
        let cams = laptop_and_c920();
        // One it wouldn't have picked today, listed in any order.
        assert_eq!(pick(&cams, "auto", Some(OWN)), Ok(OWN));
        assert_eq!(pick(&cams, "auto", Some(IR)), Ok(IR));
        let mut other_way: Vec<_> = cams.clone();
        other_way.reverse();
        assert_eq!(pick(&other_way, "auto", Some(OWN)), Ok(OWN));
        // Unplugged: it waits, and takes no other.
        assert_eq!(
            pick(&cams, "auto", Some(STREAMCAM)),
            Err(CameraError::CalibratedGone)
        );
    }

    #[test]
    fn the_old_default_is_auto_with_a_c920_first() {
        // Before another external webcam, listed first.
        let mut cams = laptop_and_c920();
        cams.insert(0, (Place::External, cam(STREAMCAM, "Logitech StreamCam")));
        assert_eq!(pick(&cams, "auto", None), Ok(STREAMCAM));
        assert_eq!(pick(&cams, "C920", None), Ok(C920));
        // A calibration's camera stays, though a C920 came since.
        assert_eq!(pick(&cams, "C920", Some(OWN)), Ok(OWN));
        // Without one, as "auto".
        let cams = laptop_and_c920();
        let without = [cams[0].clone(), cams[2].clone()];
        assert_eq!(pick(&without, "C920", None), Ok(OWN));
        assert_eq!(pick(&without, "C920", Some(IR)), Ok(IR));
        assert_eq!(
            pick(&without, "C920", Some(C920)),
            Err(CameraError::CalibratedGone)
        );
        // Only the default's own text.
        assert_eq!(
            pick(&without, "c920", None),
            Err(CameraError::NotFound("c920".into()))
        );
    }

    #[test]
    fn a_check_knows_an_unplugged_camera_from_another_one() {
        let cams = laptop_and_c920();
        let now = |cams: &[_], choice, calibrated| camera_now(cams, choice, calibrated);
        assert_eq!(now(&cams, "auto", OWN), CameraNow::Reads(OWN.into()));
        assert_eq!(now(&cams, "auto", STREAMCAM), CameraNow::OthersOnly);
        assert_eq!(now(&cams[2..], "auto", STREAMCAM), CameraNow::Unplugged);
        assert_eq!(now(&[], "auto", STREAMCAM), CameraNow::Unplugged);
        assert_eq!(now(&cams, "C920", OWN), CameraNow::Reads(OWN.into()));
        // Named: the one it names, or none.
        assert_eq!(now(&cams, "Webcam", OWN), CameraNow::Reads(C920.into()));
        assert_eq!(now(&cams, "StreamCam", OWN), CameraNow::Unplugged);
    }

    #[test]
    fn where_a_camera_sits_comes_from_its_id_and_what_windows_says() {
        // The Integrated Camera's `_PLD` on the maintainer's laptop, which
        // Windows calls the front panel; and the same on the back.
        let front = [
            130, 0, 0, 0, 0, 0, 0, 0, 36, 1, 0, 0, 0, 0, 0, 0, 221, 0, 149, 0,
        ];
        let mut back = front;
        back[8] = 0b10_1100;
        assert_eq!(Place::of(OWN, Some(true), Some(&front)), Place::BuiltIn);
        assert_eq!(Place::of(OWN, Some(true), Some(&back)), Place::Rear);
        assert_eq!(Place::of(OWN, Some(true), None), Place::BuiltIn);
        assert_eq!(Place::of(OWN, None, None), Place::BuiltIn);
        assert_eq!(Place::of(OWN, None, Some(&[130, 0])), Place::BuiltIn);
        assert_eq!(Place::of(C920, Some(false), None), Place::External);
        assert_eq!(Place::of(C920, Some(false), Some(&back)), Place::External);
        for id in [r"\\?\SWD#VCAMDEVAPI#b1", r"\\?\root#camera#0000"] {
            assert_eq!(Place::of(id, Some(true), None), Place::Virtual, "{id}");
            assert_eq!(Place::of(id, Some(false), None), Place::Virtual, "{id}");
            // One the computer's maker gave a place.
            assert_eq!(Place::of(id, Some(true), Some(&front)), Place::BuiltIn);
            assert_eq!(Place::of(id, Some(true), Some(&back)), Place::Rear);
        }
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
    fn a_mailbox_gives_its_item_a_wake_or_nothing() {
        let m = Mailbox::default();
        let ms = Duration::from_millis;
        assert_eq!(m.wait(ms(1)), Waited::TimedOut);
        m.put(1);
        m.put(2);
        assert_eq!(m.wait(ms(1)), Waited::Got(2), "the newest");
        // A wake before the wait ends it at once, and is taken once; the
        // item stays for the next wait.
        m.put(3);
        m.wake();
        assert_eq!(m.wait(Duration::from_secs(60)), Waited::Woken);
        assert_eq!(m.wait(ms(1)), Waited::Got(3));
        assert_eq!(m.wait(ms(1)), Waited::TimedOut);
        // Closed: nothing is kept, now or later.
        m.put(4);
        m.close();
        m.put(5);
        assert_eq!(m.wait(ms(1)), Waited::TimedOut);
    }

    #[test]
    fn a_wake_or_an_item_from_another_thread_ends_a_wait() {
        let m = Arc::new(Mailbox::<u32>::default());
        let minute = Duration::from_secs(60);
        for wake in [true, false] {
            let other = Arc::clone(&m);
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                if wake {
                    let w: Arc<dyn Wake> = other;
                    w.wake();
                } else {
                    other.put(7);
                }
            });
            let want = if wake { Waited::Woken } else { Waited::Got(7) };
            assert_eq!(m.wait(minute), want);
            t.join().unwrap();
        }
    }

    #[test]
    fn a_reason_comes_after_the_cameras_name() {
        let busy = CameraError::Busy;
        assert_eq!(
            cam(C920, "HD Pro Webcam C920").cant(&busy),
            "HD Pro Webcam C920: another app is using the camera"
        );
        assert_eq!(cam(C920, " ").cant(&busy), busy.to_string());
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
            CameraError::NoMediaFoundation.to_string(),
            NO_MEDIA_FOUNDATION
        );
        assert_eq!(
            CameraError::NoneByItself(Vec::new()).to_string(),
            "no webcam found"
        );
        assert_eq!(
            CameraError::NoneByItself(vec!["HP IR Camera".into()]).to_string(),
            "no webcam found but HP IR Camera; to use it, put its name in the config as camera"
        );
        assert_eq!(
            CameraError::CalibratedGone.to_string(),
            "the camera it was calibrated with isn't plugged in where it was"
        );
        assert_eq!(
            CameraError::NoFormat.to_string(),
            "the camera offers no 640×480 YUY2 or NV12 format at 2 fps or more"
        );
    }

    #[test]
    fn the_macs_errors_say_what_is_missing() {
        assert_eq!(
            CameraError::Missing("stream").to_string(),
            "the camera has no stream"
        );
        assert_eq!(
            CameraError::NotAllowed.to_string(),
            "Hootkey isn't allowed to use the camera"
        );
    }

    #[test]
    fn a_wake_waited_for_is_left_for_the_read() {
        let m = Mailbox::<u32>::default();
        assert!(!m.woken_within(Duration::from_millis(1)));
        m.wake();
        assert!(m.woken_within(Duration::from_secs(5)));
        assert_eq!(m.wait(Duration::from_secs(5)), Waited::Woken);
        assert!(!m.woken_within(Duration::from_millis(1)));
    }

    #[test]
    fn a_cleared_mailbox_gives_only_what_comes_after() {
        let m = Mailbox::default();
        m.put(1);
        m.clear();
        assert_eq!(m.wait(Duration::from_millis(1)), Waited::TimedOut);
        m.put(2);
        assert_eq!(m.wait(Duration::from_millis(1)), Waited::Got(2));
    }
}
