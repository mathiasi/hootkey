// SPDX-License-Identifier: GPL-3.0-or-later
//! The UI Automation provider (D-013).
//!
//! - A worker thread (MTA, owns no windows) keeps one snapshot per
//!   top-level window. It lists the windows in z-order and walks only those
//!   that can be seen at least in part. A window is walked when it is first
//!   seen, until two walks agree (D-080), then again after its WinEvents,
//!   debounced and rate-capped per window ([`Policy`]).
//! - A listener thread hooks WinEvents out of context and tells the worker
//!   which window each came from.
//! - [`AccessibilityProvider::snapshot`] never walks: it composes the newest
//!   per-window snapshots into per-monitor ones, in z-order, and drops each
//!   element whose click point is on another window (`WindowFromPoint`).
//!
//! The process must be per-monitor DPI aware (v2), so every rectangle is in
//! physical pixels. Logs and [`WalkReport`]s carry executable names, window
//! classes, counts and times: never window titles, element names or text.

mod desk;
mod events;
pub mod inspect;
mod uia;
mod worker;

use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hootkey_core::{GlobalPoint, Monitor, MonitorId, Rect, Timestamp, WindowStack};

use crate::compose::{Composition, MonitorArea, WindowNow, WindowSnapshot, compose};
use crate::schedule::{Policy, Reason};
use crate::{A11yError, A11yEvent, A11ySnapshot, AccessibilityProvider, Unavailable, Under};
use desk::Key;
use events::{Filter, Listener, RawEvent};

/// The executable name of the foreground window's app, such as
/// `chrome.exe`, for logs. Never the window title.
pub fn foreground_exe() -> Option<String> {
    desk::foreground().map(desk::exe_of)
}

/// The top-level window in front, as a number to tell it from another, if
/// there is one.
pub fn foreground_window() -> Option<i64> {
    desk::foreground().map(|k| k as i64)
}

/// The executable name and window class of the top-level window at a
/// point, for logs. Never its title.
pub fn window_at(x: i32, y: i32) -> Option<(String, String)> {
    let k = desk::root_at(x, y);
    (k != 0).then(|| (desk::exe_of(k), desk::class_of(k)))
}

#[derive(Clone, Debug)]
pub struct Config {
    pub policy: Policy,
    /// UIA's connection timeout (`IUIAutomation2`).
    pub connection_timeout: Duration,
    /// UIA's transaction timeout: the longest one call into an app may take.
    pub transaction_timeout: Duration,
    /// The window list is re-read at least this often, in case an event was
    /// missed.
    pub relist_every: Duration,
    /// The gaps for vision's background loop are composed again at most
    /// this often, and only after something changed.
    pub gaps_every: Duration,
    /// Gets one report per walk, for logs.
    pub walks: Option<Sender<WalkReport>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            policy: Policy::default(),
            connection_timeout: Duration::from_millis(500),
            transaction_timeout: Duration::from_secs(2),
            relist_every: Duration::from_secs(2),
            gaps_every: Duration::from_secs(1),
            walks: None,
        }
    }
}

/// The background compositions for the gaps, since the last ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GapStats {
    pub composed: u32,
    pub time: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkOutcome {
    Ok,
    /// UIA's timeout ran out; the window keeps its older snapshot.
    Timeout,
    /// The app's thread isn't taking messages, so it wasn't walked.
    Hung,
    /// The window closed.
    Gone,
    /// The window moved while it was walked; it keeps its older snapshot,
    /// and is walked again once it stands still.
    Moved,
    Failed,
}

/// What one walk did. No titles, names or text.
#[derive(Clone, Debug)]
pub struct WalkReport {
    pub exe: Arc<str>,
    pub class: Arc<str>,
    pub reason: Reason,
    /// WinEvents from the window since its previous walk started.
    pub events: u32,
    pub started: Timestamp,
    pub duration: Duration,
    pub outcome: WalkOutcome,
    /// Control elements the query returned.
    pub elements: usize,
    pub clickable: usize,
    /// Clickable elements that appeared, moved or went since the last walk.
    pub changed: usize,
}

/// What [`WinA11y::compose_now`] found, with its cost.
#[derive(Clone, Debug)]
pub struct Composed {
    pub monitors: Vec<(MonitorId, Arc<A11ySnapshot>)>,
    pub windows: usize,
    pub unwalked: usize,
    pub occluded: usize,
    /// Listing the windows, then composing (with the `WindowFromPoint` checks).
    pub list_time: Duration,
    pub compose_time: Duration,
}

impl Composed {
    fn get(&self, monitor: MonitorId) -> Option<Arc<A11ySnapshot>> {
        self.monitors
            .iter()
            .find(|(id, _)| *id == monitor)
            .map(|(_, s)| s.clone())
    }
}

enum Msg {
    Event(RawEvent),
    Invalidate(Option<MonitorId>),
    /// The monitors changed: list the windows again.
    Relist,
    Stop,
    /// Panic, in a walk of the window in front or between walks.
    #[cfg(test)]
    Panic {
        walking: bool,
    },
}

#[derive(Default)]
struct State {
    snapshots: std::collections::HashMap<Key, Arc<WindowSnapshot>>,
    /// The window being walked right now.
    walking: Option<Key>,
    monitors: Vec<MonitorArea>,
    generation: u64,
    /// Raised when a window's elements or known areas changed, or it went.
    changes: u64,
    /// The worker's newest listing of the windows, topmost first, and a
    /// count raised each time it differed from the one before.
    listing: Arc<Vec<WindowNow<Key>>>,
    layout: u64,
}

impl State {
    /// What the gaps depend on: the background composition is made again
    /// only after it changed.
    fn gaps_key(&self) -> (u64, u64) {
        (self.changes, self.layout)
    }
}

/// Those of `windows`, as [`desk::list`] gave them, on `m`. `None` without
/// any: the desktop is always listed, so there was no list.
fn stack(windows: &[WindowNow<Key>], m: &MonitorArea) -> Option<Arc<WindowStack>> {
    (!windows.is_empty()).then(|| Arc::new(m.stack(windows.iter().map(|w| (w.key as i64, w.rect)))))
}

/// The newest background composition, for [`AccessibilityProvider::gaps`].
struct Background {
    key: (u64, u64),
    at: Timestamp,
    gaps: Vec<(MonitorId, Arc<[Rect]>)>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Signalled whenever a walk ends.
    walked: Condvar,
    subscribers: Mutex<Vec<SyncSender<A11yEvent>>>,
    /// Shared with this provider's listener.
    filter: Arc<Filter>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn emit(&self, event: A11yEvent) {
        lock(&self.subscribers).retain(|tx| match tx.try_send(event) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        });
    }
}

/// One invoke's composition, or why it had none.
type InvokeComposition = Result<Arc<Composed>, Unavailable>;

pub struct WinA11y {
    shared: Arc<Shared>,
    tx: Sender<Msg>,
    worker: Option<JoinHandle<()>>,
    listener: Listener,
    /// The engine asks once per monitor with the same deadline, so one
    /// composition, or one failed listing, serves the whole invoke.
    last: Mutex<Option<(Timestamp, InvokeComposition)>>,
    gaps_every: Duration,
    background: Mutex<Option<Background>>,
    gap_stats: Mutex<GapStats>,
}

impl std::fmt::Debug for WinA11y {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = lock(&self.shared.state);
        f.debug_struct("WinA11y")
            .field("windows", &state.snapshots.len())
            .field("generation", &state.generation)
            .finish_non_exhaustive()
    }
}

impl WinA11y {
    /// Starts the worker and the WinEvent listener. Each provider has its
    /// own, so one can start while the one before is still ending (D-059).
    pub fn start(monitors: &[Monitor], config: Config) -> Result<Self, A11yError> {
        let shared = Arc::new(Shared::default());
        lock(&shared.state).monitors = monitors.iter().map(MonitorArea::from_monitor).collect();
        let (tx, rx) = channel();
        let listener = Listener::start(tx.clone(), shared.filter.clone())?;

        let (ready_tx, ready_rx) = channel();
        let worker_shared = shared.clone();
        let gaps_every = config.gaps_every;
        let worker = thread::Builder::new()
            .name("hootkey-a11y".into())
            .spawn(move || worker::run(worker_shared, rx, config, ready_tx))
            .map_err(|e| A11yError::Os(format!("spawning the worker: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                tx,
                worker: Some(worker),
                listener,
                last: Mutex::new(None),
                gaps_every,
                background: Mutex::new(None),
                gap_stats: Mutex::new(GapStats::default()),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(A11yError::Os(format!("UI Automation: {e}")))
            }
            Err(_) => {
                let _ = worker.join();
                Err(A11yError::Os("the worker died".into()))
            }
        }
    }

    /// After a display change.
    pub fn set_monitors(&self, monitors: &[Monitor]) {
        lock(&self.shared.state).monitors =
            monitors.iter().map(MonitorArea::from_monitor).collect();
        *lock(&self.last) = None;
        *lock(&self.background) = None;
        let _ = self.tx.send(Msg::Relist);
    }

    /// Whether the worker's thread has ended, which before this is dropped
    /// only a panic does. Snapshots are composed from its last walks from
    /// then on, so what changed since is missing or out of place, and while
    /// the window it was walking is in front, each waits for its deadline.
    /// Only another provider walks again.
    pub fn worker_panicked(&self) -> bool {
        self.worker.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// The background compositions since the last call, for the log.
    pub fn take_gap_stats(&self) -> GapStats {
        std::mem::take(&mut *lock(&self.gap_stats))
    }

    /// Composes the gaps from the worker's newest listing, without checking
    /// each element's window. `None` before the first listing.
    fn compose_background(&self, now: Timestamp) -> Option<Background> {
        let (windows, snapshots, monitors, generation, key) = {
            let state = lock(&self.shared.state);
            if state.listing.is_empty() {
                return None;
            }
            let windows = state.listing.clone();
            let snapshots: std::collections::HashMap<Key, Arc<WindowSnapshot>> = windows
                .iter()
                .filter_map(|w| state.snapshots.get(&w.key).map(|s| (w.key, s.clone())))
                .collect();
            let monitors = state.monitors.clone();
            (
                windows,
                snapshots,
                monitors,
                state.generation,
                state.gaps_key(),
            )
        };
        let t = Instant::now();
        let c = compose(
            &windows,
            &snapshots,
            &monitors,
            generation,
            now,
            |_, _, _| true,
        );
        let mut stats = lock(&self.gap_stats);
        stats.composed += 1;
        stats.time += t.elapsed();
        Some(Background {
            key,
            at: now,
            gaps: c
                .monitors
                .into_iter()
                .map(|(id, s)| (id, Arc::from(s.gaps)))
                .collect(),
        })
    }

    /// Lists the windows and composes every monitor's snapshot now, on the
    /// calling thread. [`AccessibilityProvider::snapshot`] uses this once
    /// per invoke. No list isn't no windows: then nothing is composed.
    pub fn compose_now(&self) -> Result<Composed, Unavailable> {
        let t = Instant::now();
        let windows = desk::try_list().map_err(|e| {
            tracing::warn!("no window list for the hints: {e}");
            Unavailable::NoWindowList
        })?;
        let list_time = t.elapsed();
        let (snapshots, monitors, generation) = {
            let state = lock(&self.shared.state);
            let snapshots: std::collections::HashMap<Key, Arc<WindowSnapshot>> = windows
                .iter()
                .filter_map(|w| state.snapshots.get(&w.key).map(|s| (w.key, s.clone())))
                .collect();
            (snapshots, state.monitors.clone(), state.generation)
        };
        let Composition {
            monitors: per_monitor,
            unwalked,
            occluded,
        } = compose(
            &windows,
            &snapshots,
            &monitors,
            generation,
            Timestamp::now(),
            |k, x, y| desk::root_at(x, y) == k,
        );
        Ok(Composed {
            // One snapshot per monitor, in the monitors' order.
            monitors: per_monitor
                .into_iter()
                .zip(&monitors)
                .map(|((id, mut s), m)| {
                    s.windows = stack(&windows, m);
                    (id, Arc::new(s))
                })
                .collect(),
            windows: windows.len(),
            unwalked,
            occluded,
            list_time,
            compose_time: t.elapsed().saturating_sub(list_time),
        })
    }

    /// The composition the newest invoke used, for its log line; `None`
    /// when it had none.
    pub fn last_composed(&self) -> Option<Arc<Composed>> {
        lock(&self.last)
            .as_ref()
            .and_then(|(_, c)| c.as_ref().ok().cloned())
    }

    /// Waits until `deadline` at most while the foreground window is being
    /// walked, so a walk that is nearly done can still be used.
    fn wait_for_foreground_walk(&self, deadline: Timestamp) {
        let Some(fg) = desk::foreground() else {
            return;
        };
        let mut state = lock(&self.shared.state);
        while state.walking == Some(fg) {
            let now = Timestamp::now();
            if now >= deadline {
                break;
            }
            state = self
                .shared
                .walked
                .wait_timeout(state, deadline.duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl AccessibilityProvider for WinA11y {
    fn snapshot(
        &self,
        monitor: MonitorId,
        deadline: Timestamp,
    ) -> Result<Arc<A11ySnapshot>, Unavailable> {
        let cached = lock(&self.last)
            .as_ref()
            .filter(|(d, _)| *d == deadline)
            .map(|(_, c)| c.clone());
        let composed = match cached {
            Some(c) => c,
            None => {
                self.wait_for_foreground_walk(deadline);
                let c = self.compose_now().map(Arc::new);
                *lock(&self.last) = Some((deadline, c.clone()));
                c
            }
        }?;
        composed.get(monitor).ok_or(Unavailable::UnknownMonitor)
    }

    fn invalidate(&self, monitor: Option<MonitorId>) {
        let _ = self.tx.send(Msg::Invalidate(monitor));
    }

    fn subscribe(&self) -> Receiver<A11yEvent> {
        let (tx, rx) = sync_channel(64);
        lock(&self.shared.subscribers).push(tx);
        rx
    }

    /// The top-level window at each point (`WindowFromPoint`, as composing
    /// does for each element), and its frame.
    /// `None` if a window's frame can't be read from DWM: a frame made up,
    /// or one of another kind, would refuse a pick, or let one through, on
    /// what wasn't seen.
    fn under(&self, points: &[GlobalPoint]) -> Option<Vec<Under>> {
        let under = |p: &GlobalPoint| {
            let k = desk::root_at(p.x.round() as i32, p.y.round() as i32);
            if k == 0 {
                return Some(Under::Nothing);
            }
            Some(Under::Window {
                id: k as i64,
                frame: desk::dwm_frame(k)?,
            })
        };
        points.iter().map(under).collect()
    }

    fn windows(&self) -> Vec<(MonitorId, Arc<WindowStack>)> {
        let monitors = lock(&self.shared.state).monitors.clone();
        let windows = desk::list();
        monitors
            .iter()
            .filter_map(|m| Some((m.id, stack(&windows, m)?)))
            .collect()
    }

    fn gaps(&self, monitor: MonitorId) -> Option<Arc<[Rect]>> {
        let mut background = lock(&self.background);
        let now = Timestamp::now();
        let key = lock(&self.shared.state).gaps_key();
        let again = background
            .as_ref()
            .is_none_or(|b| b.key != key && now >= b.at.saturating_add(self.gaps_every));
        if again && let Some(b) = self.compose_background(now) {
            *background = Some(b);
        }
        background
            .as_ref()?
            .gaps
            .iter()
            .find(|(id, _)| *id == monitor)
            .map(|(_, g)| g.clone())
    }
}

impl Drop for WinA11y {
    fn drop(&mut self) {
        self.listener.stop();
        let _ = self.tx.send(Msg::Stop);
        if let Some(worker) = self.worker.take() {
            // At most one UIA call long: the transaction timeout.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Held by each test that starts providers. UI Automation gave `E_FAIL`
    /// in 11 of 12 runs when two threads made the process's first clients at
    /// the same time. The app starts one at a time.
    static STARTS: Mutex<()> = Mutex::new(());

    /// The app's restart after a display change: vision's loop still holds
    /// the old provider while the new one starts, and ends it later, on a
    /// thread of its own (D-059). On 2026-12-04 the new one failed with "the
    /// WinEvent listener is already running", and the hints were gone for
    /// five hours.
    #[test]
    fn a_provider_starts_while_the_one_before_is_still_held() {
        let _starts = lock(&STARTS);
        let old = Arc::new(WinA11y::start(&[], Config::default()).unwrap());
        let held_by_vision = Arc::clone(&old);
        drop(old);
        let new = WinA11y::start(&[], Config::default());
        assert!(new.is_ok(), "{:?}", new.err());
        drop(held_by_vision);
    }

    /// An invoke still gets its snapshot, at its deadline at the latest.
    #[test]
    fn a_worker_that_panicked_is_told_and_holds_no_invoke() {
        let _starts = lock(&STARTS);
        // Away from every window, so that the worker walks none.
        let monitor = Monitor {
            id: MonitorId(1),
            name: "far".into(),
            size_px: (100, 100),
            scale: 1.0,
            origin: GlobalPoint::new(90_000.0, 90_000.0),
            px_per_global: 1.0,
            primary: true,
        };
        for walking in [false, true] {
            let a11y = WinA11y::start(std::slice::from_ref(&monitor), Config::default()).unwrap();
            assert!(!a11y.worker_panicked());
            a11y.tx.send(Msg::Panic { walking }).unwrap();
            let start = Instant::now();
            while !a11y.worker_panicked() {
                assert!(start.elapsed() < Duration::from_secs(10), "still runs");
                thread::sleep(Duration::from_millis(5));
            }
            let start = Instant::now();
            let deadline = Timestamp::now().saturating_add(Duration::from_millis(20));
            let snapshot = a11y.snapshot(monitor.id, deadline);
            assert!(snapshot.is_ok(), "walking {walking}: {snapshot:?}");
            // With room for a slow machine.
            let took = start.elapsed();
            assert!(took < Duration::from_secs(1), "walking {walking}: {took:?}");
        }
    }
}
