// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::OnceLock;
use std::time::{Duration, Instant};

static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Monotonic nanoseconds since the process's first timestamp.
///
/// All latency marks (hook, capture, present) use this one clock so they can
/// be subtracted from each other. `Instant` is QPC-based on Windows; backends
/// that receive raw QPC values convert them against the same epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(pub u64);

impl Timestamp {
    pub fn now() -> Self {
        let epoch = *EPOCH.get_or_init(Instant::now);
        Self(u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX))
    }

    pub fn saturating_add(self, d: Duration) -> Self {
        let ns = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(ns))
    }

    /// Zero if `earlier` is actually later.
    pub fn duration_since(self, earlier: Timestamp) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    /// A raw performance-counter reading (QPC on Windows), as a timestamp.
    /// `anchor` is this clock's reading taken right next to the counter's
    /// `anchor_count`; `per_second` is the counter's frequency.
    pub fn from_counter(count: i64, anchor_count: i64, anchor: Timestamp, per_second: i64) -> Self {
        let ticks = i128::from(count) - i128::from(anchor_count);
        let ns = ticks * 1_000_000_000 / i128::from(per_second.max(1));
        let at = (i128::from(anchor.0) + ns).clamp(0, i128::from(u64::MAX));
        Self(u64::try_from(at).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_is_monotonic() {
        let a = Timestamp::now();
        let b = Timestamp::now();
        assert!(b >= a);
    }

    #[test]
    fn duration_since_a_later_timestamp_is_zero() {
        assert_eq!(Timestamp(5).duration_since(Timestamp(9)), Duration::ZERO);
    }

    #[test]
    fn counter_readings_convert_against_the_anchor() {
        // A 10 MHz counter: 25,000 ticks after the anchor is 2.5 ms later.
        let anchor = Timestamp(1_000_000_000);
        assert_eq!(
            Timestamp::from_counter(1_025_000, 1_000_000, anchor, 10_000_000),
            Timestamp(1_002_500_000)
        );
        // Before the anchor, and never below zero.
        assert_eq!(
            Timestamp::from_counter(990_000, 1_000_000, anchor, 10_000_000),
            Timestamp(999_000_000)
        );
        assert_eq!(
            Timestamp::from_counter(0, i64::MAX, anchor, 10_000_000),
            Timestamp(0)
        );
    }

    #[test]
    fn saturating_add_does_not_wrap() {
        assert_eq!(
            Timestamp(u64::MAX - 1).saturating_add(Duration::from_secs(1)),
            Timestamp(u64::MAX)
        );
    }
}
