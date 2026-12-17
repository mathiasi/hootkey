// SPDX-License-Identifier: GPL-3.0-or-later
//! Serves elements set by the test.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hootkey_core::{Element, GlobalPoint, MonitorId, Rect, Timestamp, WindowStack};

use crate::{A11yEvent, A11ySnapshot, AccessibilityProvider, Unavailable, Under};

type Snapshot = Result<Arc<A11ySnapshot>, Unavailable>;

/// A monitor never set is [`Unavailable::UnknownMonitor`], as the real
/// providers say.
#[derive(Debug, Default)]
pub struct MockA11y {
    snapshots: Mutex<HashMap<MonitorId, Snapshot>>,
    subscribers: Mutex<Vec<Sender<A11yEvent>>>,
    invalidations: AtomicUsize,
    gaps: Mutex<HashMap<MonitorId, Arc<[Rect]>>>,
    gap_asks: AtomicUsize,
    under: Mutex<Option<Under>>,
    windows: Mutex<HashMap<MonitorId, Arc<WindowStack>>>,
    window_asks: AtomicUsize,
}

// A panicking test thread must not hide the mock's state from other asserts.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MockA11y {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces `monitor`'s elements, keeping its known areas and gaps, and
    /// bumps its generation. An unavailable monitor is composed again, from
    /// nothing.
    pub fn set_elements(&self, monitor: MonitorId, elements: Vec<Element>) {
        self.update(monitor, |s| s.elements = elements);
    }

    /// Replaces what `monitor`'s snapshots know and where they are blind.
    /// [`AccessibilityProvider::gaps`] doesn't change: see
    /// [`MockA11y::set_gaps`].
    pub fn set_known(&self, monitor: MonitorId, known: Vec<Rect>, gaps: Vec<Rect>) {
        self.update(monitor, |s| {
            s.known = known;
            s.gaps = gaps;
        });
    }

    /// What `monitor`'s snapshots are from now: none, for `why`.
    pub fn set_unavailable(&self, monitor: MonitorId, why: Unavailable) {
        lock(&self.snapshots).insert(monitor, Err(why));
    }

    fn update(&self, monitor: MonitorId, f: impl FnOnce(&mut A11ySnapshot)) {
        let mut snapshots = lock(&self.snapshots);
        let now = Timestamp::now();
        let mut snapshot = match snapshots.get(&monitor) {
            Some(Ok(s)) => A11ySnapshot::clone(s),
            Some(Err(_)) | None => A11ySnapshot::empty(now, 0),
        };
        snapshot.taken_at = now;
        snapshot.generation += 1;
        f(&mut snapshot);
        snapshots.insert(monitor, Ok(Arc::new(snapshot)));
    }

    pub fn emit(&self, event: A11yEvent) {
        lock(&self.subscribers).retain(|tx| tx.send(event).is_ok());
    }

    pub fn invalidations(&self) -> usize {
        self.invalidations.load(Ordering::Relaxed)
    }

    /// What [`AccessibilityProvider::gaps`] returns for `monitor` from now.
    pub fn set_gaps(&self, monitor: MonitorId, gaps: Vec<Rect>) {
        lock(&self.gaps).insert(monitor, gaps.into());
    }

    /// How often [`AccessibilityProvider::gaps`] was called.
    pub fn gap_asks(&self) -> usize {
        self.gap_asks.load(Ordering::Relaxed)
    }

    /// What [`AccessibilityProvider::under`] finds at every point from now.
    /// `None`, the default, is a provider that can't tell.
    pub fn set_under(&self, under: Option<Under>) {
        *lock(&self.under) = under;
    }

    /// The windows on `monitor` from now, in its snapshots and in what
    /// [`AccessibilityProvider::windows`] lists. Without any set, the
    /// provider can't tell.
    pub fn set_windows(&self, monitor: MonitorId, windows: WindowStack) {
        let windows = Arc::new(windows);
        self.update(monitor, |s| s.windows = Some(windows.clone()));
        lock(&self.windows).insert(monitor, windows);
    }

    /// From now, [`AccessibilityProvider::windows`] lists none, as when the
    /// system gives no list. Snapshots keep theirs.
    pub fn list_no_windows(&self) {
        lock(&self.windows).clear();
    }

    /// How often [`AccessibilityProvider::windows`] was called.
    pub fn window_asks(&self) -> usize {
        self.window_asks.load(Ordering::Relaxed)
    }
}

impl AccessibilityProvider for MockA11y {
    fn snapshot(&self, monitor: MonitorId, _deadline: Timestamp) -> Snapshot {
        lock(&self.snapshots)
            .get(&monitor)
            .cloned()
            .unwrap_or(Err(Unavailable::UnknownMonitor))
    }

    fn invalidate(&self, _monitor: Option<MonitorId>) {
        self.invalidations.fetch_add(1, Ordering::Relaxed);
    }

    fn subscribe(&self) -> Receiver<A11yEvent> {
        let (tx, rx) = channel();
        lock(&self.subscribers).push(tx);
        rx
    }

    fn gaps(&self, monitor: MonitorId) -> Option<Arc<[Rect]>> {
        self.gap_asks.fetch_add(1, Ordering::Relaxed);
        lock(&self.gaps).get(&monitor).cloned()
    }

    fn under(&self, points: &[GlobalPoint]) -> Option<Vec<Under>> {
        lock(&self.under).map(|u| vec![u; points.len()])
    }

    fn windows(&self) -> Vec<(MonitorId, Arc<WindowStack>)> {
        self.window_asks.fetch_add(1, Ordering::Relaxed);
        let windows = lock(&self.windows);
        windows.iter().map(|(&id, w)| (id, w.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::{Point, Role, Source};

    use super::*;

    fn button(monitor: MonitorId) -> Element {
        Element {
            monitor,
            bounds: Rect::new(0, 0, 10, 10),
            click_point: Point::new(5, 5),
            source: Source::Accessibility,
            confidence: 1.0,
            role: Role::Button,
        }
    }

    #[test]
    fn a_monitor_never_set_is_unknown_as_the_real_providers_say() {
        let snapshot = MockA11y::new().snapshot(MonitorId(1), Timestamp::now());
        assert_eq!(snapshot, Err(Unavailable::UnknownMonitor));
    }

    #[test]
    fn a_monitor_set_with_nothing_on_it_is_composed_and_complete() {
        let a11y = MockA11y::new();
        a11y.set_elements(MonitorId(1), vec![]);
        let snapshot = a11y.snapshot(MonitorId(1), Timestamp::now()).unwrap();
        assert!(snapshot.elements.is_empty() && snapshot.gaps.is_empty() && snapshot.complete);
    }

    #[test]
    fn unavailable_until_set_again() {
        let a11y = MockA11y::new();
        a11y.set_elements(MonitorId(1), vec![button(MonitorId(1))]);
        a11y.set_unavailable(MonitorId(1), Unavailable::NoWindowList);
        assert_eq!(
            a11y.snapshot(MonitorId(1), Timestamp::now()),
            Err(Unavailable::NoWindowList)
        );

        // Composed again, from nothing: what it had went with the failure.
        a11y.set_known(MonitorId(1), vec![], vec![Rect::new(0, 0, 10, 10)]);
        let snapshot = a11y.snapshot(MonitorId(1), Timestamp::now()).unwrap();
        assert!(snapshot.elements.is_empty());
        assert_eq!(snapshot.gaps, [Rect::new(0, 0, 10, 10)]);
    }

    #[test]
    fn set_elements_bumps_generation() {
        let a11y = MockA11y::new();
        a11y.set_elements(MonitorId(1), vec![button(MonitorId(1))]);
        a11y.set_elements(MonitorId(1), vec![]);
        let snapshot = a11y.snapshot(MonitorId(1), Timestamp::now()).unwrap();
        assert_eq!(snapshot.generation, 2);
    }

    #[test]
    fn subscribers_receive_events() {
        let a11y = MockA11y::new();
        let rx = a11y.subscribe();
        a11y.emit(A11yEvent::FocusChanged);
        assert_eq!(rx.try_recv(), Ok(A11yEvent::FocusChanged));
    }
}
