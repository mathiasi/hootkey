// SPDX-License-Identifier: GPL-3.0-or-later
//! When vision that couldn't start with the hints is tried again, while those
//! hints run without it, or without it on a monitor that couldn't be captured.
//! A start in the middle of a graphics driver update or a display change can
//! fail for something that is over a moment later.
//!
//! The waits double from [`FIRST_WAIT`] to [`LONGEST_WAIT`], as some outputs
//! can't be captured at all. A display change has the next try made at once,
//! and the waits start over. How a try is made is the app's (`win/mod.rs`).

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// From the start that failed to the first try.
const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);
/// The least time between two lines in the log.
const LINE_EVERY: Duration = Duration::from_secs(60);

/// The tries since vision couldn't start with the hints.
#[derive(Debug)]
pub struct VisionTries {
    due: Instant,
    /// After the next failure.
    wait: Duration,
    /// The displays changed since the newest try began, so it may have failed
    /// for what is over now.
    changed: bool,
    failed: u32,
    last_line: Instant,
}

impl VisionTries {
    /// The start with the hints failed at `now`, which got a line in the log.
    pub fn new(now: Instant) -> Self {
        Self {
            due: now + FIRST_WAIT,
            wait: FIRST_WAIT * 2,
            changed: false,
            failed: 1,
            last_line: now,
        }
    }

    /// Whether to begin a try at `now`, which then counts as begun. Only
    /// `wanted` vision is tried: not switched off in the settings or paused.
    pub fn begin(&mut self, now: Instant, wanted: bool) -> bool {
        let begin = wanted && now >= self.due;
        if begin {
            self.changed = false;
        }
        begin
    }

    /// The displays changed, though they may be the same ones now. The app says
    /// it for light and dark mode too, which reach it the same way.
    pub fn displays_changed(&mut self, now: Instant) {
        self.changed = true;
        self.due = now;
        self.wait = FIRST_WAIT;
    }

    /// The try that was begun failed. If it gets a line in the log: how many
    /// have failed, the start with the hints included.
    pub fn failed(&mut self, now: Instant) -> Option<u32> {
        self.failed += 1;
        if !self.changed {
            self.due = now + self.wait;
            self.wait = (self.wait * 2).min(LONGEST_WAIT);
        }
        if now.saturating_duration_since(self.last_line) < LINE_EVERY {
            return None;
        }
        self.last_line = now;
        Some(self.failed)
    }

    /// How many failed, the start with the hints included.
    pub fn failures(&self) -> u32 {
        self.failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// The seconds at which a try is made, and those with a line, if each
    /// fails at once and the app looks every second.
    fn failing(tries: &mut VisionTries, start: Instant, seconds: u64) -> (Vec<u64>, Vec<u64>) {
        let (mut made, mut lines) = (Vec::new(), Vec::new());
        for at in 1..=seconds {
            if tries.begin(start + s(at), true) {
                made.push(at);
                if tries.failed(start + s(at)).is_some() {
                    lines.push(at);
                }
            }
        }
        (made, lines)
    }

    #[test]
    fn the_waits_double_up_to_ten_minutes() {
        let start = Instant::now();
        let (made, lines) = failing(&mut VisionTries::new(start), start, 2500);
        assert_eq!(made, [5, 15, 35, 75, 155, 315, 635, 1235, 1835, 2435]);
        // The start with the hints had a line, so the first minute has none.
        assert_eq!(lines, made[3..]);
    }

    #[test]
    fn a_display_change_has_it_tried_at_once_and_the_waits_start_over() {
        let start = Instant::now();
        let mut tries = VisionTries::new(start);
        failing(&mut tries, start, 700);
        let change = start + s(700);
        tries.displays_changed(change);
        assert!(tries.begin(change, true));
        tries.failed(change);
        let (made, _) = failing(&mut tries, change, 40);
        assert_eq!(made, [5, 15, 35]);
    }

    #[test]
    fn a_display_change_during_a_try_has_another_made_once_it_failed() {
        let start = Instant::now();
        let mut tries = VisionTries::new(start);
        assert!(tries.begin(start + s(5), true));
        tries.displays_changed(start + s(6));
        tries.failed(start + s(7));
        assert!(tries.begin(start + s(7), true));
        // Nothing changed during this one.
        tries.failed(start + s(8));
        assert!(!tries.begin(start + s(12), true));
        assert!(tries.begin(start + s(13), true));
    }

    #[test]
    fn vision_that_is_off_or_paused_is_not_tried() {
        let start = Instant::now();
        let mut tries = VisionTries::new(start);
        tries.displays_changed(start);
        assert!((0..10_000).all(|at| !tries.begin(start + s(at), false)));
        // Switched on again.
        assert!(tries.begin(start + s(10_000), true));
    }

    #[test]
    fn the_log_gets_at_most_a_line_a_minute_also_if_the_displays_keep_changing() {
        let start = Instant::now();
        let mut tries = VisionTries::new(start);
        let (mut made, mut lines) = (0, Vec::new());
        for at in 1..=200 {
            tries.displays_changed(start + s(at));
            assert!(tries.begin(start + s(at), true));
            made += 1;
            if let Some(failed) = tries.failed(start + s(at)) {
                lines.push((at, failed));
            }
        }
        assert_eq!(made, 200);
        assert_eq!(lines, [(60, 61), (120, 121), (180, 181)]);
        assert_eq!(tries.failures(), 201);
    }
}
