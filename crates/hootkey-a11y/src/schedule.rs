// SPDX-License-Identifier: GPL-3.0-or-later
//! When to walk which window (D-013): a walk follows a window's events
//! after a short quiet time, with at least a minimum gap between two walks
//! of the same window, and only while the window can be seen.
//!
//! A window whose events keep bringing walks that find nothing new, such as
//! a page with a clock, is walked less and less often, until its events look
//! different from those: a kind it didn't raise before, or more of them at
//! once. One whose fruitless events were all renames may wait longer.
//!
//! A new window can be walked a few more times without any event, until a
//! walk finds what the one before did: many slide or grow into place as
//! they open, and don't say when they are there (D-080).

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
    /// After this many walks in a row that followed events and found no
    /// change, the gap doubles for each further one, up to `max_calm_gap`.
    /// That is also how long a window that keeps moving waits at most.
    pub calm_after: u32,
    pub max_calm_gap: Duration,
    /// The same cap for a window whose fruitless events were all renames
    /// (`EVENT_OBJECT_NAMECHANGE`), such as a page with a clock. A rename
    /// rarely adds or moves anything that can be clicked, and any other kind
    /// of event brings back the normal pace at once (D-026).
    pub max_rename_gap: Duration,
    /// Both caps on calm windows while nobody uses the computer
    /// ([`Scheduler::set_idle`]): a window that keeps changing on a still screen is walked less (M3
    /// plan, open question 6). A change found while idle doesn't bring
    /// back the normal pace, so a window that changes once a minute, such
    /// as a list of times shown as minutes ago, isn't walked after each of
    /// its usual events again.
    pub idle_calm_gap: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(150),
            max_delay: Duration::from_secs(1),
            min_gap: Duration::from_millis(500),
            backoff: Duration::from_secs(5),
            max_backoff: Duration::from_secs(60),
            calm_after: 3,
            max_calm_gap: Duration::from_secs(3),
            max_rename_gap: Duration::from_secs(10),
            idle_calm_gap: Duration::from_secs(30),
        }
    }
}

/// Why a walk is wanted. The first reason since the last walk wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The window was seen for the first time.
    New,
    /// A new window, walked again without an event: the walk before was its
    /// first, or found something else than the one before it. The window may
    /// still have been opening (D-080), or have returned a skeleton, as
    /// Chromium and Electron do at the first query (D-013).
    Repeat,
    /// The window raised WinEvents.
    Events,
    /// Someone asked, through `invalidate`.
    Requested,
    /// The last walk failed, or its window moved meanwhile.
    Retry,
    /// The front window, walked again after a while without a change
    /// signal: on the Mac, one change in five comes without one (D-030).
    Poll,
}

/// What a kind of event looks like to the scheduler, as one bit of a set. It
/// only has to be the same for events of the same kind.
const fn kind_bit(kind: u32) -> u64 {
    // The system events are 0x0003..=0x0017, the object events
    // 0x8000..=0x8018. Anything else shares the last bit of its range.
    if kind < 0x8000 {
        1 << if kind < 30 { kind } else { 30 }
    } else {
        let i = kind - 0x8000;
        1 << (32 + if i < 30 { i } else { 30 })
    }
}

/// `EVENT_OBJECT_NAMECHANGE`.
const RENAME: u64 = kind_bit(0x800C);

/// A change of size, which the listing noticed. Never taken for usual.
const RESIZED: u64 = 1 << 63;

/// What counts as a usual burst grows no further than this, so a large
/// burst is always worth a walk.
const USUAL_BURST_MAX: u32 = 8;

/// What a walk was for, and what its events looked like.
#[derive(Clone, Copy, Debug, Default)]
struct Cause {
    from_events: bool,
    kinds: u64,
    burst: u32,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    reason: Reason,
    first: Timestamp,
    last: Timestamp,
    events: u32,
    /// The kinds of those events.
    kinds: u64,
    /// The events of the newest burst, and the most in any burst: events
    /// that are each at most a debounce apart.
    run: u32,
    burst: u32,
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
    /// Its last walk ended as [`Walked::Moved`], so one now can be spoiled
    /// too: the next waits until it stands still ([`Scheduler::moved`]).
    moving: bool,
    /// A walk has succeeded.
    walked: bool,
    /// How many more times a new window may still be walked without an
    /// event, until a walk finds what the one before did.
    repeats: u8,
    /// What the walk under way was for.
    cause: Cause,
    /// Walks in a row that followed events and found no change...
    calm: u32,
    /// A gap of its own ([`Scheduler::set_gap`]).
    gap: Option<Duration>,
    /// ...the kinds of event that led to them, and the largest burst.
    usual_kinds: u64,
    usual_burst: u32,
}

/// How a walk ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Walked {
    /// It found something new, moved or gone.
    Changed,
    /// It found the same as the walk before.
    Same,
    /// The window moved meanwhile, or since it was listed, so what it found
    /// counts for nothing: some of it can be from before the move and some
    /// from after.
    Moved,
    /// It failed: a timeout, a hung app.
    Failed,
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
    idle: bool,
}

impl<K: Copy + Eq + Hash + Ord> Scheduler<K> {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            slots: HashMap::new(),
            foreground: None,
            idle: false,
        }
    }

    /// While idle, calm windows back off up to `idle_calm_gap` instead of
    /// their usual cap, and stay calm when a walk finds a change.
    pub fn set_idle(&mut self, idle: bool) {
        self.idle = idle;
    }

    pub fn contains(&self, k: K) -> bool {
        self.slots.contains_key(&k)
    }

    pub fn keys(&self) -> impl Iterator<Item = K> + '_ {
        self.slots.keys().copied()
    }

    /// A window seen for the first time: walked as soon as it is visible,
    /// then again after the gap until a walk finds what the one before did,
    /// up to `repeats` more times. With any repeats, it is walked at least
    /// twice: the first walk has none before it.
    pub fn add(&mut self, k: K, now: Timestamp, repeats: u8) {
        if self.slots.contains_key(&k) {
            return;
        }
        let slot = Slot {
            repeats,
            ..Slot::default()
        };
        self.slots.insert(k, slot);
        self.want(k, now, Reason::New, true, 0);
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

    /// `k` is walked again `gap` after its last walk started, however calm
    /// it is, and a failed walk is retried after `gap`, doubled for each
    /// further failure up to the backoff: for a menu, which is soon gone and
    /// whose window changes as the pointer slides along the menu bar.
    pub fn set_gap(&mut self, k: K, gap: Duration) {
        if let Some(slot) = self.slots.get_mut(&k) {
            slot.gap = Some(gap);
        }
    }

    /// The foreground window goes first when several are due.
    pub fn set_foreground(&mut self, k: Option<K>) {
        self.foreground = k;
    }

    pub fn is_walking(&self, k: K) -> bool {
        self.slots.get(&k).is_some_and(|s| s.walking)
    }

    /// A WinEvent of `kind` from `k`'s window at `at`.
    pub fn event(&mut self, k: K, kind: u32, at: Timestamp) {
        self.want(k, at, Reason::Events, false, kind_bit(kind));
    }

    /// `k`'s window changed size. Walked after the debounce, as for events,
    /// however calm the window was.
    pub fn resized(&mut self, k: K, at: Timestamp) {
        self.want(k, at, Reason::Events, false, RESIZED);
    }

    /// Whether `k`'s last walk ended as [`Walked::Moved`], so the next one
    /// waits for the window to stand still.
    pub fn is_moving(&self, k: K) -> bool {
        self.slots.get(&k).is_some_and(|s| s.moving)
    }

    /// The listing has `k`'s window somewhere else than before. If a move
    /// spoiled its last walk, the next one waits for the debounce again: one
    /// that is dragged about is walked once it stands still, not twice a
    /// second until then. One that never does is still walked now and then,
    /// `max_calm_gap` apart, as a short walk can fit between two moves.
    pub fn moved(&mut self, k: K, at: Timestamp) {
        if let Some(slot) = self.slots.get_mut(&k)
            && slot.moving
            && let Some(p) = &mut slot.pending
        {
            p.first = p.first.max(at);
            p.last = p.last.max(at);
        }
    }

    /// Walk `k` as soon as its gap allows.
    pub fn request(&mut self, k: K, now: Timestamp) {
        self.want(k, now, Reason::Requested, true, 0);
    }

    /// `k`'s app answers again after a time when it didn't: walked as soon
    /// as the usual gap allows, however many walks failed until now.
    pub fn answers_again(&mut self, k: K, now: Timestamp) {
        if let Some(slot) = self.slots.get_mut(&k) {
            slot.failures = 0;
        }
        self.request(k, now);
    }

    /// Walk `k` again as soon as its gap allows, without a signal. Like a
    /// request, it doesn't count towards calming the window.
    pub fn poll(&mut self, k: K, now: Timestamp) {
        self.want(k, now, Reason::Poll, true, 0);
    }

    /// Whether `k` wants a walk it hasn't started yet.
    pub fn is_pending(&self, k: K) -> bool {
        self.slots.get(&k).is_some_and(|s| s.pending.is_some())
    }

    fn want(&mut self, k: K, at: Timestamp, reason: Reason, urgent: bool, kinds: u64) {
        let debounce = self.policy.debounce;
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
                kinds,
                run: events,
                burst: events,
                urgent,
            },
            Some(p) => {
                let run = if at <= p.last.saturating_add(debounce) {
                    p.run.saturating_add(events)
                } else {
                    events
                };
                Pending {
                    reason: p.reason,
                    first: p.first.min(at),
                    last: p.last.max(at),
                    events: p.events.saturating_add(events),
                    kinds: p.kinds | kinds,
                    run,
                    burst: p.burst.max(run),
                    urgent: p.urgent || urgent,
                }
            }
        });
    }

    /// The least time from the start of `slot`'s last walk to the next.
    fn gap(&self, slot: &Slot, p: &Pending) -> Duration {
        if let Some(gap) = slot.gap {
            if slot.failures == 0 {
                return gap;
            }
            let doublings = (slot.failures - 1).min(16);
            return gap.saturating_mul(1 << doublings).min(self.policy.backoff);
        }
        if slot.failures > 0 {
            let doublings = (slot.failures - 1).min(16);
            return self
                .policy
                .backoff
                .saturating_mul(1 << doublings)
                .min(self.policy.max_backoff);
        }
        if p.urgent || slot.moving || slot.calm < self.policy.calm_after || slot.unusual(p) {
            return self.policy.min_gap;
        }
        let doublings = (slot.calm - self.policy.calm_after + 1).min(16);
        // Events that aren't unusual are of the usual kinds, so these are
        // renames too.
        let cap = if self.idle {
            self.policy.idle_calm_gap
        } else if slot.usual_kinds == RENAME {
            self.policy.max_rename_gap
        } else {
            self.policy.max_calm_gap
        };
        self.policy.min_gap.saturating_mul(1 << doublings).min(cap)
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
        let quiet = p
            .last
            .saturating_add(self.policy.debounce)
            .min(p.first.saturating_add(self.policy.max_delay));
        let wanted = if slot.moving {
            let start = slot.last_start.unwrap_or_default();
            quiet.min(start.saturating_add(self.policy.max_calm_gap))
        } else if p.urgent {
            p.first
        } else {
            quiet
        };
        let allowed = slot
            .last_start
            .map_or(Timestamp(0), |s| s.saturating_add(self.gap(slot, &p)));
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
        slot.cause = p.map_or_else(Cause::default, |p| Cause {
            from_events: p.events > 0,
            kinds: p.kinds,
            burst: p.burst,
        });
        Some(Started {
            reason: p.map_or(Reason::Requested, |p| p.reason),
            events: p.map_or(0, |p| p.events),
        })
    }

    /// The walk of `k` ended. A failed walk is retried after the backoff,
    /// and one whose window moved once that stands still, or for a menu as
    /// soon as its gap allows; a new window's is repeated until the window
    /// stands still.
    pub fn finished(&mut self, k: K, how: Walked) {
        let idle = self.idle;
        let Some(slot) = self.slots.get_mut(&k) else {
            return;
        };
        slot.walking = false;
        slot.moving = how == Walked::Moved && slot.gap.is_none();
        let start = slot.last_start.unwrap_or_default();
        match how {
            Walked::Failed => {
                slot.failures = slot.failures.saturating_add(1);
                self.want(k, start, Reason::Retry, true, 0);
                return;
            }
            Walked::Moved => {
                // The app answered. Not one of a new window's walks, which
                // the next is compared with.
                slot.failures = 0;
                self.want(k, start, Reason::Retry, true, 0);
                return;
            }
            Walked::Changed if idle => {}
            Walked::Changed => slot.stir(),
            Walked::Same if slot.cause.from_events => slot.settle(),
            Walked::Same => {}
        }
        slot.failures = 0;
        let first = !std::mem::replace(&mut slot.walked, true);
        if !first && how == Walked::Same {
            slot.repeats = 0;
        }
        if slot.repeats > 0 {
            slot.repeats -= 1;
            self.want(k, start, Reason::Repeat, true, 0);
        }
    }
}

impl Slot {
    /// Events that don't look like those that led to nothing: of a kind
    /// that didn't, or clearly more at once.
    fn unusual(&self, p: &Pending) -> bool {
        p.kinds & !self.usual_kinds != 0 || p.burst > 2 * self.usual_burst + 1
    }

    /// A walk after events found nothing new.
    fn settle(&mut self) {
        self.calm = self.calm.saturating_add(1);
        self.usual_kinds |= self.cause.kinds & !RESIZED;
        self.usual_burst = self.usual_burst.max(self.cause.burst).min(USUAL_BURST_MAX);
    }

    /// Something changed: every event counts again.
    fn stir(&mut self) {
        self.calm = 0;
        self.usual_kinds = 0;
        self.usual_burst = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const SHOW: u32 = 0x8002;
    const REORDER: u32 = 0x8004;
    const FOCUS: u32 = 0x8005;
    const NAMECHANGE: u32 = 0x800C;

    fn t(ms: u64) -> Timestamp {
        Timestamp(ms * MS)
    }

    /// A visible window that has been walked once, at 0 ms.
    fn walked(s: &mut Scheduler<u32>, k: u32) {
        s.add(k, t(0), 0);
        s.set_visible(k, true);
        s.started(k, t(0));
        s.finished(k, Walked::Changed);
    }

    /// The policy, with a longer calm gap so that the steps up to it show.
    fn sched() -> Scheduler<u32> {
        Scheduler::new(Policy {
            max_calm_gap: Duration::from_secs(10),
            ..Policy::default()
        })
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
        s.event(1, REORDER, t(1000));
        s.event(1, REORDER, t(1100));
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
            s.event(1, REORDER, t(ms));
        }
        assert_eq!(s.due_at(1), Some(t(2000)));
    }

    #[test]
    fn walks_of_one_window_are_at_least_the_gap_apart() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, REORDER, t(10));
        assert_eq!(s.due_at(1), Some(t(500)), "160 ms is inside the gap");
    }

    #[test]
    fn one_walk_at_a_time_per_window_and_events_during_it_count() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, REORDER, t(1000));
        s.started(1, t(1150));
        s.event(1, REORDER, t(1300));
        assert_eq!(s.due_at(1), None, "still walking");
        s.finished(1, Walked::Changed);
        assert_eq!(s.due_at(1), Some(t(1650)), "1150 + the 500 ms gap");
    }

    #[test]
    fn a_window_without_events_is_not_walked_again() {
        let mut s = sched();
        walked(&mut s, 1);
        assert_eq!(s.next_wake(), None);
    }

    /// When a window that asked for up to 3 repeats is walked, if its walks
    /// end like this and it raises no events.
    fn walks_of_a_new_window(ends: &[Walked]) -> Vec<(u64, Reason)> {
        let mut s = sched();
        s.add(1, t(0), 3);
        s.set_visible(1, true);
        let mut walks = Vec::new();
        for &how in ends {
            let Some(due) = s.due_at(1) else { break };
            let why = s.started(1, due).map(|w| w.reason);
            walks.extend(why.map(|r| (due.0 / MS, r)));
            s.finished(1, how);
        }
        walks
    }

    /// Task View's thumbnails slide and grow into place as it opens, and it
    /// raises no event when they get there. On 2026-12-17 a walk in the
    /// middle of that was the only one, and the areas it gave were wrong for
    /// the 6 s Task View was open.
    #[test]
    fn a_new_window_caught_opening_is_walked_until_it_stands_still() {
        use Walked::{Changed, Same};
        assert_eq!(
            walks_of_a_new_window(&[Changed, Changed, Same, Same]),
            [
                (0, Reason::New),
                (500, Reason::Repeat),
                (1000, Reason::Repeat)
            ]
        );
    }

    #[test]
    fn a_new_window_that_stands_still_is_walked_twice() {
        use Walked::{Changed, Same};
        let twice = [(0, Reason::New), (500, Reason::Repeat)];
        assert_eq!(walks_of_a_new_window(&[Changed, Same, Same]), twice);
        // Chromium's and Electron's first answer can have nothing to click,
        // the same as before the first walk (D-013).
        assert_eq!(walks_of_a_new_window(&[Same, Same, Same]), twice);
    }

    #[test]
    fn a_new_window_that_never_stands_still_is_left_to_its_events() {
        let walks = walks_of_a_new_window(&[Walked::Changed; 10]);
        assert_eq!(walks.len(), 4, "{walks:?}");
    }

    #[test]
    fn a_new_window_whose_first_walk_fails_still_gets_its_repeat() {
        use Walked::{Changed, Failed, Same};
        assert_eq!(
            walks_of_a_new_window(&[Failed, Changed, Same, Same]),
            [
                (0, Reason::New),
                (5000, Reason::Retry),
                (5500, Reason::Repeat)
            ]
        );
    }

    #[test]
    fn a_window_that_moved_while_it_was_walked_is_walked_again_and_keeps_its_repeats() {
        use Walked::{Changed, Failed, Moved, Same};
        assert_eq!(
            walks_of_a_new_window(&[Moved, Moved, Changed, Same, Same]),
            [
                (0, Reason::New),
                (500, Reason::Retry),
                (1000, Reason::Retry),
                (1500, Reason::Repeat)
            ]
        );
        // The app answered, so the backoff is over.
        let after_a_timeout = walks_of_a_new_window(&[Failed, Moved, Changed]);
        assert_eq!(
            after_a_timeout[1..3],
            [(5000, Reason::Retry), (5500, Reason::Retry)]
        );
    }

    #[test]
    fn a_window_dragged_about_is_walked_again_once_it_stands_still() {
        let mut s = sched();
        walked(&mut s, 1);
        // Calm, so that its events alone would wait longer than this.
        for ms in [2000, 4000, 6000, 12000, 22000] {
            s.event(1, REORDER, t(ms));
            let due = s.due_at(1).unwrap();
            s.started(1, due);
            s.finished(1, Walked::Same);
        }
        // Moves alone bring no walk.
        s.moved(1, t(40_000));
        assert_eq!(s.due_at(1), None);

        // The drag's start is an event of its own, and its walk is spoiled.
        s.event(1, FOCUS, t(40_000));
        assert_eq!(s.due_at(1), Some(t(40_150)));
        s.started(1, t(40_150));
        s.finished(1, Walked::Moved);
        assert_eq!(s.due_at(1), Some(t(40_650)), "if it moves no further");
        for ms in (40_200..=43_000).step_by(50) {
            s.moved(1, t(ms));
            assert_eq!(s.next(t(ms)), None, "{ms}");
            // The hotkey asks for walks, and the page changes.
            s.request(1, t(ms));
            s.event(1, REORDER, t(ms));
            assert_eq!(s.next(t(ms)), None, "{ms}");
        }
        assert_eq!(s.due_at(1), Some(t(43_150)));
        assert!(s.is_moving(1));

        // Once a walk has ended well, moves count for nothing again.
        s.started(1, t(43_150));
        s.finished(1, Walked::Same);
        assert!(!s.is_moving(1));
        s.request(1, t(44_000));
        s.moved(1, t(44_100));
        assert_eq!(s.due_at(1), Some(t(44_000)));
    }

    #[test]
    fn a_window_that_never_stands_still_is_walked_now_and_then() {
        let mut s = Scheduler::new(Policy::default());
        s.add(1, t(0), 0);
        s.set_visible(1, true);
        let mut walks = Vec::new();
        for ms in (0..10_000).step_by(50) {
            s.moved(1, t(ms));
            if s.next(t(ms)).is_some() {
                walks.push(ms);
                s.started(1, t(ms));
                s.finished(1, Walked::Moved);
            }
        }
        assert_eq!(walks, [0, 3000, 6000, 9000]);
    }

    #[test]
    fn a_menu_that_moved_is_walked_again_after_its_own_gap() {
        let mut s = sched();
        s.add(1, t(0), 0);
        s.set_visible(1, true);
        s.set_gap(1, Duration::from_millis(50));
        s.started(1, t(0));
        s.finished(1, Walked::Moved);
        s.moved(1, t(40));
        assert_eq!(s.due_at(1), Some(t(50)));
    }

    #[test]
    fn a_window_that_stood_still_once_isnt_repeated_after_its_events() {
        let mut s = sched();
        s.add(1, t(0), 3);
        s.set_visible(1, true);
        for (at, how) in [(0, Walked::Changed), (500, Walked::Same)] {
            s.started(1, t(at));
            s.finished(1, how);
        }
        s.event(1, SHOW, t(2000));
        s.started(1, t(2150));
        s.finished(1, Walked::Changed);
        assert_eq!(s.due_at(1), None);
    }

    #[test]
    fn failures_back_off_and_double() {
        let mut s = sched();
        walked(&mut s, 1);
        s.event(1, REORDER, t(1000));
        s.started(1, t(1150));
        s.finished(1, Walked::Failed);
        assert_eq!(s.due_at(1), Some(t(6150)), "5 s after the failed start");
        s.started(1, t(6150));
        s.finished(1, Walked::Failed);
        assert_eq!(s.due_at(1), Some(t(16150)), "then 10 s");
        s.started(1, t(16150));
        s.finished(1, Walked::Changed);
        assert_eq!(s.due_at(1), None, "a success clears it");
    }

    #[test]
    fn a_window_whose_app_answers_again_does_not_wait_out_the_backoff() {
        let mut s = sched();
        s.add(1, t(0), 0);
        s.set_visible(1, true);
        for at in [0, 5_000, 15_000] {
            s.started(1, t(at));
            s.finished(1, Walked::Failed);
        }
        assert_eq!(s.due_at(1), Some(t(35_000)));

        s.answers_again(1, t(17_000));
        assert_eq!(s.next(t(17_000)), Some(1));
        s.started(1, t(17_000));
        s.finished(1, Walked::Failed);
        assert_eq!(s.due_at(1), Some(t(22_000)), "the first wait again");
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
            s.finished(1, Walked::Failed);
        }
        let due = s.due_at(1).map_or(0, |d| d.0 / MS);
        assert_eq!(due - at, 60_000);
    }

    #[test]
    fn a_window_with_its_own_gap_keeps_it_and_backs_off_from_it() {
        let mut s = sched();
        walked(&mut s, 1);
        s.set_gap(1, Duration::from_millis(100));
        s.request(1, t(10));
        assert_eq!(s.due_at(1), Some(t(100)));
        // However calm: events that find nothing don't stretch the gap.
        let mut at = 100;
        for _ in 0..6 {
            s.event(1, REORDER, t(at));
            at = s.due_at(1).map_or(0, |d| d.0 / MS);
            s.started(1, t(at));
            s.finished(1, Walked::Same);
        }
        s.request(1, t(at));
        assert_eq!(s.due_at(1), Some(t(at + 100)));
        // Failures double it, up to the backoff.
        let mut gaps = Vec::new();
        for _ in 0..8 {
            at = s.due_at(1).map_or(0, |d| d.0 / MS);
            s.started(1, t(at));
            s.finished(1, Walked::Failed);
            gaps.push(s.due_at(1).map_or(0, |d| d.0 / MS) - at);
        }
        assert_eq!(gaps, [100, 200, 400, 800, 1600, 3200, 5000, 5000]);
    }

    #[test]
    fn hidden_windows_wait_until_they_show() {
        let mut s = sched();
        walked(&mut s, 1);
        s.set_visible(1, false);
        s.event(1, REORDER, t(1000));
        assert_eq!(s.next(t(5000)), None);
        s.set_visible(1, true);
        assert_eq!(s.next(t(5000)), Some(1));
    }

    #[test]
    fn the_foreground_window_goes_first() {
        let mut s = sched();
        walked(&mut s, 1);
        walked(&mut s, 2);
        s.event(1, REORDER, t(1000));
        s.event(2, REORDER, t(1100));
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
        s.finished(1, Walked::Changed);
        s.request(1, t(2000));
        assert_eq!(s.due_at(1), Some(t(2000)));
    }

    #[test]
    fn next_wake_is_the_earliest_due_time() {
        let mut s = sched();
        walked(&mut s, 1);
        walked(&mut s, 2);
        s.event(1, REORDER, t(3000));
        s.event(2, REORDER, t(2000));
        assert_eq!(s.next_wake(), Some(t(2150)));
    }

    #[test]
    fn removed_windows_are_forgotten() {
        let mut s = sched();
        walked(&mut s, 1);
        s.set_foreground(Some(1));
        s.remove(1);
        s.event(1, REORDER, t(1000));
        assert!(!s.contains(1));
        assert_eq!(s.next_wake(), None);
    }

    /// A window that raises `kinds` once a second from 10 s on, with every
    /// walk it is due finding nothing new: at least `n` ticks, and up to the
    /// walk after that. Returns when each walk started, in ms. Nothing is
    /// pending afterwards.
    fn ticking(n: u64, kinds: &[u32]) -> (Scheduler<u32>, Vec<u64>) {
        ticking_in(sched(), n, kinds)
    }

    /// The same, with the scheduler given.
    fn ticking_in(mut s: Scheduler<u32>, n: u64, kinds: &[u32]) -> (Scheduler<u32>, Vec<u64>) {
        walked(&mut s, 1);
        let mut walks = Vec::new();
        for i in 0.. {
            let at = 10_000 + i * 1000;
            for &kind in kinds {
                s.event(1, kind, t(at));
            }
            let due = s.due_at(1).map_or(u64::MAX, |d| d.0 / MS);
            // A later one is still due after the next tick.
            if due < at + 1000 {
                s.started(1, t(due));
                s.finished(1, Walked::Same);
                walks.push(due);
                if i + 1 >= n {
                    break;
                }
            }
        }
        (s, walks)
    }

    /// The same, and when its last walk started.
    fn ticked(n: u64, kinds: &[u32]) -> (Scheduler<u32>, u64) {
        let (s, walks) = ticking(n, kinds);
        (s, walks.last().copied().unwrap_or(0))
    }

    #[test]
    fn a_page_that_ticks_for_nothing_is_walked_less_and_less() {
        let (_, walks) = ticking(60, &[NAMECHANGE]);
        assert!(walks.len() <= 13, "{walks:?}");
        let gaps: Vec<u64> = walks.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.is_sorted(), "{gaps:?}");
        assert_eq!(gaps.last(), Some(&10_000), "{gaps:?}");
    }

    #[test]
    fn the_default_calm_gap_is_three_seconds_and_ten_for_renames() {
        assert_eq!(Policy::default().max_calm_gap, Duration::from_secs(3));
        assert_eq!(Policy::default().max_rename_gap, Duration::from_secs(10));
    }

    /// The largest gap between two walks of a page that ticks with `kinds`,
    /// under the default policy.
    fn largest_default_gap(kinds: &[u32]) -> u64 {
        let (_, walks) = ticking_in(Scheduler::new(Policy::default()), 60, kinds);
        walks.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0)
    }

    #[test]
    fn a_page_that_only_renames_waits_up_to_ten_seconds() {
        assert_eq!(largest_default_gap(&[NAMECHANGE]), 10_000);
    }

    #[test]
    fn a_page_that_renames_and_more_waits_up_to_three() {
        assert_eq!(largest_default_gap(&[NAMECHANGE, REORDER]), 3000);
        assert_eq!(largest_default_gap(&[REORDER]), 3000);
    }

    /// The same while idle, for 150 ticks: the scheduler, and the gaps
    /// between its walks.
    fn idle_ticking(kinds: &[u32]) -> (Scheduler<u32>, Vec<u64>) {
        let mut s = Scheduler::new(Policy::default());
        s.set_idle(true);
        let (s, walks) = ticking_in(s, 150, kinds);
        let gaps = walks.windows(2).map(|w| w[1] - w[0]).collect();
        (s, gaps)
    }

    #[test]
    fn while_idle_a_calm_page_waits_up_to_thirty_seconds() {
        assert_eq!(Policy::default().idle_calm_gap, Duration::from_secs(30));
        for kinds in [&[REORDER][..], &[NAMECHANGE], &[NAMECHANGE, REORDER]] {
            let (_, gaps) = idle_ticking(kinds);
            assert!(gaps.is_sorted(), "{gaps:?}");
            assert_eq!(gaps.last(), Some(&30_000), "{kinds:?}: {gaps:?}");
        }
    }

    #[test]
    fn idle_doesnt_slow_the_first_walks_or_an_unusual_event() {
        let (mut s, gaps) = idle_ticking(&[REORDER]);
        assert_eq!(gaps[..3], [1000, 1000, 1000], "{gaps:?}");
        let last = s.slots[&1].last_start.map_or(0, |t| t.0 / MS);
        s.event(1, SHOW, t(last + 2000));
        assert_eq!(s.due_at(1), Some(t(last + 2150)));
    }

    #[test]
    fn back_from_idle_the_usual_cap_holds_at_once() {
        let (mut s, _) = idle_ticking(&[REORDER]);
        let last = s.slots[&1].last_start.map_or(0, |t| t.0 / MS);
        s.set_idle(false);
        s.event(1, REORDER, t(last + 1000));
        assert_eq!(s.due_at(1), Some(t(last + 3000)));
    }

    #[test]
    fn while_idle_a_change_doesnt_bring_back_the_normal_pace() {
        for idle in [true, false] {
            let (mut s, _) = idle_ticking(&[REORDER]);
            let last = s.slots[&1].last_start.map_or(0, |t| t.0 / MS);
            s.set_idle(idle);
            s.event(1, SHOW, t(last + 40_000));
            let start = last + 40_150;
            assert_eq!(s.due_at(1), Some(t(start)), "an unusual event, at once");
            s.started(1, t(start));
            s.finished(1, Walked::Changed);
            s.event(1, REORDER, t(start + 1000));
            let due = if idle { start + 30_000 } else { start + 1150 };
            assert_eq!(s.due_at(1), Some(t(due)), "idle: {idle}");
        }
    }

    #[test]
    fn another_kind_on_a_page_that_only_renames_is_walked_at_once() {
        let policy = Policy::default();
        let (mut s, walks) = ticking_in(Scheduler::new(policy), 60, &[NAMECHANGE]);
        let last = walks.last().copied().unwrap_or(0);
        s.event(1, NAMECHANGE, t(last + 2000));
        assert_eq!(s.due_at(1), Some(t(last + 10_000)), "a rename waits");
        s.event(1, SHOW, t(last + 2100));
        assert_eq!(s.due_at(1), Some(t(last + 2250)));
    }

    #[test]
    fn its_first_walks_are_at_the_normal_pace() {
        let (_, walks) = ticking(4, &[NAMECHANGE]);
        assert_eq!(walks, [10_150, 11_150, 12_150, 13_150]);
    }

    #[test]
    fn another_kind_of_event_is_walked_at_the_normal_pace() {
        let (mut s, last) = ticked(60, &[NAMECHANGE]);
        s.event(1, NAMECHANGE, t(last + 2000));
        assert_eq!(s.due_at(1), Some(t(last + 10_000)), "a tick waits");
        s.event(1, FOCUS, t(last + 2100));
        assert_eq!(s.due_at(1), Some(t(last + 2250)));
    }

    #[test]
    fn a_burst_of_the_usual_kinds_is_walked_at_the_normal_pace() {
        let (mut s, last) = ticked(60, &[NAMECHANGE, REORDER, SHOW]);
        for _ in 0..7 {
            s.event(1, REORDER, t(last + 2000));
        }
        assert_eq!(s.due_at(1), Some(t(last + 10_000)), "7 isn't, after 3");
        s.event(1, REORDER, t(last + 2010));
        assert_eq!(s.due_at(1), Some(t(last + 2160)), "8 is");
    }

    #[test]
    fn events_spread_out_are_no_burst() {
        let (mut s, last) = ticked(60, &[NAMECHANGE]);
        for i in 0..6 {
            s.event(1, NAMECHANGE, t(last + 1000 + i * 400));
        }
        assert_eq!(s.due_at(1), Some(t(last + 10_000)));
    }

    #[test]
    fn a_large_burst_is_always_worth_a_walk() {
        // Forty events at once that led to nothing don't make 40 usual.
        let (mut s, last) = ticked(30, &[REORDER; 40]);
        for _ in 0..20 {
            s.event(1, REORDER, t(last + 1000));
        }
        assert_eq!(s.due_at(1), Some(t(last + 1150)));
    }

    #[test]
    fn a_change_brings_back_the_normal_pace() {
        let (mut s, last) = ticked(60, &[NAMECHANGE]);
        s.event(1, NAMECHANGE, t(last + 1000));
        s.started(1, t(last + 10_000));
        s.finished(1, Walked::Changed);
        s.event(1, NAMECHANGE, t(last + 11_000));
        assert_eq!(s.due_at(1), Some(t(last + 11_150)));
    }

    #[test]
    fn a_change_that_looks_like_a_tick_waits_no_longer_than_the_cap() {
        let (mut s, last) = ticked(600, &[NAMECHANGE]);
        s.event(1, NAMECHANGE, t(last + 1));
        assert_eq!(s.due_at(1), Some(t(last + 10_000)));
    }

    #[test]
    fn a_change_of_size_is_never_usual() {
        let (mut s, mut last) = ticked(60, &[NAMECHANGE]);
        for _ in 0..5 {
            s.resized(1, t(last + 1000));
            assert_eq!(s.due_at(1), Some(t(last + 1150)));
            s.started(1, t(last + 1150));
            s.finished(1, Walked::Same);
            last += 1150;
        }
    }

    #[test]
    fn a_request_doesnt_wait_for_a_calm_window() {
        let (mut s, last) = ticked(60, &[NAMECHANGE]);
        s.event(1, NAMECHANGE, t(last + 1000));
        s.request(1, t(last + 1200));
        assert_eq!(s.due_at(1), Some(t(last + 1000)));
    }

    #[test]
    fn a_poll_is_walked_after_the_gap_and_said_so() {
        let mut s = sched();
        walked(&mut s, 1);
        assert!(!s.is_pending(1));
        s.poll(1, t(200));
        assert!(s.is_pending(1));
        assert_eq!(s.due_at(1), Some(t(500)));
        assert_eq!(s.started(1, t(500)).map(|w| w.reason), Some(Reason::Poll));
        assert!(!s.is_pending(1));
    }

    #[test]
    fn walks_without_events_dont_calm_a_window() {
        let mut s = sched();
        walked(&mut s, 1);
        for i in 1..10 {
            s.request(1, t(i * 1000));
            s.started(1, t(i * 1000));
            s.finished(1, Walked::Same);
        }
        s.event(1, NAMECHANGE, t(11_000));
        s.started(1, t(11_150));
        s.finished(1, Walked::Same);
        s.event(1, NAMECHANGE, t(11_200));
        assert_eq!(s.due_at(1), Some(t(11_650)), "the usual gap");
    }
}
