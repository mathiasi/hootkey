// SPDX-License-Identifier: GPL-3.0-or-later
//! What an app does once accessibility's worker or vision's panicked. That
//! ends the worker's thread alone: the hotkey still works, on what was found
//! before, so hints go missing or end up out of place, and nothing says so.
//!
//! Each app looks for it once a minute and restarts the hints, as after a
//! display change. A worker that panics each time would have them restart
//! every minute, so within [`RESTART_GAP`] of such a restart the tray says it
//! instead, and the next restart waits for the gap to pass.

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

/// The restarts made for a worker that panicked.
#[derive(Debug, Default)]
pub struct Restarts {
    last: Option<Instant>,
}

impl Restarts {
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
    fn a_panic_long_after_the_last_restart_restarts_at_once() {
        let mut restarts = Restarts::default();
        let start = Instant::now();
        assert_eq!(restarts.panicked(start), Next::Restart);
        assert_eq!(restarts.panicked(start + RESTART_GAP), Next::Restart);
    }
}
