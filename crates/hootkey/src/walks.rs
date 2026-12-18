// SPDX-License-Identifier: GPL-3.0-or-later
//! The sums behind the accessibility provider's walk summary, which each
//! app logs once a minute: how often each kind of window was walked, how
//! long that took, and how often a walk found a change. What a kind is, and
//! the line's field names, are the app's own (`win/walks.rs`,
//! `mac/walks.rs`).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::Duration;

/// How a walk ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Walk {
    Done {
        took: Duration,
        clickable: usize,
        /// It found something new, moved or gone.
        changed: bool,
    },
    /// Stopped, to start again.
    #[cfg_attr(
        windows,
        allow(dead_code, reason = "Windows' walks aren't stopped for another")
    )]
    Again,
    /// Timed out, failed, or found no window.
    GaveUp,
}

#[derive(Clone, Debug, Default)]
struct Kind {
    ms: Vec<f64>,
    /// In the newest walk that was done.
    clickable: usize,
    changed: u32,
    notices: u32,
    gave_up: u32,
    again: u32,
}

/// The walks since the last summary, by kind.
#[derive(Debug)]
pub struct WalkStats<K> {
    kinds: BTreeMap<K, Kind>,
}

impl<K> Default for WalkStats<K> {
    fn default() -> Self {
        Self {
            kinds: BTreeMap::new(),
        }
    }
}

/// One kind's walks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Those that were done. The times are theirs, in whole ms.
    pub walks: usize,
    pub p50_ms: String,
    pub max_ms: String,
    pub clickable: usize,
    pub changed: u32,
    pub notices: u32,
    pub gave_up: u32,
    pub again: u32,
}

impl<K: Ord> WalkStats<K> {
    /// A walk of `kind`, with the `notices` of changes that came since the
    /// one before.
    pub fn add(&mut self, kind: K, notices: u32, walk: Walk) {
        let k = self.kinds.entry(kind).or_default();
        k.notices = k.notices.saturating_add(notices);
        match walk {
            Walk::Done {
                took,
                clickable,
                changed,
            } => {
                k.ms.push(took.as_secs_f64() * 1000.0);
                k.clickable = clickable;
                k.changed += u32::from(changed);
            }
            Walk::Again => k.again += 1,
            Walk::GaveUp => k.gave_up += 1,
        }
    }

    /// Each kind's summary since the last call, in order, then starts over.
    pub fn take(&mut self) -> impl Iterator<Item = (K, Summary)> + use<K> {
        std::mem::take(&mut self.kinds)
            .into_iter()
            .map(|(kind, k)| (kind, k.summary()))
    }
}

impl Kind {
    fn summary(mut self) -> Summary {
        self.ms.sort_by(f64::total_cmp);
        let p50 = self.ms.get(self.ms.len() / 2).copied().unwrap_or(0.0);
        let max = self.ms.last().copied().unwrap_or(0.0);
        Summary {
            walks: self.ms.len(),
            p50_ms: format!("{p50:.0}"),
            max_ms: format!("{max:.0}"),
            clickable: self.clickable,
            changed: self.changed,
            notices: self.notices,
            gave_up: self.gave_up,
            again: self.again,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(ms: u64, clickable: usize, changed: bool) -> Walk {
        Walk::Done {
            took: Duration::from_millis(ms),
            clickable,
            changed,
        }
    }

    #[test]
    fn each_kind_is_summed_up_apart_and_in_order() {
        let mut stats = WalkStats::default();
        stats.add("b", 2, done(30, 5, true));
        stats.add("a", 0, done(7, 1, false));
        stats.add("b", 1, done(10, 8, false));
        stats.add("b", 0, done(20, 6, true));
        let all: Vec<_> = stats.take().collect();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].0, all[0].1.walks), ("a", 1));
        assert_eq!(
            all[1],
            (
                "b",
                Summary {
                    walks: 3,
                    p50_ms: "20".into(),
                    max_ms: "30".into(),
                    // The newest walk's, not the most.
                    clickable: 6,
                    changed: 2,
                    notices: 3,
                    gave_up: 0,
                    again: 0,
                }
            )
        );
    }

    #[test]
    fn walks_that_were_not_done_count_without_a_time() {
        let mut stats = WalkStats::default();
        stats.add((), 4, Walk::GaveUp);
        stats.add((), 1, Walk::Again);
        stats.add((), 0, Walk::Again);
        let (_, s) = stats.take().next().unwrap();
        assert_eq!((s.walks, s.gave_up, s.again, s.notices), (0, 1, 2, 5));
        assert_eq!((s.p50_ms.as_str(), s.max_ms.as_str()), ("0", "0"));
    }

    #[test]
    fn a_summary_starts_over() {
        let mut stats = WalkStats::default();
        stats.add("a", 1, done(1, 1, true));
        assert_eq!(stats.take().count(), 1);
        assert_eq!(stats.take().count(), 0);
    }
}
