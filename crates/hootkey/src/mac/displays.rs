// SPDX-License-Identifier: GPL-3.0-or-later
//! Display changes: docking, undocking, resolution and scale. macOS posts
//! `NSApplicationDidChangeScreenParametersNotification` for each, several
//! in a row when docking, so the app acts [`SETTLE`] after the last one, as
//! on Windows and in Spike J (M3.md, Overlay). What it does then is
//! `crate::displays`.

#![forbid(unsafe_code)]

use std::time::Duration;

/// How long after the last change the app acts.
pub const SETTLE: Duration = Duration::from_millis(500);

/// Tells the last change of a burst from the ones before it.
#[derive(Debug, Default)]
pub struct Settle {
    latest: u64,
}

impl Settle {
    /// A change came; its number.
    pub fn change(&mut self) -> u64 {
        self.latest += 1;
        self.latest
    }

    /// Whether change `n` is still the latest, so it's time to act.
    pub fn is_latest(&self, n: u64) -> bool {
        n == self.latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_change_of_a_burst_acts() {
        let mut settle = Settle::default();
        let first = settle.change();
        let second = settle.change();
        let third = settle.change();
        assert!(!settle.is_latest(first));
        assert!(!settle.is_latest(second));
        assert!(settle.is_latest(third));
        let fourth = settle.change();
        assert!(!settle.is_latest(third), "a later change wins");
        assert!(settle.is_latest(fourth));
    }
}
