// SPDX-License-Identifier: GPL-3.0-or-later
//! When to walk which window (D-013): a walk follows a window's events
//! after a short quiet time, with at least a minimum gap between two walks
//! of the same window, and only while the window can be seen.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::Duration;

use hootkey_core::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// A walk starts this long after the window's last event...
    pub debounce: Duration,
    /// ...but no later than this after its first unwalked event, so a
    /// window whose events never stop (a video, a spinner) is still walked.
    pub max_delay: Duration,
    /// The least time from the start of one walk of a window to the next.
    pub min_gap: Duration,
    /// After a failed walk (a timeout, a hung app) the gap is this, doubled
    /// for each further failure in a row, up to `max_backoff`.
    pub backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(150),
            max_delay: Duration::from_secs(1),
            min_gap: Duration::from_millis(500),
            backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(60),
        }
    }
}

/// Why a walk is wanted. The first reason since the last walk wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The window was seen for the first time.
    New,
    /// Chromium and Electron return a skeleton at the first query (D-013).
    Repeat,
    /// The window raised WinEvents.
    Events,
    /// Someone asked, through `invalidate`.
    Requested,
    /// The last walk failed.
    Retry,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    reason: Reason,
    first: Timestamp,
    last: Timestamp,
    events: u32,
    /// Walk as soon as the gap allows, without the debounce.
    urgent: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    visible: bool,
    walking: bool,
    pending: Option<Pending>,
    last_start: Option<Timestamp>,
    failures: u32,
    repeats: u8,
}

/// What a started walk is for: the reason and how many events led to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Started {
    pub reason: Reason,
    pub events: u32,
}

#[derive(Clone, Debug)]
pub struct Scheduler<K> {
    policy: Policy,
    slots: HashMap<K, Slot>,
    foreground: Option<K>,
}

impl<K: Copy + Eq + Hash + Ord> Scheduler<K> {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            slots: HashMap::new(),
            foreground: None,
        }
    }

    pub fn contains(&self, k: K) -> bool {
        self.slots.contains_key(&k)
    }

    pub fn keys(&self) -> impl Iterator<Item = K> + '_ {
        self.slots.keys().copied()
    }

    /// A window seen for the first time: walked as soon as it is visible,
    /// then `repeats` more times, each after the gap.
    pub fn add(&mut self, k: K, now: Timestamp, repeats: u8) {
        if self.slots.contains_key(&k) {
            return;
        }
        let slot = Slot {
            repeats,
            ..Slot::default()
        };
        self.slots.insert(k, slot);
        self.want(k, now, Reason::New, true);
    }

    pub fn remove(&mut self, k: K) {
        self.slots.remove(&k);
        if self.foreground == Some(k) {
            self.foreground = None;
        }
    }

    /// Only visible windows are walked. A hidden window keeps what it wants
    /// and is walked when it shows again.
    pub fn set_visible(&mut self, k: K, visible: bool) {
        if let Some(slot) = self.slots.get_mut(&k) {
            slot.visible = visible;
        }
    }

    pub fn is_visible(&self, k: K) -> bool {
        self.slots.get(&k).is_some_and(|s| s.visible)
    }

    /// The foreground window goes first when several are due.
    pub fn set_foreground(&mut self, k: Option<K>) {
        self.foreground = k;
    }

    pub fn is_walking(&self, k: K) -> bool {
        self.slots.get(&k).is_some_and(|s| s.walking)
    }

    /// A WinEvent from `k`'s window at `at`.
    pub fn event(&mut self, k: K, at: Timestamp) {
        self.want(k, at, Reason::Events, false);
    }

    /// Walk `k` as soon as its gap allows.
    pub fn request(&mut self, k: K, now: Timestamp) {
        self.want(k, now, Reason::Requested, true);
    }

    fn want(&mut self, k: K, at: Timestamp, reason: Reason, urgent: bool) {
        let Some(slot) = self.slots.get_mut(&k) else {
            return;
        };
        let events = u32::from(reason == Reason::Events);
        slot.pending = Some(match slot.pending {
            None => Pending {
                reason,
                first: at,
                last: at,
                events,
                urgent,
            },
            Some(p) => Pending {
                reason: p.reason,
                first: p.first.min(at),
                last: p.last.max(at),
                events: p.events.saturating_add(events),
                urgent: p.urgent || urgent,
            },
        });
    }

    fn gap(&self, slot: &Slot) -> Duration {
        if slot.failures == 0 {
            return self.policy.min_gap;
        }
        let doublings = (slot.failures - 1).min(16);
        self.policy
            .backoff
            .saturating_mul(1 << doublings)
            .min(self.policy.max_backoff)
    }

    /// When `k` should be walked next, if it wants a walk and can have one.
    pub fn due_at(&self, k: K) -> Option<Timestamp> {
        let slot = self.slots.get(&k)?;
        self.slot_due(slot)
    }

    fn slot_due(&self, slot: &Slot) -> Option<Timestamp> {
        let p = slot.pending?;
        if !slot.visible || slot.walking {
            return None;
        }
        let wanted = if p.urgent {
            p.first
        } else {
            p.last
                .saturating_add(self.policy.debounce)
                .min(p.first.saturating_add(self.policy.max_delay))
        };
        let allowed = slot
            .last_start
            .map_or(Timestamp(0), |s| s.saturating_add(self.gap(slot)));
        Some(wanted.max(allowed))
    }

    /// The window to walk now, if any: the foreground window when it is
    /// due, else the one that has been due longest.
    pub fn next(&self, now: Timestamp) -> Option<K> {
        if let Some(fg) = self.foreground
            && self.due_at(fg).is_some_and(|t| t <= now)
        {
            return Some(fg);
        }
        self.slots
            .iter()
            .filter_map(|(&k, s)| self.slot_due(s).map(|t| (t, k)))
            .filter(|&(t, _)| t <= now)
            .min()
            .map(|(_, k)| k)
    }

    /// The earliest time some window becomes due.
    pub fn next_wake(&self) -> Option<Timestamp> {
        self.slots.values().filter_map(|s| self.slot_due(s)).min()
    }

    /// A walk of `k` starts. Events from now on want another walk.
    pub fn started(&mut self, k: K, now: Timestamp) -> Option<Started> {
        let slot = self.slots.get_mut(&k)?;
        let p = slot.pending.take();
        slot.walking = true;
        slot.last_start = Some(now);
        Some(Started {
            reason: p.map_or(Reason::Requested, |p| p.reason),
            events: p.map_or(0, |p| p.events),
        })
    }

    /// The walk of `k` ended. A failed walk is retried after the backoff;
    /// a successful one is repeated if the window asked for repeats.
    pub fn finished(&mut self, k: K, ok: bool) {
        let Some(slot) = self.slots.get_mut(&k) else {
            return;
        };
        slot.walking = false;
        let start = slot.last_start.unwrap_or_default();
        if ok {
            slot.failures = 0;
            if slot.repeats > 0 {
                slot.repeats -= 1;
                self.want(k, start, Reason::Repeat, true);
            }
        } else {
            slot.failures = slot.failures.saturating_add(1);
            self.want(k, start, Reason::Retry, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn t(ms: u64) -> Timestamp {
        Timestamp(ms * MS)
    }

    /// A visible window that has been walked once, at 0 ms.
    fn walked(s: &mut Scheduler<u32>, k: u32) {
        s.add(k, t(0), 0);
        s.set_visible(k, true);
        s.started(k, t(0));
        s.finished(k, true);
    }

    fn sched() -> Scheduler<u32> {
        Scheduler::new(Policy::default())
    }

    #[test]
    fn a_new_window_is_walked_at_once_when_visible() {
        let mut s = sched();
        s.add(1, t(100), 0);
        assert_eq!(s.next(t(100)), None, "not visible yet");
        s.set_visible(1, true);
        assert_eq!(s.next(t(100)), Some(1));
        assert_eq!(s.started(1, t(100)).map(|w| w.reason), Some(Reason::New));
    }

    #[test]
    fn events_are_debounced() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, t(1000));
        s.event(1, t(1100));
        assert_eq!(s.due_at(1), Some(t(1250)));
        assert_eq!(s.next(t(1249)), None);
        assert_eq!(s.next(t(1250)), Some(1));
        let started = s.started(1, t(1250));
        assert_eq!(
            started,
            Some(Started {
                reason: Reason::Events,
                events: 2
            })
        );
    }

    #[test]
    fn endless_events_still_get_a_walk_after_max_delay() {
        let mut s = sched();
        walked(&mut s, 1);
        for ms in (1000..3000).step_by(50) {
            s.event(1, t(ms));
        }
        assert_eq!(s.due_at(1), Some(t(2000)));
    }

    #[test]
    fn walks_of_one_window_are_at_least_the_gap_apart() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, t(10));
        assert_eq!(s.due_at(1), Some(t(500)), "160 ms is inside the gap");
    }

    #[test]
    fn one_walk_at_a_time_per_window_and_events_during_it_count() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, t(1000));
        s.started(1, t(1150));
        s.event(1, t(1300));
        assert_eq!(s.due_at(1), None, "still walking");
        s.finished(1, true);
        assert_eq!(s.due_at(1), Some(t(1650)), "1150 + the 500 ms gap");
    }

    #[test]
    fn a_window_without_events_is_not_walked_again() {
        let mut s = sched();
        walked(&mut s, 1);
        assert_eq!(s.next_wake(), None);
    }

    #[test]
    fn chromium_windows_are_walked_twice_when_first_seen() {
        let mut s = sched();
        s.add(1, t(0), 1);
        s.set_visible(1, true);
        s.started(1, t(0));
        s.finished(1, true);
        assert_eq!(s.due_at(1), Some(t(500)));
        assert_eq!(s.started(1, t(500)).map(|w| w.reason), Some(Reason::Repeat));
        s.finished(1, true);
        assert_eq!(s.due_at(1), None);
    }

    #[test]
    fn failures_back_off_and_double() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, t(1000));
        s.started(1, t(1150));
        s.finished(1, false);
        assert_eq!(s.due_at(1), Some(t(6150)), "5 s after the failed start");
        s.started(1, t(6150));
        s.finished(1, false);
        assert_eq!(s.due_at(1), Some(t(16150)), "then 10 s");
        s.started(1, t(16150));
        s.finished(1, true);
        assert_eq!(s.due_at(1), None, "a success clears it");
    }

    #[test]
    fn backoff_is_capped() {
        let mut s = sched();
        walked(&mut s, 1);
        let mut at = 0;
        for _ in 0..10 {
            s.request(1, t(at));
            at = s.due_at(1).map_or(0, |d| d.0 / MS);
            s.started(1, t(at));
            s.finished(1, false);
        }
        let due = s.due_at(1).map_or(0, |d| d.0 / MS);
        assert_eq!(due - at, 60_000);
    }

    #[test]
    fn hidden_windows_wait_until_they_show() {
        let mut s = sched();
        walked(&mut s, 1);
        s.set_visible(1, false);
        s.event(1, t(1000));
        assert_eq!(s.next(t(5000)), None);
        s.set_visible(1, true);
        assert_eq!(s.next(t(5000)), Some(1));
    }

    #[test]
    fn the_foreground_window_goes_first() {
        let mut s = sched();
        walked(&mut s, 1);
        walked(&mut s, 2);
        s.event(1, t(1000));
        s.event(2, t(1100));
        assert_eq!(s.next(t(2000)), Some(1), "due longest");
        s.set_foreground(Some(2));
        assert_eq!(s.next(t(2000)), Some(2));
    }

    #[test]
    fn a_request_skips_the_debounce_but_not_the_gap() {
        let mut s = sched();
        walked(&mut s, 1);
        s.request(1, t(200));
        assert_eq!(s.due_at(1), Some(t(500)));
        s.started(1, t(500));
        s.finished(1, true);
        s.request(1, t(2000));
        assert_eq!(s.due_at(1), Some(t(2000)));
    }

    #[test]
    fn next_wake_is_the_earliest_due_time() {
        let mut s = sched();
        walked(&mut s, 1);
        walked(&mut s, 2);
        s.event(1, t(3000));
        s.event(2, t(2000));
        assert_eq!(s.next_wake(), Some(t(2150)));
    }

    #[test]
    fn removed_windows_are_forgotten() {
        let mut s = sched();
        walked(&mut s, 1);
        s.set_foreground(Some(1));
        s.remove(1);
        s.event(1, t(1000));
        assert!(!s.contains(1));
        assert_eq!(s.next_wake(), None);
    }
}
