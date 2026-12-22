// SPDX-License-Identifier: GPL-3.0-or-later
//! Which apps are watched for notifications, and when to ask one again that
//! couldn't be watched in full: one that is still launching, or hung, gives
//! no answer yet.
//!
//! The worker keeps [`Watches`], which say when to try. The listener asks
//! the app, notes its [`Answers`] and reports how far it came ([`Watched`]).
//! Only the Mac needs this: on Windows, one hook hears every app.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::Duration;

use hootkey_core::Timestamp;

/// An app that isn't watched in full is asked again this long after its
/// first try ended, then after twice as long each time...
const FIRST_WAIT: Duration = Duration::from_secs(1);
/// ...up to this, as walks that fail back off
/// ([`Policy::max_backoff`](crate::schedule::Policy)). A try wakes the
/// listener and its report the worker, so an app that never answers costs
/// about two wakeups a minute. One that hangs also keeps the listener
/// waiting at each try for as long as a message may take, 2 s, and other
/// apps' notifications are heard only after it.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// An app that says it has none of the kinds may still be starting, so it
/// is tried this many times more: over about a minute, if it said so from
/// the first try.
const UNSUPPORTED_RETRIES: u32 = 6;

/// What came of asking an app for one kind of notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Added,
    /// The app doesn't have it.
    Unsupported,
    /// No answer, perhaps after waiting for one as long as a message may
    /// take. An app that hangs would give none for the other kinds either.
    Silent,
    /// Any other error.
    Failed,
}

/// How an app is watched after a try, from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Watched {
    /// Not at all: it says it has none of the kinds.
    Unsupported,
    /// Not at all, so far.
    NotYet,
    /// For this many kinds, and others may still come.
    Part(usize),
    /// For every kind that it has.
    Full,
}

/// What one app answered so far, by kind of notification.
#[derive(Debug)]
pub struct Answers<K> {
    added: HashSet<K>,
    unsupported: HashSet<K>,
}

impl<K> Default for Answers<K> {
    fn default() -> Self {
        Self {
            added: HashSet::new(),
            unsupported: HashSet::new(),
        }
    }
}

impl<K: Copy + Eq + Hash> Answers<K> {
    /// Asks for each of the `wanted` kinds that wasn't added or turned down
    /// before, up to the first without an answer, so an app that hangs costs
    /// one timeout.
    /// Each try starts at another kind (`misses` is the [`Try`]'s), so one
    /// that never gets an answer can't keep the rest from being asked for.
    pub fn ask(
        &mut self,
        wanted: impl IntoIterator<Item = K>,
        misses: u32,
        mut add: impl FnMut(K) -> Answer,
    ) -> Watched {
        let mut left: Vec<K> = wanted
            .into_iter()
            .filter(|k| !self.added.contains(k) && !self.unsupported.contains(k))
            .collect();
        if !left.is_empty() {
            let start = misses as usize % left.len();
            left.rotate_left(start);
        }
        let mut missing = false;
        for k in left {
            match add(k) {
                Answer::Added => {
                    self.added.insert(k);
                }
                Answer::Unsupported => {
                    self.unsupported.insert(k);
                }
                Answer::Failed => missing = true,
                Answer::Silent => {
                    missing = true;
                    break;
                }
            }
        }
        match (self.added.len(), missing) {
            (0, true) => Watched::NotYet,
            (0, false) => Watched::Unsupported,
            (n, true) => Watched::Part(n),
            (_, false) => Watched::Full,
        }
    }
}

/// One try at watching an app, for `scope`: handed to the listener, and
/// back with its report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Try<S> {
    pub pid: i32,
    pub scope: S,
    /// The tries before this one that didn't get everything.
    pub misses: u32,
    /// No other try has it, so a late report isn't taken for a newer try's.
    number: u64,
}

#[derive(Debug)]
struct Watch<S> {
    scope: S,
    /// The newest try's.
    number: u64,
    misses: u32,
    /// The newest tries in a row that ended as [`Watched::Unsupported`].
    unsupported: u32,
    how: Watched,
    /// When to try again. `None` while a try is under way, and once there
    /// is nothing more to get.
    due: Option<Timestamp>,
}

/// The apps to watch, by process ID, and how far each has come.
#[derive(Debug)]
pub struct Watches<S> {
    apps: HashMap<i32, Watch<S>>,
    /// The newest try's number.
    last: u64,
}

impl<S> Default for Watches<S> {
    fn default() -> Self {
        Self {
            apps: HashMap::new(),
            last: 0,
        }
    }
}

impl<S: Copy + PartialEq> Watches<S> {
    /// What `pid` is to be watched for, however far that has come.
    pub fn scope(&self, pid: i32) -> Option<S> {
        self.apps.get(&pid).map(|w| w.scope)
    }

    /// `pid` is to be watched for `scope`, instead of what it was before.
    /// Returns the try to make, if that is new.
    pub fn want(&mut self, pid: i32, scope: S) -> Option<Try<S>> {
        if self.scope(pid) == Some(scope) {
            return None;
        }
        self.last += 1;
        let watch = Watch {
            scope,
            number: self.last,
            misses: 0,
            unsupported: 0,
            how: Watched::NotYet,
            due: None,
        };
        self.apps.insert(pid, watch);
        Some(Try {
            pid,
            scope,
            misses: 0,
            number: self.last,
        })
    }

    /// The tries to make again at `now`. Each is under way from here on,
    /// until [`tried`](Self::tried).
    pub fn due(&mut self, now: Timestamp) -> Vec<Try<S>> {
        let mut tries = Vec::new();
        for (&pid, w) in &mut self.apps {
            if w.due.is_none_or(|t| now < t) {
                continue;
            }
            self.last += 1;
            w.number = self.last;
            w.due = None;
            tries.push(Try {
                pid,
                scope: w.scope,
                misses: w.misses,
                number: w.number,
            });
        }
        tries
    }

    /// The try `t` ended at `now`. True when a later try than the first got
    /// the app further, so what changed there before may have been missed.
    pub fn tried(&mut self, t: Try<S>, how: Watched, now: Timestamp) -> bool {
        let Some(w) = self
            .apps
            .get_mut(&t.pid)
            .filter(|w| w.number == t.number && w.due.is_none())
        else {
            return false;
        };
        let further = w.misses > 0 && how > w.how.max(Watched::NotYet);
        w.how = how;
        w.unsupported = if how == Watched::Unsupported {
            w.unsupported.saturating_add(1)
        } else {
            0
        };
        let again = match how {
            Watched::Unsupported => w.unsupported <= UNSUPPORTED_RETRIES,
            Watched::NotYet | Watched::Part(_) => true,
            Watched::Full => false,
        };
        if again {
            let wait = FIRST_WAIT
                .saturating_mul(1 << w.misses.min(16))
                .min(MAX_WAIT);
            w.due = Some(now.saturating_add(wait));
            w.misses = w.misses.saturating_add(1);
        }
        further
    }

    /// `pid` ended, and its number may become another app's. True if it was
    /// to be watched.
    pub fn forget(&mut self, pid: i32) -> bool {
        self.apps.remove(&pid).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Scope {
        All,
        Menus,
    }

    const APP: i32 = 501;
    const KINDS: [u32; 4] = [1, 2, 3, 4];

    fn at(secs: u64) -> Timestamp {
        Timestamp(secs * 1_000_000_000)
    }

    /// Asks for `KINDS`, and returns the kinds asked for too.
    fn ask(
        answers: &mut Answers<u32>,
        misses: u32,
        app: impl Fn(u32) -> Answer,
    ) -> (Watched, Vec<u32>) {
        let mut asked = Vec::new();
        let how = answers.ask(KINDS, misses, |k| {
            asked.push(k);
            app(k)
        });
        (how, asked)
    }

    fn first_try(w: &mut Watches<Scope>) -> Try<Scope> {
        w.want(APP, Scope::All).expect("not watched yet")
    }

    /// The one try due at `now`.
    fn retry(w: &mut Watches<Scope>, now: Timestamp) -> Try<Scope> {
        let due = w.due(now);
        assert_eq!(due.len(), 1, "one try at {now:?}");
        due[0]
    }

    #[test]
    fn an_app_that_answers_everything_is_watched_in_full_and_not_asked_again() {
        let mut answers = Answers::default();
        assert_eq!(
            ask(&mut answers, 0, |_| Answer::Added),
            (Watched::Full, KINDS.to_vec())
        );

        let mut w = Watches::default();
        let t = first_try(&mut w);
        assert!(!w.tried(t, Watched::Full, at(0)), "nothing was missed");
        assert_eq!(w.want(APP, Scope::All), None);
        assert_eq!(w.due(at(100_000)), []);
    }

    #[test]
    fn a_hung_app_costs_one_timeout_a_try() {
        let mut answers = Answers::default();
        for misses in 0..10 {
            let (how, asked) = ask(&mut answers, misses, |_| Answer::Silent);
            assert_eq!(how, Watched::NotYet);
            assert_eq!(asked.len(), 1);
        }
    }

    #[test]
    fn a_timeout_halfway_keeps_what_was_added_and_asks_only_for_the_rest() {
        let mut answers = Answers::default();
        let hangs_at_3 = |k| if k < 3 { Answer::Added } else { Answer::Silent };
        assert_eq!(
            ask(&mut answers, 0, hangs_at_3),
            (Watched::Part(2), vec![1, 2, 3])
        );

        let (how, mut asked) = ask(&mut answers, 1, |_| Answer::Added);
        asked.sort_unstable();
        assert_eq!((how, asked), (Watched::Full, vec![3, 4]));
    }

    #[test]
    fn a_kind_that_never_gets_an_answer_does_not_keep_the_others_out() {
        let mut answers = Answers::default();
        let never_1_or_2 = |k| if k < 3 { Answer::Silent } else { Answer::Added };
        assert_eq!(ask(&mut answers, 0, never_1_or_2).0, Watched::NotYet);
        assert_eq!(ask(&mut answers, 1, never_1_or_2).0, Watched::NotYet);
        assert_eq!(
            ask(&mut answers, 2, never_1_or_2),
            (Watched::Part(2), vec![3, 4, 1])
        );
    }

    #[test]
    fn only_the_kinds_that_failed_are_asked_for_again() {
        let mut answers = Answers::default();
        let fails_2 = |k| {
            if k == 2 {
                Answer::Failed
            } else {
                Answer::Added
            }
        };
        assert_eq!(
            ask(&mut answers, 0, fails_2),
            (Watched::Part(3), KINDS.to_vec()),
            "an error that isn't silence doesn't end the try"
        );
        assert_eq!(
            ask(&mut answers, 1, |_| Answer::Added),
            (Watched::Full, vec![2])
        );
    }

    #[test]
    fn an_app_is_watched_in_full_without_the_kinds_it_does_not_have() {
        let mut answers = Answers::default();
        let lacks_2 = |k| {
            if k == 2 {
                Answer::Unsupported
            } else {
                Answer::Added
            }
        };
        assert_eq!(ask(&mut answers, 0, lacks_2).0, Watched::Full);
        assert_eq!(ask(&mut answers, 1, lacks_2), (Watched::Full, vec![]));
    }

    #[test]
    fn an_app_that_says_it_has_none_of_the_kinds_is_left_alone_after_a_minute() {
        let (how, asked) = ask(&mut Answers::default(), 0, |_| Answer::Unsupported);
        assert_eq!((how, asked.len()), (Watched::Unsupported, KINDS.len()));

        let mut w = Watches::default();
        let mut t = first_try(&mut w);
        for secs in [0, 1, 3, 7, 15, 31] {
            assert!(!w.tried(t, how, at(secs)));
            t = retry(&mut w, at(secs + (1 << t.misses)));
        }
        assert!(!w.tried(t, how, at(63)));
        assert_eq!(w.due(at(100_000)), []);
    }

    #[test]
    fn a_long_silence_does_not_use_up_the_tries_of_an_app_that_says_it_has_none() {
        let mut w = Watches::default();
        let mut t = first_try(&mut w);
        let mut now = at(0);
        // One such answer before the silence doesn't count with those after.
        w.tried(t, Watched::Unsupported, now);
        now = now.saturating_add(MAX_WAIT);
        t = retry(&mut w, now);
        for _ in 0..20 {
            w.tried(t, Watched::NotYet, now);
            now = now.saturating_add(MAX_WAIT);
            t = retry(&mut w, now);
        }
        for _ in 0..UNSUPPORTED_RETRIES {
            w.tried(t, Watched::Unsupported, now);
            now = now.saturating_add(MAX_WAIT);
            t = retry(&mut w, now);
        }
        w.tried(t, Watched::Unsupported, now);
        assert_eq!(w.due(at(100_000)), []);
    }

    #[test]
    fn an_app_that_had_none_of_the_kinds_while_it_started_is_watched_after() {
        let mut w = Watches::default();
        let t = first_try(&mut w);
        assert!(!w.tried(t, Watched::Unsupported, at(0)));
        let t = retry(&mut w, at(1));
        assert!(!w.tried(t, Watched::NotYet, at(1)), "still nothing");
        let t = retry(&mut w, at(3));
        assert!(w.tried(t, Watched::Full, at(3)));
    }

    #[test]
    fn a_kind_it_does_not_have_does_not_end_the_tries_for_the_others() {
        let mut answers = Answers::default();
        let app = |k| {
            if k == 1 {
                Answer::Unsupported
            } else {
                Answer::Silent
            }
        };
        assert_eq!(ask(&mut answers, 0, app), (Watched::NotYet, vec![1, 2]));
    }

    #[test]
    fn the_wait_doubles_up_to_a_minute_and_goes_on_while_the_app_lives() {
        let mut w = Watches::default();
        let mut t = first_try(&mut w);
        let mut now = at(100);
        for (i, wait) in [1, 2, 4, 8, 16, 32, 60, 60, 60].into_iter().enumerate() {
            assert_eq!(t.misses as usize, i);
            assert_eq!(w.due(now), [], "a try is under way");
            // It took a timeout: the wait starts when it ended.
            now = now.saturating_add(Duration::from_secs(2));
            assert!(!w.tried(t, Watched::NotYet, now));
            let due = now.saturating_add(Duration::from_secs(wait));
            assert_eq!(w.due(Timestamp(due.0 - 1)), []);
            t = retry(&mut w, due);
            now = due;
        }
    }

    #[test]
    fn a_later_try_that_gets_further_says_so_and_ends_the_tries() {
        let mut w = Watches::default();
        let t = first_try(&mut w);
        assert!(!w.tried(t, Watched::NotYet, at(0)));
        let t = retry(&mut w, at(1));
        assert!(w.tried(t, Watched::Part(3), at(1)), "some now, none before");
        let t = retry(&mut w, at(3));
        assert!(!w.tried(t, Watched::Part(3), at(3)), "no further");
        let t = retry(&mut w, at(7));
        assert!(w.tried(t, Watched::Part(17), at(7)), "more, not all");
        let t = retry(&mut w, at(15));
        assert!(w.tried(t, Watched::Full, at(15)));
        assert_eq!(w.due(at(100_000)), []);
    }

    #[test]
    fn an_app_that_ended_is_not_tried_again() {
        let mut w = Watches::default();
        let t = first_try(&mut w);
        w.tried(t, Watched::NotYet, at(0));
        assert!(w.forget(APP));
        assert_eq!(w.due(at(100_000)), []);
        assert!(!w.forget(APP), "already forgotten");
    }

    #[test]
    fn another_app_with_the_same_process_id_starts_afresh() {
        let mut w = Watches::default();
        let t = first_try(&mut w);
        w.tried(t, Watched::NotYet, at(0));
        let old = retry(&mut w, at(1));
        w.forget(APP);

        let new = first_try(&mut w);
        assert_eq!(new.misses, 0);
        // The old app's last try ends only now.
        assert!(!w.tried(old, Watched::NotYet, at(2)));
        assert_eq!(w.due(at(100)), [], "the new app's try is under way");
        assert!(!w.tried(new, Watched::NotYet, at(100)));
        assert_eq!(retry(&mut w, at(101)).misses, 1, "after the first wait");
    }

    #[test]
    fn an_app_wanted_for_more_is_asked_at_once_whatever_its_wait() {
        let mut w = Watches::default();
        let menus = w.want(APP, Scope::Menus).expect("not watched yet");
        for secs in [0, 10, 20, 30] {
            let t = if secs == 0 {
                menus
            } else {
                retry(&mut w, at(secs))
            };
            w.tried(t, Watched::NotYet, at(secs));
        }
        let menus = retry(&mut w, at(40));

        let all = w.want(APP, Scope::All).expect("a wider scope");
        assert_eq!(w.scope(APP), Some(Scope::All));
        // The try for its menus was still under way.
        assert!(!w.tried(menus, Watched::NotYet, at(40)));
        assert_eq!(w.due(at(100)), [], "the wider try is under way");
        assert!(!w.tried(all, Watched::NotYet, at(100)));
        assert_eq!(retry(&mut w, at(101)).scope, Scope::All);
    }

    #[test]
    fn a_wider_scope_asks_only_for_what_it_adds() {
        let mut answers = Answers::default();
        assert_eq!(answers.ask([1, 3], 0, |_| Answer::Added), Watched::Full);
        assert_eq!(
            ask(&mut answers, 0, |_| Answer::Silent),
            (Watched::Part(2), vec![2]),
            "its menus are still watched"
        );
    }
}
