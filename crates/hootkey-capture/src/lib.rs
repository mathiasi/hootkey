// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen capture: what changed on each monitor, and its pixels on demand.
//!
//! Each monitor has a [`MonitorStream`], driven by a capture thread of its
//! own ([`CaptureThread`]). A frame says only what changed. Pixels are read
//! apart from it, on another thread, through a [`PixelReader`]: the stream
//! keeps a copy of the screen that a reader can read while the capture
//! thread waits for the next frame (D-034), or holds the system's newest
//! image (D-050).
//!
//! Backends: DXGI Desktop Duplication on Windows (`win`, D-010, D-034), and
//! ScreenCaptureKit on the Mac (`mac`, D-050). Linux's comes in M6; until
//! then it has the mock.

use std::time::Duration;

use hootkey_core::space::Image;
use hootkey_core::{Monitor, MonitorId, Rect, Timestamp};

#[cfg(any(test, target_os = "macos"))]
mod held;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
mod pixels;
pub mod rects;
#[cfg(any(test, windows))]
mod reopen;
mod retry;
mod switch;
mod thread;
#[cfg(any(test, windows))]
mod turn;
#[cfg(windows)]
pub mod win;

pub use pixels::{AreaPixels, PixelBuffer};
pub use retry::Retry;
pub use switch::{Capture, Openings, Refusal, Switch};
pub use thread::CaptureThread;

/// How long a capture thread waits for a frame at a time (PLAN.md, Capture):
/// three monitors wake 3 times a second when nothing changes.
pub const WAIT: Duration = Duration::from_secs(1);

pub trait ScreenCapture: Send {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError>;
    /// One stream per monitor, each driven from its own thread.
    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError>;
}

pub trait MonitorStream: Send {
    fn monitor(&self) -> MonitorId;
    /// Waits up to `timeout` for a frame that changed the screen. `Ok(None)`
    /// means none came: nothing changed, only the pointer moved, capture is
    /// closed (see [`MonitorStream::switch`]), or access was lost and is
    /// being won back. The frame borrows the stream, so it must be dropped
    /// before the next call.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError>;
    /// Reads this monitor's pixels. Usable on another thread while
    /// `next_frame` waits.
    fn reader(&self) -> Result<Box<dyn PixelReader>, CaptureError>;
    /// Opens, closes and parks capture from another thread.
    fn switch(&self) -> Switch;
}

pub trait PixelReader: Send {
    /// Copies `areas` of the newest image into `out`, all from that image,
    /// and returns when it was put on screen. Areas are clipped to the
    /// image, and those outside it are left out of `out`.
    fn read(
        &mut self,
        areas: &[Rect<Image>],
        out: &mut PixelBuffer,
    ) -> Result<Timestamp, CaptureError>;
}

/// A change on one monitor.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    pub monitor: MonitorId,
    /// When this image was put on screen.
    pub presented_at: Timestamp,
    /// The image's size, in its own pixels ([`Image`]), as dirty rects and
    /// reads are. The right way up, however the monitor is turned.
    pub size_px: (u32, u32),
    /// What changed since the last frame, move rects at both ends included.
    /// The whole screen for the first image after capture opens.
    pub dirty: &'a [Rect<Image>],
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("no monitor {0:?}")]
    UnknownMonitor(MonitorId),
    /// Nothing to read yet: no image has come since capture opened, or since
    /// the monitor was turned, on Windows.
    #[error("no image yet")]
    NoImage,
    /// The copy of the screen stayed locked by the capture thread.
    #[error("the screen copy stayed busy")]
    Busy,
    #[error("capture unsupported: {0}")]
    Unsupported(String),
    #[error("capture failed: {0}")]
    Os(String),
}
