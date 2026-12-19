// SPDX-License-Identifier: GPL-3.0-or-later
//! When to try opening capture again after access was lost.

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// Tries every 20 ms for half a second after access is lost, then every
/// 250 ms, so a locked machine isn't busy retrying (PLAN.md, Capture). Spike
/// B had access back 23–199 ms after a desktop switch, retrying every 20 ms.
#[derive(Clone, Copy, Debug)]
pub struct Retry {
    lost: Instant,
    next: Instant,
    tries: u32,
    last_line: Option<Instant>,
}

impl Retry {
    pub const FAST: Duration = Duration::from_millis(20);
    pub const FAST_FOR: Duration = Duration::from_millis(500);
    pub const SLOW: Duration = Duration::from_millis(250);
    /// Between two lines in the log while the tries keep failing.
    pub const LINE_EVERY: Duration = Duration::from_secs(60);

    /// Access was lost at `now`; the first try is due at once.
    pub fn new(now: Instant) -> Self {
        Self {
            lost: now,
            next: now,
            tries: 0,
            last_line: None,
        }
    }

    /// The tries after a capture was lost at `now`. `opening` are those that
    /// opened it, if it was lost before it gave anything: that was one more
    /// that failed, so one that is lost each time isn't opened over and over
    /// without a gap.
    pub fn after_loss(opening: Option<Self>, now: Instant) -> Self {
        match opening {
            Some(mut r) => {
                r.failed(now);
                r
            }
            None => Self::new(now),
        }
    }

    pub fn due(&self, now: Instant) -> bool {
        now >= self.next
    }

    /// How long until the next try, zero if it is due.
    pub fn wait(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }

    /// A try failed, and ended at `now`: the next one is a gap away from
    /// there, so slow tries leave gaps too.
    pub fn failed(&mut self, now: Instant) {
        self.tries += 1;
        let gap = if self.lasting(now) {
            Self::SLOW
        } else {
            Self::FAST
        };
        self.next = now + gap;
    }

    /// Whether a failure at `now` gets a line in the log, and if so, it
    /// counts as written: the first does, and then at most one every
    /// [`Retry::LINE_EVERY`].
    pub fn gets_line(&mut self, now: Instant) -> bool {
        let gets = self
            .last_line
            .is_none_or(|last| now.saturating_duration_since(last) >= Self::LINE_EVERY);
        if gets {
            self.last_line = Some(now);
        }
        gets
    }

    /// Tries that failed so far.
    pub fn tries(&self) -> u32 {
        self.tries
    }

    /// Whether the tries have gone on for longer than a passing failure
    /// mostly lasts.
    pub fn lasting(&self, now: Instant) -> bool {
        self.lost_for(now) >= Self::FAST_FOR
    }

    /// Since access was lost.
    pub fn lost_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.lost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_try_is_at_once() {
        let t = Instant::now();
        let r = Retry::new(t);
        assert!(r.due(t));
        assert_eq!(r.wait(t), Duration::ZERO);
    }

    #[test]
    fn tries_are_20_ms_apart_for_half_a_second_then_250() {
        let t0 = Instant::now();
        let mut r = Retry::new(t0);
        let mut at = t0;
        let mut gaps = Vec::new();
        while at.duration_since(t0) < Duration::from_secs(2) {
            r.failed(at);
            let next = at + r.wait(at);
            gaps.push(next.duration_since(at));
            assert!(!r.due(at));
            assert!(r.due(next));
            at = next;
        }
        assert!(gaps[..25].iter().all(|&g| g == Retry::FAST));
        assert!(gaps[25..].iter().all(|&g| g == Retry::SLOW));
        // 25 fast tries in the first half second, then 6 slow ones.
        assert_eq!(gaps.len(), 31);
        assert_eq!(r.tries(), 31);
    }

    #[test]
    fn the_first_failure_gets_a_line_and_then_one_a_minute_does() {
        let t0 = Instant::now();
        let mut r = Retry::new(t0);
        let quarters = (0..=4 * 130).map(|i| Retry::SLOW * i);
        let lines: Vec<u64> = quarters
            .filter(|&at| r.gets_line(t0 + at))
            .map(|at| at.as_secs())
            .collect();
        assert_eq!(lines, [0, 60, 120]);
        // Access lost again later is news.
        assert!(Retry::new(t0 + Duration::from_secs(131)).gets_line(t0));
    }

    #[test]
    fn one_that_is_lost_as_soon_as_it_opens_leaves_the_same_gaps() {
        let t0 = Instant::now();
        let mut r = Retry::after_loss(None, t0);
        assert!(r.due(t0), "the first loss is tried at once");
        let (mut at, mut opened) = (t0, 0);
        while at.duration_since(t0) < Duration::from_secs(2) {
            assert!(r.due(at));
            opened += 1;
            r = Retry::after_loss(Some(r), at);
            at += r.wait(at);
        }
        assert_eq!((opened, r.tries()), (31, 31));
        assert_eq!(r.lost_for(at), at.duration_since(t0));
        assert!(r.lasting(t0 + Retry::FAST_FOR), "they count as one loss");
        assert!(!r.lasting(t0 + Retry::FAST_FOR - Retry::FAST));
    }

    #[test]
    fn a_late_failure_waits_long() {
        let t0 = Instant::now();
        let mut r = Retry::new(t0);
        let late = t0 + Duration::from_secs(3);
        r.failed(late);
        assert_eq!(r.wait(late), Retry::SLOW);
        assert_eq!(r.lost_for(late), Duration::from_secs(3));
    }
}
