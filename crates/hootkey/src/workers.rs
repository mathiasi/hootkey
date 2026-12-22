// SPDX-License-Identifier: GPL-3.0-or-later
//! What an app does once accessibility's worker or a thread of vision's
//! panicked. That ends the one thread alone: the hotkey still works, on what
//! was found before, so hints go missing or end up out of place, and nothing
//! says so.
//!
//! Each app looks for it once a minute and restarts the hints, as after a
//! display change. A worker that panics each time would have them restart
//! every minute, so within [`RESTART_GAP`] of such a restart the tray says it
//! instead, and the next restart waits for the gap to pass.
//!
//! A gaze thread that panicked is started again alone, by the same rule with a
//! gap of its own ([`Restarts::gaze_panicked`], D-dpway): without it the cursor
//! picks the monitor, and the hints need no restart. If none can start, it is
//! tried again after each gap, as the one that panicked stays to be found.
//!
//! A restart can fail, and then there are no hints at all, where old ones
//! still worked before it. Nobody asked for it, so it is tried again: on
//! Windows as often as a worker that panics each time, and on the Mac as any
//! start that failed ([`crate::starts`]). A display change tries any start
//! that failed again, at once and whatever the cause ([`crate::displays`]).

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// The least time between two restarts for a worker that panicked.
const RESTART_GAP: Duration = Duration::from_secs(10 * 60);

/// What to do about a worker that panicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Restart,
    /// Say so on the tray. The app asks again a minute later.
    Show,
}

/// The restarts made for a worker that panicked. The hints' and gaze's are
/// counted apart.
#[derive(Debug, Default)]
pub struct Restarts {
    last: Option<Instant>,
    /// The last one failed, and nothing else has started the hints since.
    failed: bool,
}

impl Restarts {
    /// The gaze thread was found panicked at `now`: nothing to do while gaze
    /// is off, as its next switch or calibration starts another at once.
    pub fn gaze_panicked(&mut self, on: bool, now: Instant) -> Option<Next> {
        on.then(|| self.panicked(now))
    }

    /// A worker was found panicked at `now`.
    pub fn panicked(&mut self, now: Instant) -> Next {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < RESTART_GAP)
        {
            return Next::Show;
        }
        self.last = Some(now);
        Next::Restart
    }

    /// Whether the hints run, after a restart or at a later look.
    pub fn ended(&mut self, running: bool) {
        self.failed = !running;
    }

    /// The hints are off at `now`, though nothing keeps them off: whether to
    /// start them again, as the restart for a panic failed and the gap since
    /// has passed.
    #[cfg_attr(
        target_os = "macos",
        allow(dead_code, reason = "the Mac tries any start again")
    )]
    pub fn again(&mut self, now: Instant) -> bool {
        self.failed && self.panicked(now) == Next::Restart
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_that_panics_each_time_is_restarted_once_a_gap() {
        let mut restarts = Restarts::default();
        let start = Instant::now();
        // Found panicked at each look, once a minute for an hour.
        let restarted: Vec<u64> = (0..60)
            .filter(|m| restarts.panicked(start + Duration::from_secs(60 * m)) == Next::Restart)
            .collect();
        assert_eq!(restarted, [0, 10, 20, 30, 40, 50]);
    }

    #[test]
    fn a_gaze_thread_that_panics_each_time_is_restarted_once_a_gap_while_gaze_is_on() {
        let mut restarts = Restarts::default();
        let start = Instant::now();
        // Off for the first five minutes: that uses up no restart.
        let looks: Vec<_> = (0..30)
            .map(|m| restarts.gaze_panicked(m >= 5, start + Duration::from_secs(60 * m)))
            .collect();
        assert_eq!(looks[..5], [None; 5]);
        for (m, look) in (5..).zip(&looks[5..]) {
            let expected = match m {
                5 | 15 | 25 => Next::Restart,
                _ => Next::Show,
            };
            assert_eq!(*look, Some(expected), "minute {m}");
        }
    }

    #[test]
    fn a_panic_long_after_the_last_restart_restarts_at_once() {
        let mut restarts = Restarts::default();
        let start = Instant::now();
        assert_eq!(restarts.panicked(start), Next::Restart);
        assert_eq!(restarts.panicked(start + RESTART_GAP), Next::Restart);
    }

    #[test]
    fn a_restart_that_failed_is_tried_again_once_a_gap_until_the_hints_run() {
        let mut restarts = Restarts::default();
        let start = Instant::now();
        let at = |m: u64| start + Duration::from_secs(60 * m);
        assert!(!restarts.again(at(0)), "nothing panicked");
        assert_eq!(restarts.panicked(at(0)), Next::Restart);
        restarts.ended(false);
        let mut tried = Vec::new();
        for m in 1..60 {
            if restarts.again(at(m)) {
                tried.push(m);
                restarts.ended(m == 30);
            }
        }
        assert_eq!(tried, [10, 20, 30]);
    }
}
