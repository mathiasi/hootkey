// SPDX-License-Identifier: GPL-3.0-or-later
//! Clickable elements from the OS accessibility tree (UI Automation, macOS AX,
//! AT-SPI), kept warm in the background so the hotkey path only reads a cache.
//!
//! The platform-free parts of a backend are here, so they are tested on
//! every OS: which elements are [`clickable`], which windows are
//! [`visibility`] candidates, when to walk a window ([`schedule`]), and
//! composing per-window snapshots into per-monitor ones ([`compose`]).

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use hootkey_core::{Element, MonitorId, Rect, Timestamp};

pub mod clickable;
pub mod compose;
pub mod geom;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod schedule;
pub mod visibility;
#[cfg(windows)]
pub mod win;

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
    /// Where accessibility is blind on `monitor`, in its physical pixels,
    /// for vision's background loop (PLAN.md, "Gaps"). The loop asks at
    /// most once a second, and a provider composes them again only after it
    /// saw a change, without checking each element's window. `None` until a
    /// provider has them (M2 step 8): then all of the monitor is a gap.
    fn gaps(&self, monitor: MonitorId) -> Option<Arc<[Rect]>> {
        let _ = monitor;
        None
    }
}

/// So the engine can own a provider that the app also keeps a handle to,
/// for display changes and stats.
impl<T: AccessibilityProvider + ?Sized> AccessibilityProvider for Arc<T> {
    fn snapshot(&self, monitor: MonitorId, deadline: Timestamp) -> Arc<A11ySnapshot> {
        (**self).snapshot(monitor, deadline)
    }

    fn invalidate(&self, monitor: Option<MonitorId>) {
        (**self).invalidate(monitor);
    }

    fn subscribe(&self) -> Receiver<A11yEvent> {
        (**self).subscribe()
    }

    fn gaps(&self, monitor: MonitorId) -> Option<Arc<[Rect]>> {
        (**self).gaps(monitor)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum A11yError {
    #[error("accessibility provider failed: {0}")]
    Os(String),
}
