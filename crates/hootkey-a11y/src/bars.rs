// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac's menu bar as the parts it is made of: the front app's menus and
//! each app's status items. One walk reads them all, each from the app that
//! owns it, and any of those can hang or not be ready yet.
//!
//! - [`Bars`] keeps what each part last held, so that one that can't be read
//!   keeps its items, and says when to ask for it again.
//! - [`Asking`] says which apps to ask whether they have status items at
//!   all, and when again.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::Duration;

use hootkey_core::Timestamp;

use crate::clickable::RawElement;
use crate::schedule::Policy;

/// One app's part.
#[derive(Clone, Debug, Default)]
struct Part {
    /// What its newest walk that ended found.
    raw: Vec<RawElement>,
    /// That walk reached the end.
    whole: bool,
    failures: u32,
    /// After a failure, when to ask for it again.
    again_at: Option<Timestamp>,
}

/// What each part of the menu bar last held. A part that fails keeps that,
/// and isn't asked for again before the backoff of a failed walk
/// ([`Policy::backoff`]) is over, however often the menu bar is walked: an
/// app that hangs costs a timeout each time.
#[derive(Clone, Debug)]
pub struct Bars<K> {
    backoff: Duration,
    max_backoff: Duration,
    /// The menu bar's parts now, in the order their elements are given.
    shown: Vec<K>,
    /// Also of the apps that were in front before: a hung one costs no
    /// timeout each time it is back.
    parts: HashMap<K, Part>,
}

impl<K: Copy + Eq + Hash> Bars<K> {
    pub fn new(policy: &Policy) -> Self {
        Self {
            backoff: policy.backoff,
            max_backoff: policy.max_backoff,
            shown: Vec::new(),
            parts: HashMap::new(),
        }
    }

    /// The menu bar is made of `parts` now. Gives those to read: all but
    /// the ones that failed too lately.
    pub fn show(&mut self, parts: Vec<K>, now: Timestamp) -> Vec<K> {
        self.shown = parts;
        let due = |k: &K| {
            let again_at = self.parts.get(k).and_then(|p| p.again_at);
            again_at.is_none_or(|t| t <= now)
        };
        self.shown.iter().copied().filter(due).collect()
    }

    /// `k` was read: `raw` is all it holds, if `whole`.
    pub fn read(&mut self, k: K, raw: Vec<RawElement>, whole: bool) {
        let part = Part {
            raw,
            whole,
            ..Part::default()
        };
        self.parts.insert(k, part);
    }

    /// `k` couldn't be read. It holds what it did.
    pub fn failed(&mut self, k: K, now: Timestamp) {
        let part = self.parts.entry(k).or_default();
        let doublings = part.failures.min(16);
        let wait = self
            .backoff
            .saturating_mul(1 << doublings)
            .min(self.max_backoff);
        part.failures = part.failures.saturating_add(1);
        part.again_at = Some(now.saturating_add(wait));
    }

    /// Forgets the parts of apps that ended.
    pub fn retain(&mut self, alive: impl Fn(&K) -> bool) {
        self.parts.retain(|k, _| alive(k));
    }

    /// The menu bar's elements: each part's newest.
    pub fn raw(&self) -> Vec<RawElement> {
        self.shown
            .iter()
            .filter_map(|k| self.parts.get(k))
            .flat_map(|p| p.raw.iter().copied())
            .collect()
    }

    /// Every part was read to its end the last time it was asked for.
    pub fn complete(&self) -> bool {
        self.shown.iter().all(|k| {
            self.parts
                .get(k)
                .is_some_and(|p| p.whole && p.failures == 0)
        })
    }

    /// When a part that failed can first be asked for again.
    pub fn again_at(&self) -> Option<Timestamp> {
        self.shown
            .iter()
            .filter_map(|k| self.parts.get(k)?.again_at)
            .min()
    }
}

/// An app that has no status items, or doesn't say, is asked again this long
/// after the time before. One can make its icon a while after it starts, or
/// be too busy to answer until then. Then it is left alone: an ask is one
/// message, but there are helper processes by the dozen that never have any.
pub const ASK_AGAIN: [Duration; 4] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
];

/// Which processes to ask whether they have status items, one at a time.
#[derive(Clone, Debug)]
pub struct Asking<K> {
    pending: Vec<K>,
    /// Every process seen, with how often it was asked again, and when it
    /// is next.
    seen: HashMap<K, (usize, Option<Timestamp>)>,
}

impl<K> Default for Asking<K> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            seen: HashMap::new(),
        }
    }
}

impl<K: Copy + Eq + Hash> Asking<K> {
    /// These processes run now. Those not seen before are to be asked if
    /// `is_app` says so, and the rest once their next ask is due.
    pub fn scan(&mut self, alive: &HashSet<K>, now: Timestamp, is_app: impl Fn(K) -> bool) {
        self.seen.retain(|k, _| alive.contains(k));
        self.pending.retain(|k| alive.contains(k));
        for &k in alive {
            let (times, due) = match self.seen.get(&k) {
                None => (0, is_app(k)),
                Some(&(times, at)) => (times, at.is_some_and(|t| t <= now)),
            };
            if due {
                self.pending.push(k);
                let next = ASK_AGAIN.get(times).map(|&d| now.saturating_add(d));
                self.seen.insert(k, (times + 1, next));
            } else {
                self.seen.entry(k).or_insert((0, None));
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// The next process to ask.
    pub fn pop(&mut self) -> Option<K> {
        self.pending.pop()
    }

    /// `k` has status items, so it isn't asked again.
    pub fn has_some(&mut self, k: K) {
        if let Some((_, next)) = self.seen.get_mut(&k) {
            *next = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clickable::Kind;
    use crate::geom::ScreenRect;

    const MENUS: u32 = 1;
    const WIFI: u32 = 2;
    const HUNG: u32 = 3;

    fn t(secs: u64) -> Timestamp {
        Timestamp(secs * 1_000_000_000)
    }

    fn item(x: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(x, 0, x + 20, 24),
            kind: Kind::Text,
            enabled: true,
            has_action: false,
        }
    }

    fn lefts(b: &Bars<u32>) -> Vec<i32> {
        b.raw().iter().map(|e| e.bounds.left).collect()
    }

    fn bars() -> Bars<u32> {
        Bars::new(&Policy::default())
    }

    #[test]
    fn a_part_that_fails_keeps_its_items_and_is_asked_again() {
        let mut b = bars();
        assert_eq!(b.show(vec![MENUS, WIFI], t(0)), [MENUS, WIFI]);
        b.read(MENUS, vec![item(10), item(40)], true);
        b.read(WIFI, vec![item(900)], true);
        assert!(b.complete());
        assert_eq!(b.again_at(), None);

        // The front app hangs while its status items are read.
        assert_eq!(b.show(vec![MENUS, WIFI], t(100)), [MENUS, WIFI]);
        b.failed(MENUS, t(102));
        b.read(WIFI, vec![item(910)], true);
        assert_eq!(lefts(&b), [10, 40, 910]);
        assert!(!b.complete());
        assert_eq!(b.again_at(), Some(t(107)));

        assert_eq!(b.show(vec![MENUS, WIFI], t(107)), [MENUS, WIFI]);
        b.read(MENUS, vec![item(12)], true);
        b.read(WIFI, vec![item(910)], true);
        assert_eq!(lefts(&b), [12, 910]);
        assert!(b.complete());
        assert_eq!(b.again_at(), None);
    }

    #[test]
    fn a_part_never_read_is_missing_not_complete() {
        let mut b = bars();
        b.show(vec![MENUS, WIFI], t(0));
        b.failed(MENUS, t(2));
        b.read(WIFI, vec![item(900)], true);
        assert_eq!(lefts(&b), [900]);
        assert!(!b.complete());
        // Without any menus at all, there is nothing missing.
        b.read(MENUS, vec![], true);
        assert!(b.complete());
    }

    #[test]
    fn a_hung_app_is_asked_less_and_less_however_often_the_front_app_changes() {
        let mut b = bars();
        let mut asked = Vec::new();
        // The front app changes every second, and is the hung one itself
        // every other time.
        for s in 0..200 {
            let front = if s % 2 == 0 { HUNG } else { MENUS };
            for k in b.show(vec![front, HUNG + 1], t(s)) {
                match k {
                    MENUS => b.read(k, vec![item(10)], true),
                    _ => {
                        asked.push((k, s));
                        b.failed(k, t(s));
                    }
                }
            }
        }
        let of = |app| -> Vec<u64> {
            let its = asked.iter().filter(|(k, _)| *k == app);
            its.map(|&(_, s)| s).collect()
        };
        // 5, 10, 20, 40 and 60 s apart, at its next turn in front.
        assert_eq!(of(HUNG), [0, 6, 16, 36, 76, 136, 196]);
        assert_eq!(of(HUNG + 1), [0, 5, 15, 35, 75, 135, 195]);
    }

    #[test]
    fn only_the_parts_in_the_menu_bar_now_count() {
        let mut b = bars();
        b.show(vec![HUNG], t(0));
        b.failed(HUNG, t(0));
        b.show(vec![MENUS], t(1));
        b.read(MENUS, vec![item(10)], true);
        assert!(b.complete());
        assert_eq!(b.again_at(), None);
        // A walk cut short is kept, and says so.
        b.read(MENUS, vec![item(10)], false);
        assert!(!b.complete());
        assert_eq!(b.again_at(), None);

        // Its app ended, and another got its number.
        b.show(vec![HUNG], t(2));
        assert_eq!(b.again_at(), Some(t(5)));
        b.retain(|&k| k != HUNG);
        assert_eq!(b.show(vec![HUNG], t(2)), [HUNG]);
    }

    /// When each scan, 10 s apart, has process 7 asked.
    fn asked_at(a: &mut Asking<u32>, secs: std::ops::Range<u64>) -> Vec<u64> {
        let alive = HashSet::from([7]);
        let mut at = Vec::new();
        for s in secs.step_by(10) {
            a.scan(&alive, t(s), |_| true);
            while let Some(k) = a.pop() {
                assert_eq!(k, 7);
                at.push(s);
            }
        }
        at
    }

    #[test]
    fn an_app_without_status_items_is_asked_a_few_more_times() {
        let mut a = Asking::default();
        assert_eq!(asked_at(&mut a, 0..5000), [0, 10, 40, 160, 760]);
    }

    #[test]
    fn an_app_that_has_some_isnt_asked_again() {
        let mut a = Asking::default();
        assert_eq!(asked_at(&mut a, 0..10), [0]);
        a.has_some(7);
        assert_eq!(asked_at(&mut a, 10..5000), [0; 0]);
    }

    #[test]
    fn only_apps_are_asked_and_one_that_ended_is_forgotten() {
        let mut a = Asking::default();
        let mut looked = 0;
        let alive = HashSet::from([7, 8]);
        for s in [0, 10] {
            let count = std::cell::Cell::new(0);
            a.scan(&alive, t(s), |k| {
                count.set(count.get() + 1);
                k == 7
            });
            looked += count.get();
        }
        assert_eq!(looked, 2, "each is looked up once");
        assert_eq!((a.pop(), a.pop()), (Some(7), Some(7)));
        assert!(a.is_empty());

        // Ended with an ask waiting. Another process gets its number.
        a.scan(&alive, t(40), |_| true);
        assert!(!a.is_empty());
        a.scan(&HashSet::from([8]), t(50), |_| true);
        assert!(a.is_empty());
        assert_eq!(asked_at(&mut a, 60..70), [60]);
    }
}
