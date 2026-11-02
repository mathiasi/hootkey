// SPDX-License-Identifier: GPL-3.0-or-later
//! Hint overlays: one pre-created, click-through, never-focused window per
//! monitor. Spike A decides between a native DirectComposition renderer and a
//! Tauri webview on Windows.

use hootkey_core::{Label, Monitor, MonitorId, PhysicalKey, Point, Rect, Timestamp};

#[cfg(any(test, feature = "mock"))]
pub mod mock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint {
    pub label: Label,
    /// Where the label is drawn, in monitor-local pixels.
    pub anchor: Point,
    pub target: Rect,
}

/// When a show actually reached the screen. Backends send these on a channel
/// given to their constructor, for the latency logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presented {
    pub monitor: MonitorId,
    pub at: Timestamp,
}

/// Lives on the UI thread that owns the windows, so it is not `Send`; other
/// threads drive it through a command channel.
pub trait OverlayRenderer {
    /// At startup and on display changes. Never called on the hotkey path.
    fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), OverlayError>;
    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError>;
    /// Dims the hints that no longer match what has been typed.
    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError>;
    fn hide_all(&mut self);
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OverlayError {
    #[error("no overlay prepared for monitor {0:?}")]
    UnknownMonitor(MonitorId),
    #[error("overlay failed: {0}")]
    Os(String),
}
