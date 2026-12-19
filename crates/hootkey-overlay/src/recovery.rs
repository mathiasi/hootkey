// SPDX-License-Identifier: GPL-3.0-or-later
//! When an overlay whose device was lost makes a new one, and which frames
//! that couldn't be drawn get a line in the log.

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// When a lost device may be made again. At once the first time. After that
/// the wait doubles from [`Rebuilds::FIRST_WAIT`] to
/// [`Rebuilds::LONGEST_WAIT`], so a GPU that isn't back yet, or a device
/// lost again at once, doesn't cost a new device with each frame. A device
/// that lasted [`Rebuilds::HELD`] starts the waits over.
#[derive(Debug, Default)]
pub struct Rebuilds {
    last: Option<Instant>,
    /// From `last` until the next may be made.
    wait: Duration,
}

impl Rebuilds {
    pub const FIRST_WAIT: Duration = Duration::from_secs(1);
    pub const LONGEST_WAIT: Duration = Duration::from_secs(60);
    pub const HELD: Duration = Duration::from_secs(5 * 60);

    /// Whether to make one at `now`. If so, it counts as made.
    pub fn due(&mut self, now: Instant) -> bool {
        let since = self.last.map(|last| now.saturating_duration_since(last));
        if since.is_some_and(|s| s < self.wait) {
            return false;
        }
        self.wait = if since.is_some_and(|s| s < Self::HELD) {
            (self.wait * 2).min(Self::LONGEST_WAIT)
        } else {
            Self::FIRST_WAIT
        };
        self.last = Some(now);
        true
    }
}

/// Counts the frames that couldn't be drawn, for a line in the log at the
/// first and then at most one every [`Failures::LINE_EVERY`].
#[derive(Debug, Default)]
pub struct Failures {
    last_line: Option<Instant>,
    unlogged: u64,
}

impl Failures {
    pub const LINE_EVERY: Duration = Duration::from_secs(60);

    /// One more at `now`. If it gets a line, how many that line stands for:
    /// itself and those since the last line.
    pub fn count(&mut self, now: Instant) -> Option<u64> {
        self.unlogged += 1;
        if self
            .last_line
            .is_some_and(|last| now.saturating_duration_since(last) < Self::LINE_EVERY)
        {
            return None;
        }
        self.last_line = Some(now);
        Some(std::mem::take(&mut self.unlogged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seconds at which a device is made again, if it is found lost
    /// every 100 ms for `seconds`.
    fn remade(rebuilds: &mut Rebuilds, start: Instant, seconds: u64) -> Vec<f64> {
        (0..seconds * 10)
            .map(|i| Duration::from_millis(i * 100))
            .filter(|&at| rebuilds.due(start + at))
            .map(|at| at.as_secs_f64())
            .collect()
    }

    #[test]
    fn a_device_that_is_lost_each_time_is_made_again_ever_more_rarely() {
        let at = remade(&mut Rebuilds::default(), Instant::now(), 250);
        assert_eq!(
            at,
            [0.0, 1.0, 3.0, 7.0, 15.0, 31.0, 63.0, 123.0, 183.0, 243.0]
        );
    }

    #[test]
    fn a_device_that_lasted_starts_the_waits_over() {
        let mut rebuilds = Rebuilds::default();
        let start = Instant::now();
        assert_eq!(remade(&mut rebuilds, start, 10), [0.0, 1.0, 3.0, 7.0]);
        // The last one was made 7 s after `start`.
        let later = start + Duration::from_secs(7) + Rebuilds::HELD;
        assert_eq!(remade(&mut rebuilds, later, 5), [0.0, 1.0, 3.0]);
    }

    #[test]
    fn the_first_failure_gets_a_line_and_the_next_ones_share_one_a_minute() {
        let mut failures = Failures::default();
        let start = Instant::now();
        let lines: Vec<(u64, u64)> = (0..130)
            .filter_map(|s| Some((s, failures.count(start + Duration::from_secs(s))?)))
            .collect();
        assert_eq!(lines, [(0, 1), (60, 60), (120, 60)]);
    }
}
