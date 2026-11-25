// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen capture with dirty and move rects.
//!
//! Backends: DXGI Desktop Duplication (Windows), ScreenCaptureKit (macOS),
//! XShm + XDamage (X11). M0 ships the traits and a mock; Spike B decides the
//! Windows backend.

#![forbid(unsafe_code)]

use std::time::Duration;

use hootkey_core::{Monitor, MonitorId, Point, Rect, Timestamp};

#[cfg(any(test, feature = "mock"))]
pub mod mock;

pub trait ScreenCapture: Send {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError>;
    /// One stream per monitor, each driven from its own thread.
    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError>;
}

pub trait MonitorStream: Send {
    /// Waits up to `timeout`. `Ok(None)` means nothing changed. The frame
    /// borrows the stream, so it must be dropped (releasing the OS frame)
    /// before the next call.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError>;
}

#[derive(Debug)]
pub struct Frame<'a> {
    pub monitor: MonitorId,
    pub presented_at: Timestamp,
    pub size_px: (u32, u32),
    /// Apply before `dirty`, in order (the DXGI rule).
    pub moves: &'a [MoveRect],
    pub dirty: &'a [Rect],
    pub pixels: Pixels<'a>,
}

/// Pixels that moved from `from` to `to` (for example a dragged window).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveRect {
    pub from: Point,
    pub to: Rect,
}

#[derive(Debug)]
pub enum Pixels<'a> {
    Cpu {
        bgra: &'a [u8],
        stride: usize,
    },
    #[cfg(windows)]
    D3D11(&'a windows::Win32::Graphics::Direct3D11::ID3D11Texture2D),
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// Mode change, desktop switch or UAC prompt: reopen the stream.
    #[error("capture access lost; reopen the stream")]
    AccessLost,
    #[error("no monitor {0:?}")]
    UnknownMonitor(MonitorId),
    #[error("capture unsupported: {0}")]
    Unsupported(String),
    #[error("capture failed: {0}")]
    Os(String),
}
