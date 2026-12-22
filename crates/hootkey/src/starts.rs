// SPDX-License-Identifier: GPL-3.0-or-later
//! When hints that couldn't start are tried again. The reason may pass by
//! itself: with Caps Lock as the hotkey, the Mac's hints need a keyboard to
//! remap (D-072), and one that is connected later tells nobody. On Windows, a
//! start after a display change once failed for what soon passed, and the
//! hints were gone for about 5 waking hours (D-059).
//!
//! The waits double from [`FIRST_WAIT`] to [`LONGEST_WAIT`]. Most tries start
//! an accessibility worker, so one isn't made every second. The longest is
//! still short, as whoever connects a keyboard waits for the hints. A display
//! change, a reload and the end of a pause have them tried at once, and on
//! Windows an unlock.
//!
//! Each app looks once a second whether a try is due. It makes none then while
//! the hints are paused or the screen is locked, and on the Mac, while the
//! displays sleep or without Accessibility.

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// The starts that failed since the hints last ran.
#[derive(Debug, Default)]
pub struct Starts(Option<Failed>);

#[derive(Debug)]
struct Failed {
    why: String,
    /// When to try again.
    due: Instant,
    /// After the next failure.
    wait: Duration,
}

impl Starts {
    /// A start failed at `now`. True if that is news for the log: the one
    /// before worked, or failed for another reason.
    pub fn failed(&mut self, now: Instant, why: &str) -> bool {
        let before = self.0.take().filter(|f| f.why == why);
        let news = before.is_none();
        let wait = before.map_or(FIRST_WAIT, |f| f.wait);
        self.0 = Some(Failed {
            why: why.into(),
            due: now + wait,
            wait: (wait * 2).min(LONGEST_WAIT),
        });
        news
    }

    /// The hints started, or the user asks for them, as with a reload: the
    /// next failure is news, and the waits start over.
    pub fn reset(&mut self) {
        self.0 = None;
    }

    /// Whether to try again at `now`.
    pub fn again(&self, now: Instant) -> bool {
        self.0.as_ref().is_some_and(|f| now >= f.due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seconds at which a start is tried, and those with a line in the
    /// log, if each fails for `why` and the app looks every second.
    fn failing(starts: &mut Starts, from: Instant, why: &str, seconds: u64) -> (Vec<u64>, usize) {
        let (mut tried, mut lines) = (Vec::new(), 0);
        for at in 1..=seconds {
            let now = from + Duration::from_secs(at);
            if starts.again(now) {
                tried.push(at);
                lines += usize::from(starts.failed(now, why));
            }
        }
        (tried, lines)
    }

    #[test]
    fn a_failed_start_is_tried_again_at_longer_and_longer_waits_up_to_a_minute() {
        let start = Instant::now();
        let mut starts = Starts::default();
        assert!(!starts.again(start), "none failed");
        assert!(starts.failed(start, "no keyboard"));
        let (tried, lines) = failing(&mut starts, start, "no keyboard", 300);
        assert_eq!(tried, [5, 15, 35, 75, 135, 195, 255]);
        assert_eq!(lines, 0, "the first had it");
    }

    /// As at a display change or an unlock.
    #[test]
    fn a_start_that_fails_between_two_tries_takes_the_place_of_the_next() {
        let start = Instant::now();
        let mut starts = Starts::default();
        starts.failed(start, "no keyboard");
        let between = start + Duration::from_secs(3);
        assert!(!starts.failed(between, "no keyboard"), "no news");
        // The first one's try, 2 s later, isn't made too.
        let (tried, _) = failing(&mut starts, between, "no keyboard", 40);
        assert_eq!(tried, [10, 30]);
    }

    #[test]
    fn another_reason_is_news_and_the_waits_start_over() {
        let start = Instant::now();
        let mut starts = Starts::default();
        starts.failed(start, "no keyboard");
        failing(&mut starts, start, "no keyboard", 100);
        let later = start + Duration::from_secs(100);
        assert!(starts.failed(later, "no screens"));
        let (tried, _) = failing(&mut starts, later, "no screens", 40);
        assert_eq!(tried, [5, 15, 35]);
    }

    #[test]
    fn nothing_is_tried_once_the_hints_run_and_a_later_failure_is_news() {
        let start = Instant::now();
        let mut starts = Starts::default();
        starts.failed(start, "no keyboard");
        starts.reset();
        assert!(!starts.again(start + LONGEST_WAIT));
        assert!(starts.failed(start + LONGEST_WAIT, "no keyboard"));
    }
}
