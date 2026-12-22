// SPDX-License-Identifier: GPL-3.0-or-later
//! Watches the main thread, so that a hang can't leave the keyboard grabbed
//! or the labels up (M3, D-033, D-073). For the Mac and Windows, and
//! platform-free, so that it is tested everywhere.
//!
//! The keyboard hook or tap has a thread of its own, so if the main thread
//! hangs during a grab, every key is swallowed. What it does with hints up
//! is the platform's ([`Hints`]): AppKit can't be used from another thread,
//! so on the Mac ending the process is the sure way to take the labels
//! down, and the window server then removes the panels. On Windows each
//! monitor's overlay has a thread of its own, which can be told to hide
//! from here.
//!
//! A thread asks the main thread to answer, by raising a counter, and
//! counts the checks without an answer. It counts checks, not time, so a
//! computer in standby, where every thread stops, doesn't look like a hang.
//!
//! | While | Checks every | Checks without an answer | It |
//! | --- | --- | --- | --- |
//! | idle | 5 s | 3 (15 s) | logs `stuck`, and `unstuck` once it answers |
//! | the keyboard is grabbed | 250 ms | 4 (1 s) | releases the grab and logs `released` |
//! | hints are up, [`Hints::Hide`] | 250 ms | 4 (1 s) | hides them, with the release, and logs `released` |
//! | hints are up, [`Hints::End`] | 250 ms | 12 (3 s) | logs `ended` and ends the process |
//!
//! The times are a first guess (M3.md, Risks). A grab that starts during a
//! stall is released at the next check, since the main thread has missed
//! enough checks already.
//!
//! Hints that start or stop are watched too, from when their hook or tap can
//! grab the keyboard until it has gone ([`Slot`]).

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use hootkey_input::KeyboardGrab;

use crate::exits::ExitLine;

/// How often the watchdog checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    /// With nothing grabbed and no hints up.
    pub idle: Duration,
    /// While the keyboard is grabbed or hints are up.
    pub busy: Duration,
}

impl Pace {
    pub const DEFAULT: Self = Self {
        idle: Duration::from_secs(5),
        busy: Duration::from_millis(250),
    };
}

/// Checks in a row without an answer before each act.
pub const STUCK_AFTER: u32 = 3;
pub const RELEASE_AFTER: u32 = 4;
pub const END_AFTER: u32 = 12;

/// What the platform does with hints up when the main thread stops
/// answering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hints {
    /// End the process after [`END_AFTER`] checks: the Mac's, where AppKit
    /// can't be used from another thread (D-033). Elsewhere only in tests.
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "only the Mac ends the process over hints")
    )]
    End,
    /// Hide them with the grab's release, after [`RELEASE_AFTER`], and go on
    /// watching: Windows', where each monitor's overlay has a thread of its
    /// own (D-073). Elsewhere only in tests.
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only Windows hides hints from the watchdog")
    )]
    Hide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// No answer for [`STUCK_AFTER`] checks; once a stall.
    Stuck,
    /// Release the grab (`keyboard`) and hide the hints (`hints`, only with
    /// [`Hints::Hide`]), at least one of them, as at every check while
    /// either is up in a stall. `first` is false once this stall released
    /// something already, and the hotkey grabbed again.
    Release {
        keyboard: bool,
        hints: bool,
        first: bool,
    },
    /// End the process.
    End,
    /// It answers again, after this many checks without.
    Unstuck(u32),
}

impl Act {
    /// The line for `exits.jsonl`, if this act gets one. `missed` is
    /// [`Watchdog::missed`] at the act.
    pub fn line(self, missed: u32) -> Option<ExitLine> {
        let (kind, message) = match self {
            Self::Stuck => ("stuck", format!("no answer for {missed} checks")),
            Self::Release {
                keyboard,
                hints,
                first: true,
            } => {
                let what = match (keyboard, hints) {
                    (true, false) => "the keyboard",
                    (true, true) => "the keyboard and the hints",
                    (false, true) => "the hints",
                    (false, false) => "nothing",
                };
                (
                    "released",
                    format!("{what}, after {missed} checks without an answer"),
                )
            }
            Self::Release { first: false, .. } => return None,
            Self::End => (
                "ended",
                format!("with hints up, after {missed} checks without an answer"),
            ),
            Self::Unstuck(n) => ("unstuck", format!("after {n} checks")),
        };
        Some(ExitLine::new(kind, message))
    }
}

/// What the watchdog decides at each check.
#[derive(Debug)]
pub struct Watchdog {
    hints: Hints,
    last: Option<u64>,
    missed: u32,
    /// What it did in this stall.
    stuck: bool,
    released: bool,
}

impl Watchdog {
    pub fn new(hints: Hints) -> Self {
        Self {
            hints,
            last: None,
            missed: 0,
            stuck: false,
            released: false,
        }
    }

    /// One check. `beat` is the counter the main thread raises when asked;
    /// `grabbed` and `shown` are what the keyboard and the overlay say now.
    pub fn check(&mut self, beat: u64, grabbed: bool, shown: bool) -> Option<Act> {
        if self.last != Some(beat) {
            self.last = Some(beat);
            let missed = std::mem::take(&mut self.missed);
            let noted = std::mem::take(&mut self.stuck) | std::mem::take(&mut self.released);
            return noted.then_some(Act::Unstuck(missed));
        }
        self.missed = self.missed.saturating_add(1);
        let (end, hide) = match self.hints {
            Hints::End => (shown, false),
            Hints::Hide => (false, shown),
        };
        if end && self.missed >= END_AFTER {
            return Some(Act::End);
        }
        if (grabbed || hide) && self.missed >= RELEASE_AFTER {
            let first = !std::mem::replace(&mut self.released, true);
            return Some(Act::Release {
                keyboard: grabbed,
                hints: hide,
                first,
            });
        }
        if self.missed >= STUCK_AFTER && !self.stuck {
            self.stuck = true;
            return Some(Act::Stuck);
        }
        None
    }

    /// Checks in a row without an answer, so far.
    pub fn missed(&self) -> u32 {
        self.missed
    }
}

/// Where the app puts what the watchdog checks, for the watchdog's thread to
/// read. Empty while no hints run or start.
#[derive(Clone, Debug)]
pub struct Slot<T>(Arc<Mutex<Option<T>>>);

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }
}

impl<T> Slot<T> {
    /// Puts `watched` here in place of what was, and wakes the watchdog. A
    /// grab may have come before this: its wake-up found nothing to check
    /// here, so the watchdog sleeps its idle pace again.
    pub fn fill(&self, watched: T, watchdog: Option<&Thread>) {
        self.put(Some(watched));
        if let Some(watchdog) = watchdog {
            watchdog.unpark();
        }
    }

    fn empty(&self) {
        self.put(None);
    }

    fn put(&self, watched: Option<T>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = watched;
    }

    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> Option<R> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(f)
    }

    /// Runs `start`, which puts here what can be released as soon as it has
    /// it, since the rest of the start may hang. If it fails, this is
    /// emptied, but only once it has returned: dropping what it had started
    /// may hang too.
    pub fn during<R, E>(&self, start: impl FnOnce() -> Result<R, E>) -> Result<R, E> {
        start().inspect_err(|_| self.empty())
    }

    /// Stops `keyboard`, and only then empties this: until its hook or tap has
    /// gone, the hotkey can grab the keyboard. For before the rest of the hints
    /// is dropped, which may hang.
    pub fn stop_keyboard(&self, keyboard: &mut impl KeyboardGrab) {
        keyboard.stop();
        self.empty();
    }
}

/// What the watchdog thread watches and does: the app's to give.
pub trait Watched: Send + 'static {
    /// What it does with hints up. Asked once, as the thread starts.
    fn hints(&self) -> Hints;
    /// Asks the main thread to raise the beat when it gets to it. Asked
    /// again only once it has.
    fn ask(&self);
    fn beat(&self) -> u64;
    fn grabbed(&self) -> bool;
    fn shown(&self) -> bool;
    fn release(&self);
    /// Writes the line to `exits.jsonl`.
    fn log(&self, line: &ExitLine);
    /// Takes the hints down as [`Watched::hints`] says: hides them and
    /// returns, or ends the process. If an end returns, as in tests, the
    /// thread stops.
    fn take_down(&self);
}

/// Starts the watchdog thread. Unpark the thread when a grab starts (from
/// the hook's or the tap's waker), so that the grab is checked at the busy
/// pace at once rather than after the idle one.
pub fn spawn(watched: impl Watched, pace: Pace) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("hootkey-watchdog".into())
        .spawn(move || watch(&watched, pace))
}

fn watch(w: &impl Watched, pace: Pace) {
    let mut dog = Watchdog::new(w.hints());
    let mut checked: Option<Instant> = None;
    // The beat when the main thread was last asked.
    let mut asked: Option<u64> = None;
    loop {
        let (grabbed, shown) = (w.grabbed(), w.shown());
        let every = if grabbed || shown {
            pace.busy
        } else {
            pace.idle
        };
        // Woken early, as by a grab, it only works out when the next check
        // is due, so a burst of key events can't make checks come faster.
        if let Some(at) = checked {
            let due = at + every;
            let now = Instant::now();
            if now < due {
                thread::park_timeout(due - now);
                continue;
            }
        }
        checked = Some(Instant::now());
        let beat = w.beat();
        match dog.check(beat, grabbed, shown) {
            Some(
                act @ Act::Release {
                    keyboard, hints, ..
                },
            ) => {
                if keyboard {
                    w.release();
                }
                if hints {
                    w.take_down();
                }
                if let Some(line) = act.line(dog.missed()) {
                    w.log(&line);
                }
            }
            Some(Act::End) => {
                if let Some(line) = Act::End.line(dog.missed()) {
                    w.log(&line);
                }
                w.take_down();
                return;
            }
            Some(act) => {
                if let Some(line) = act.line(dog.missed()) {
                    w.log(&line);
                }
            }
            None => {}
        }
        // One question at a time, so a hung main thread's queue doesn't
        // fill up with them.
        if asked != Some(beat) {
            asked = Some(beat);
            w.ask();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc;

    use hootkey_core::Timestamp;
    use hootkey_input::{HookEvent, Hotkey, InputError};

    use super::*;

    /// The first release of the grab alone in a stall, and the next ones.
    const RELEASE: Act = Act::Release {
        keyboard: true,
        hints: false,
        first: true,
    };
    const AGAIN: Act = Act::Release {
        keyboard: true,
        hints: false,
        first: false,
    };

    /// Checks a [`Watchdog`] with a beat that stands still, and returns
    /// what it did at each check after the first.
    fn stall(hints: Hints, checks: usize, grabbed: bool, shown: bool) -> Vec<Option<Act>> {
        let mut dog = Watchdog::new(hints);
        assert_eq!(dog.check(7, grabbed, shown), None);
        (0..checks).map(|_| dog.check(7, grabbed, shown)).collect()
    }

    #[test]
    fn a_main_thread_that_answers_is_left_alone() {
        for hints in [Hints::End, Hints::Hide] {
            let mut dog = Watchdog::new(hints);
            assert!((0..100).all(|beat| dog.check(beat, true, true).is_none()));
        }
    }

    #[test]
    fn an_idle_stall_is_only_logged() {
        for hints in [Hints::End, Hints::Hide] {
            let acts = stall(hints, 20, false, false);
            assert_eq!(acts[..3], [None, None, Some(Act::Stuck)]);
            assert!(acts[3..].iter().all(Option::is_none));
        }
    }

    #[test]
    fn a_grab_is_released_after_four_checks_and_again_if_grabbed_again() {
        for hints in [Hints::End, Hints::Hide] {
            let acts = stall(hints, 6, true, false);
            assert_eq!(
                acts,
                [
                    None,
                    None,
                    Some(Act::Stuck),
                    Some(RELEASE),
                    Some(AGAIN),
                    Some(AGAIN),
                ]
            );
        }
    }

    #[test]
    fn hints_up_end_the_process_after_twelve_checks() {
        let acts = stall(Hints::End, 12, true, true);
        assert_eq!(acts[2], Some(Act::Stuck));
        assert_eq!(acts[3], Some(RELEASE), "the hints aren't hidden");
        assert_eq!(acts[11], Some(Act::End));
        let acts = stall(Hints::End, 12, false, true);
        assert_eq!(acts[3..11], [None; 8], "nothing to release");
        assert_eq!(acts[11], Some(Act::End));
    }

    #[test]
    fn hidden_hints_go_with_the_release_and_nothing_ends() {
        let acts = stall(Hints::Hide, 20, true, true);
        assert_eq!(acts[2], Some(Act::Stuck));
        assert_eq!(
            acts[3],
            Some(Act::Release {
                keyboard: true,
                hints: true,
                first: true,
            })
        );
        assert!(!acts.contains(&Some(Act::End)));
        // Hints up without a grab, as with calibration's note.
        let acts = stall(Hints::Hide, 20, false, true);
        assert_eq!(acts[..3], [None, None, Some(Act::Stuck)]);
        assert_eq!(
            acts[3],
            Some(Act::Release {
                keyboard: false,
                hints: true,
                first: true,
            })
        );
        assert!(!acts.contains(&Some(Act::End)));
    }

    #[test]
    fn a_grab_during_an_idle_stall_is_released_at_once() {
        let mut dog = Watchdog::new(Hints::End);
        dog.check(1, false, false);
        for _ in 0..5 {
            dog.check(1, false, false);
        }
        assert_eq!(dog.check(1, true, false), Some(RELEASE));
    }

    #[test]
    fn an_answer_ends_the_stall() {
        let mut dog = Watchdog::new(Hints::End);
        dog.check(1, true, false);
        for _ in 0..4 {
            dog.check(1, true, false);
        }
        assert_eq!(dog.check(2, true, false), Some(Act::Unstuck(4)));
        assert_eq!(dog.missed(), 0);
        // A new stall starts afresh.
        assert_eq!(dog.check(2, true, false), None);
        assert_eq!(dog.check(2, true, false), None);
        assert_eq!(dog.check(2, true, false), Some(Act::Stuck));
        assert_eq!(dog.check(2, true, false), Some(RELEASE));
    }

    #[test]
    fn a_short_pause_is_nothing() {
        let mut dog = Watchdog::new(Hints::Hide);
        dog.check(1, true, true);
        dog.check(1, true, true);
        dog.check(1, true, true);
        assert_eq!(dog.check(2, true, true), None);
    }

    #[test]
    fn acts_have_lines_except_a_repeated_release() {
        let kind = |act: Act, missed| act.line(missed).map(|l| l.kind);
        assert_eq!(kind(Act::Stuck, 3).as_deref(), Some("stuck"));
        assert_eq!(kind(RELEASE, 4).as_deref(), Some("released"));
        assert_eq!(kind(AGAIN, 5), None);
        assert_eq!(kind(Act::End, 12).as_deref(), Some("ended"));
        assert_eq!(kind(Act::Unstuck(9), 0).as_deref(), Some("unstuck"));
        let line = Act::End.line(12).unwrap();
        assert_eq!(
            line.message,
            "with hints up, after 12 checks without an answer"
        );
    }

    #[test]
    fn a_release_says_what_it_released() {
        let message = |keyboard, hints| {
            let act = Act::Release {
                keyboard,
                hints,
                first: true,
            };
            act.line(4).unwrap().message
        };
        let after = ", after 4 checks without an answer";
        assert_eq!(message(true, false), format!("the keyboard{after}"));
        assert_eq!(
            message(true, true),
            format!("the keyboard and the hints{after}")
        );
        assert_eq!(message(false, true), format!("the hints{after}"));
    }

    /// A stand-in for the app: a main thread that answers at once, however
    /// busy the computer is, unless `hung`, and then once it no longer is.
    #[derive(Clone)]
    struct Fake {
        hints: Hints,
        beat: Arc<AtomicU64>,
        hung: Arc<AtomicBool>,
        grabbed: Arc<AtomicBool>,
        /// Has `grabbed`, unless a test empties it.
        slot: Slot<Arc<AtomicBool>>,
        shown: Arc<AtomicBool>,
        lines: Arc<Mutex<Vec<String>>>,
        asks: mpsc::Sender<()>,
        ended: mpsc::Sender<()>,
    }

    impl Watched for Fake {
        fn hints(&self) -> Hints {
            self.hints
        }
        fn ask(&self) {
            if self.hung.load(Ordering::Acquire) {
                let _ = self.asks.send(());
            } else {
                self.beat.fetch_add(1, Ordering::AcqRel);
            }
        }
        fn beat(&self) -> u64 {
            self.beat.load(Ordering::Acquire)
        }
        fn grabbed(&self) -> bool {
            self.slot
                .with(|g| g.load(Ordering::Acquire))
                .unwrap_or(false)
        }
        fn shown(&self) -> bool {
            self.shown.load(Ordering::Acquire)
        }
        fn release(&self) {
            self.slot.with(|g| g.store(false, Ordering::Release));
        }
        fn log(&self, line: &ExitLine) {
            self.lines.lock().unwrap().push(line.kind.clone());
        }
        fn take_down(&self) {
            match self.hints {
                Hints::Hide => self.shown.store(false, Ordering::Release),
                Hints::End => {
                    let _ = self.ended.send(());
                }
            }
        }
    }

    /// The fake, its main thread while hung, and what tells the test it
    /// ended.
    fn fake(hints: Hints) -> (Fake, mpsc::Receiver<()>) {
        let (asks, asked) = mpsc::channel::<()>();
        let (ended, end) = mpsc::channel();
        let fake = Fake {
            hints,
            beat: Arc::default(),
            hung: Arc::default(),
            grabbed: Arc::default(),
            slot: Slot::default(),
            shown: Arc::default(),
            lines: Arc::default(),
            asks,
            ended,
        };
        fake.slot.fill(fake.grabbed.clone(), None);
        let (beat, hung) = (fake.beat.clone(), fake.hung.clone());
        // Ends when the watchdog thread does, which drops the sender.
        thread::spawn(move || {
            while asked.recv().is_ok() {
                while hung.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
                beat.fetch_add(1, Ordering::AcqRel);
            }
        });
        (fake, end)
    }

    fn lines(fake: &Fake) -> Vec<String> {
        fake.lines.lock().unwrap().clone()
    }

    /// Waits up to 5 s for the fake to have `n` lines.
    fn wait_for_lines(fake: &Fake, n: usize) {
        let since = Instant::now();
        while lines(fake).len() < n {
            assert!(
                since.elapsed() < Duration::from_secs(5),
                "{:?}",
                lines(fake)
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_thread_leaves_an_answering_main_thread_alone_then_ends_a_hung_one() {
        let (fake, end) = fake(Hints::End);
        fake.grabbed.store(true, Ordering::Release);
        fake.shown.store(true, Ordering::Release);
        let pace = Pace {
            idle: Duration::from_millis(100),
            busy: Duration::from_millis(100),
        };
        spawn(fake.clone(), pace).unwrap();
        // 10 checks, each answered.
        thread::sleep(Duration::from_secs(1));
        assert_eq!(lines(&fake), Vec::<String>::new());
        assert!(fake.grabbed());

        fake.hung.store(true, Ordering::Release);
        end.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(lines(&fake), ["stuck", "released", "ended"]);
        assert!(!fake.grabbed(), "released before the end");
        fake.hung.store(false, Ordering::Release);
    }

    #[test]
    fn the_thread_hides_the_hints_with_the_release_and_goes_on_watching() {
        let (fake, end) = fake(Hints::Hide);
        fake.grabbed.store(true, Ordering::Release);
        fake.shown.store(true, Ordering::Release);
        let pace = Pace {
            idle: Duration::from_millis(10),
            busy: Duration::from_millis(10),
        };
        spawn(fake.clone(), pace).unwrap();
        fake.hung.store(true, Ordering::Release);
        wait_for_lines(&fake, 2);
        assert_eq!(lines(&fake), ["stuck", "released"]);
        assert!(!fake.grabbed());
        assert!(!fake.shown());

        // Long past the Mac's end: still watching, and it sees the answer.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(lines(&fake), ["stuck", "released"]);
        fake.hung.store(false, Ordering::Release);
        wait_for_lines(&fake, 3);
        assert_eq!(lines(&fake), ["stuck", "released", "unstuck"]);
        assert!(end.try_recv().is_err(), "never ended");
    }

    #[test]
    fn a_grab_while_a_start_hangs_is_released() {
        let (fake, _end) = fake(Hints::Hide);
        fake.slot.empty();
        fake.hung.store(true, Ordering::Release);
        let pace = Pace {
            idle: Duration::from_secs(60),
            busy: Duration::from_millis(10),
        };
        let watchdog = spawn(fake.clone(), pace).unwrap();
        let started: Result<(), ()> = fake.slot.during(|| {
            // The hotkey comes as soon as the hook runs, so its wake-up finds
            // the slot empty.
            fake.grabbed.store(true, Ordering::Release);
            watchdog.thread().unpark();
            thread::sleep(Duration::from_millis(50));
            fake.slot
                .fill(fake.grabbed.clone(), Some(watchdog.thread()));
            // It gets no further until the watchdog has released the grab.
            wait_for_lines(&fake, 2);
            Ok(())
        });
        assert_eq!(started, Ok(()));
        assert_eq!(lines(&fake), ["stuck", "released"]);
        assert!(!fake.grabbed.load(Ordering::Acquire));
        assert!(fake.slot.with(|_| ()).is_some(), "it runs, so it's watched");
        fake.hung.store(false, Ordering::Release);
    }

    /// What a start had started, which notes what is watched as it goes.
    struct Part<'a> {
        slot: &'a Slot<u8>,
        watched: &'a Mutex<Option<u8>>,
    }

    impl Drop for Part<'_> {
        fn drop(&mut self) {
            *self.watched.lock().unwrap() = self.slot.with(|n| *n);
        }
    }

    #[test]
    fn a_start_that_fails_is_watched_until_its_parts_have_gone_and_leaves_nothing() {
        let slot = Slot::default();
        let watched = Mutex::new(None);
        let failed: Result<(), &str> = slot.during(|| {
            let _part = Part {
                slot: &slot,
                watched: &watched,
            };
            slot.fill(1, None);
            Err("no GPU")
        });
        assert_eq!(failed, Err("no GPU"));
        assert_eq!(*watched.lock().unwrap(), Some(1), "as its part went");
        assert_eq!(slot.with(|n| *n), None);
    }

    /// A keyboard that notes what is watched as its hook goes.
    struct Keys<'a> {
        slot: &'a Slot<u8>,
        watched: Option<u8>,
    }

    impl KeyboardGrab for Keys<'_> {
        fn start(&mut self, _: Hotkey, _: mpsc::Sender<HookEvent>) -> Result<(), InputError> {
            Ok(())
        }
        fn set_grabbed(&self, _: bool) {}
        fn end_grab(&self, _: Timestamp) {}
        fn stop(&mut self) {
            self.watched = self.slot.with(|n| *n);
        }
    }

    #[test]
    fn a_keyboard_that_stops_is_watched_until_its_hook_has_gone() {
        let slot = Slot::default();
        slot.fill(1, None);
        let mut keys = Keys {
            slot: &slot,
            watched: None,
        };
        slot.stop_keyboard(&mut keys);
        assert_eq!(keys.watched, Some(1), "as its hook went");
        assert_eq!(slot.with(|n| *n), None);
    }

    #[test]
    fn a_grab_wakes_the_thread_from_its_idle_pace() {
        let (fake, end) = fake(Hints::End);
        fake.hung.store(true, Ordering::Release);
        let pace = Pace {
            idle: Duration::from_secs(60),
            busy: Duration::from_millis(10),
        };
        let watchdog = spawn(fake.clone(), pace).unwrap();
        // Its first check is at once; the next would be a minute later.
        thread::sleep(Duration::from_millis(50));
        fake.grabbed.store(true, Ordering::Release);
        watchdog.thread().unpark();
        // The grab is released first, then the line written.
        wait_for_lines(&fake, 2);
        assert_eq!(lines(&fake), ["stuck", "released"]);
        assert!(!fake.grabbed());

        // Hints up end it, so that the thread stops.
        fake.shown.store(true, Ordering::Release);
        watchdog.thread().unpark();
        end.recv_timeout(Duration::from_secs(5)).unwrap();
        fake.hung.store(false, Ordering::Release);
    }
}
