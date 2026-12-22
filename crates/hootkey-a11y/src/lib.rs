// SPDX-License-Identifier: GPL-3.0-or-later
//! Clickable elements from the OS accessibility tree (UI Automation, macOS AX,
//! AT-SPI), kept warm in the background so the hotkey path only reads a cache.
//!
//! The platform-free parts of a backend are here, so they are tested on
//! every OS: which elements are [`clickable`], which windows are
//! [`visibility`] candidates, when to walk a window ([`schedule`]), when to
//! ask an app for its notifications again ([`watch`]), what the Mac's menu
//! bar is made of ([`bars`]), and composing per-window snapshots into
//! per-monitor ones ([`compose`]).

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use hootkey_core::{Element, GlobalPoint, MonitorId, Rect, Timestamp, WindowStack};

use crate::geom::ScreenRect;

pub mod bars;
pub mod clickable;
pub mod compose;
pub mod gaps;
pub mod geom;
pub mod known;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod schedule;
pub mod visibility;
pub mod watch;
#[cfg(windows)]
pub mod win;

/// One monitor, as accessibility sees it, in its physical pixels. No
/// `Default`: an empty snapshot says there is nothing on the monitor, which
/// a provider that failed must not say ([`Unavailable`], D-077).
#[derive(Clone, Debug, PartialEq)]
pub struct A11ySnapshot {
    pub taken_at: Timestamp,
    pub generation: u64,
    pub elements: Vec<Element>,
    /// False when the refresh hit its time limit and some windows are missing.
    pub complete: bool,
    /// What accessibility accounts for, clickable or not ([`known`], rule D
    /// of D-047), in z-order with what other windows cover cut away. A
    /// window whose newest walk failed keeps its older ones.
    pub known: Vec<Rect>,
    /// Where it is blind: the visible area of each window, less `known`, in
    /// whole cells ([`gaps`]). A window never walked is all gap.
    pub gaps: Vec<Rect>,
    /// The windows it was composed of, for vision to tell what it found in
    /// a window that is no longer there (D-079). `None` if the provider
    /// can't tell.
    pub windows: Option<Arc<WindowStack>>,
}

impl A11ySnapshot {
    /// Composed, with nothing on the monitor: no window, so no gaps either.
    pub fn empty(taken_at: Timestamp, generation: u64) -> Self {
        Self {
            taken_at,
            generation,
            elements: Vec::new(),
            complete: true,
            known: Vec::new(),
            gaps: Vec::new(),
            windows: None,
        }
    }
}

/// Why a provider has no snapshot for a monitor (D-077). Then all of the
/// monitor is a gap, as a window never walked is. A closed set, since the
/// invoke log names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unavailable {
    /// The system gave no window list, so nothing was composed.
    NoWindowList,
    /// The composition has no such monitor: the provider wasn't given it.
    UnknownMonitor,
}

impl Unavailable {
    /// Its name in the invoke log.
    pub fn name(self) -> &'static str {
        match self {
            Self::NoWindowList => "no_window_list",
            Self::UnknownMonitor => "unknown_monitor",
        }
    }
}

/// What is on top at a point on screen, so the engine can tell before a
/// click whether it changed since the hints showed (D-064).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Under {
    /// No window that the provider lists: the desktop, say.
    Nothing,
    /// A window, by the system's number for it, and its frame in the global
    /// desktop space.
    Window { id: i64, frame: ScreenRect },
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
    /// `Err` when the provider has nothing for `monitor`: then all of it is
    /// a gap (D-077).
    fn snapshot(
        &self,
        monitor: MonitorId,
        deadline: Timestamp,
    ) -> Result<Arc<A11ySnapshot>, Unavailable>;
    /// Ask the worker to refresh soon; `None` means every monitor.
    fn invalidate(&self, monitor: Option<MonitorId>);
    fn subscribe(&self) -> Receiver<A11yEvent>;
    /// Where accessibility is blind on `monitor`, in its physical pixels,
    /// for vision's background loop (PLAN.md, "Gaps"): what the loop reads,
    /// and what it reads at the hotkey. The loop asks at most once a second,
    /// and a provider composes them again only after it saw a change,
    /// without checking each element's window. `None` while a provider has
    /// none: then all of the monitor is a gap.
    fn gaps(&self, monitor: MonitorId) -> Option<Arc<[Rect]>> {
        let _ = monitor;
        None
    }

    /// What is on top at each point, in global coordinates, now. Each point
    /// is rounded as a click to it is. `None` if the provider can't tell, as
    /// by default.
    fn under(&self, points: &[GlobalPoint]) -> Option<Vec<Under>> {
        let _ = points;
        None
    }

    /// The windows on each monitor now, listed afresh, for vision's
    /// background loop to note what it reads its tiles from (D-079): as
    /// [`A11ySnapshot::windows`] has them at the hotkey. The loop asks once
    /// for each monitor that a pass reads, just before. Empty if the
    /// provider can't tell, as by default.
    fn windows(&self) -> Vec<(MonitorId, Arc<WindowStack>)> {
        Vec::new()
    }
}

/// So the engine can own a provider that the app also keeps a handle to,
/// for display changes and stats.
impl<T: AccessibilityProvider + ?Sized> AccessibilityProvider for Arc<T> {
    fn snapshot(
        &self,
        monitor: MonitorId,
        deadline: Timestamp,
    ) -> Result<Arc<A11ySnapshot>, Unavailable> {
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

    fn under(&self, points: &[GlobalPoint]) -> Option<Vec<Under>> {
        (**self).under(points)
    }

    fn windows(&self) -> Vec<(MonitorId, Arc<WindowStack>)> {
        (**self).windows()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum A11yError {
    #[error("accessibility provider failed: {0}")]
    Os(String),
}
