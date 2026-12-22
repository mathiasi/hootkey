// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera as the gaze thread sees it, and the choices Windows makes
//! about it that need no camera to test: which device, and which of its
//! formats (D-063, D-066). The readers are in `win/camera.rs` and
//! `mac/camera.rs`, and the Mac's choices in `mac_camera.rs`.

#![forbid(unsafe_code)]

use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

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

/// The camera `choice` names: the one whose ID is `choice`, ignoring case,
/// else the first whose name holds it, ignoring case.
#[cfg(any(windows, test))]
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
    "add Windows' Media Feature Pack under Optional features in Settings, then restart Windows";

/// Why the camera can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CameraError {
    /// No camera matches the choice: unplugged, or never there.
    NotFound(String),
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
