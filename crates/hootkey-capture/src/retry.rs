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
}

impl Retry {
    pub const FAST: Duration = Duration::from_millis(20);
    pub const FAST_FOR: Duration = Duration::from_millis(500);
    pub const SLOW: Duration = Duration::from_millis(250);

    /// Access was lost at `now`; the first try is due at once.
    pub fn new(now: Instant) -> Self {
        Self {
            lost: now,
            next: now,
            tries: 0,
        }
    }

    pub fn due(&self, now: Instant) -> bool {
        now >= self.next
    }

    /// How long until the next try, zero if it is due.
    pub fn wait(&self, now: Instant) -> Duration {
        self.next.saturating_duration_since(now)
    }

    /// A try at `now` failed.
    pub fn failed(&mut self, now: Instant) {
        self.tries += 1;
        let gap = if now.saturating_duration_since(self.lost) < Self::FAST_FOR {
            Self::FAST
        } else {
            Self::SLOW
        };
        self.next = now + gap;
    }

    /// Tries that failed so far.
    pub fn tries(&self) -> u32 {
        self.tries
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
    fn a_late_failure_waits_long() {
        let t0 = Instant::now();
        let mut r = Retry::new(t0);
        let late = t0 + Duration::from_secs(3);
        r.failed(late);
        assert_eq!(r.wait(late), Retry::SLOW);
        assert_eq!(r.lost_for(late), Duration::from_secs(3));
    }
}
