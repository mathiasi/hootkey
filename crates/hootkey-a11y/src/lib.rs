// SPDX-License-Identifier: GPL-3.0-or-later
//! Clickable elements from the OS accessibility tree (UI Automation, macOS AX,
//! AT-SPI), kept warm in the background so the hotkey path only reads a cache.

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use hootkey_core::{Element, MonitorId, Timestamp};

#[cfg(any(test, feature = "mock"))]
pub mod mock;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct A11ySnapshot {
    pub taken_at: Timestamp,
    pub generation: u64,
    pub elements: Vec<Element>,
    /// False when the refresh hit its time limit and some windows are missing.
    pub complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yEvent {
    ForegroundChanged,
    FocusChanged,
    StructureChanged { monitor: Option<MonitorId> },
}

/// Implementations own a worker thread (an MTA thread for UIA). Every method
/// here is a cheap read or a message to that worker.
pub trait AccessibilityProvider: Send + Sync {
    /// The newest snapshot for `monitor`. Waits for an in-flight refresh only
    /// until `deadline` and never walks the tree on the calling thread.
    fn snapshot(&self, monitor: MonitorId, deadline: Timestamp) -> Arc<A11ySnapshot>;
    /// Ask the worker to refresh soon; `None` means every monitor.
    fn invalidate(&self, monitor: Option<MonitorId>);
    fn subscribe(&self) -> Receiver<A11yEvent>;
}
