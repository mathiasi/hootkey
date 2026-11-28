// SPDX-License-Identifier: GPL-3.0-or-later
//! Watches the main thread, so that a hang can't leave the keyboard grabbed
//! or the labels up (M3, D-033). For the Mac, and platform-free, so that it
//! is tested everywhere.
//!
//! The keyboard tap has a thread of its own, so if the main thread hangs
//! during a grab, every key is swallowed. AppKit can't be used from another
//! thread either, so ending the process is the sure way to take the labels
//! down: the window server then removes the panels.
//!
//! A thread asks the main thread to answer, by raising a counter, and
//! counts the checks without an answer. It counts checks, not time, as
//! [`crate::exits::Stall`] does, so a Mac in standby, where every thread
//! stops, doesn't look like a hang.
//!
//! | While | Checks every | Checks without an answer | It |
//! | --- | --- | --- | --- |
//! | idle | 5 s | 3 (15 s) | logs `stuck`, and `unstuck` once it answers, as on Windows |
//! | the keyboard is grabbed | 250 ms | 4 (1 s) | releases the grab and logs `released` |
//! | hints are up | 250 ms | 12 (3 s) | logs `ended` and ends the process |
//!
//! The times are a first guess (M3.md, Risks). A grab that starts during a
//! stall is released at the next check, since the main thread has missed
//! enough checks already.

use std::io;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// No answer for [`STUCK_AFTER`] checks; once a stall.
    Stuck,
    /// Release the grab, as at every check while it's grabbed in a stall.
    /// `first` is false once it was released in this stall already, and
    /// the hotkey grabbed again.
    Release { first: bool },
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
            Self::Release { first: true } => (
                "released",
                format!("the keyboard, after {missed} checks without an answer"),
            ),
            Self::Release { first: false } => return None,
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
#[derive(Debug, Default)]
pub struct Watchdog {
    last: Option<u64>,
    missed: u32,
    /// What it did in this stall.
    stuck: bool,
    released: bool,
}

impl Watchdog {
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
        if shown && self.missed >= END_AFTER {
            return Some(Act::End);
        }
        if grabbed && self.missed >= RELEASE_AFTER {
            let first = !std::mem::replace(&mut self.released, true);
            return Some(Act::Release { first });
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

/// What the watchdog thread watches and does: the app's to give.
pub trait Watched: Send + 'static {
    /// Asks the main thread to raise the beat when it gets to it. Asked
    /// again only once it has.
    fn ask(&self);
    fn beat(&self) -> u64;
    fn grabbed(&self) -> bool;
    fn shown(&self) -> bool;
    fn release(&self);
    /// Writes the line to `exits.jsonl`.
    fn log(&self, line: &ExitLine);
    /// Ends the process. If it returns, as in tests, the thread stops.
    fn end(&self);
}

/// Starts the watchdog thread. Unpark the thread when a grab starts (from
/// the tap's waker), so that the grab is checked at the busy pace at once
/// rather than after the idle one.
pub fn spawn(watched: impl Watched, pace: Pace) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("hootkey-watchdog".into())
        .spawn(move || watch(&watched, pace))
}

fn watch(w: &impl Watched, pace: Pace) {
    let mut dog = Watchdog::default();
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
            Some(act @ Act::Release { .. }) => {
                w.release();
                if let Some(line) = act.line(dog.missed()) {
                    w.log(&line);
                }
            }
            Some(Act::End) => {
                if let Some(line) = Act::End.line(dog.missed()) {
                    w.log(&line);
                }
                w.end();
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
    use std::sync::{Arc, Mutex, mpsc};

    use super::*;

    /// Checks a [`Watchdog`] with a beat that stands still, and returns
    /// what it did at each check after the first.
    fn stall(checks: usize, grabbed: bool, shown: bool) -> Vec<Option<Act>> {
        let mut dog = Watchdog::default();
        assert_eq!(dog.check(7, grabbed, shown), None);
        (0..checks).map(|_| dog.check(7, grabbed, shown)).collect()
    }

    #[test]
    fn a_main_thread_that_answers_is_left_alone() {
        let mut dog = Watchdog::default();
        assert!((0..100).all(|beat| dog.check(beat, true, true).is_none()));
    }

    #[test]
    fn an_idle_stall_is_only_logged() {
        let acts = stall(20, false, false);
        assert_eq!(acts[..3], [None, None, Some(Act::Stuck)]);
        assert!(acts[3..].iter().all(Option::is_none));
    }

    #[test]
    fn a_grab_is_released_after_four_checks_and_again_if_grabbed_again() {
        let acts = stall(6, true, false);
        assert_eq!(
            acts,
            [
                None,
                None,
                Some(Act::Stuck),
                Some(Act::Release { first: true }),
                Some(Act::Release { first: false }),
                Some(Act::Release { first: false }),
            ]
        );
    }

    #[test]
    fn hints_up_end_the_process_after_twelve_checks() {
        let acts = stall(12, true, true);
        assert_eq!(acts[2], Some(Act::Stuck));
        assert_eq!(acts[3], Some(Act::Release { first: true }));
        assert_eq!(acts[11], Some(Act::End));
        let acts = stall(12, false, true);
        assert_eq!(acts[3..11], [None; 8], "nothing to release");
        assert_eq!(acts[11], Some(Act::End));
    }

    #[test]
    fn a_grab_during_an_idle_stall_is_released_at_once() {
        let mut dog = Watchdog::default();
        dog.check(1, false, false);
        for _ in 0..5 {
            dog.check(1, false, false);
        }
        assert_eq!(
            dog.check(1, true, false),
            Some(Act::Release { first: true })
        );
    }

    #[test]
    fn an_answer_ends_the_stall() {
        let mut dog = Watchdog::default();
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
        assert_eq!(
            dog.check(2, true, false),
            Some(Act::Release { first: true })
        );
    }

    #[test]
    fn a_short_pause_is_nothing() {
        let mut dog = Watchdog::default();
        dog.check(1, true, true);
        dog.check(1, true, true);
        dog.check(1, true, true);
        assert_eq!(dog.check(2, true, true), None);
    }

    #[test]
    fn acts_have_lines_except_a_repeated_release() {
        let kind = |act: Act, missed| act.line(missed).map(|l| l.kind);
        assert_eq!(kind(Act::Stuck, 3).as_deref(), Some("stuck"));
        assert_eq!(
            kind(Act::Release { first: true }, 4).as_deref(),
            Some("released")
        );
        assert_eq!(kind(Act::Release { first: false }, 5), None);
        assert_eq!(kind(Act::End, 12).as_deref(), Some("ended"));
        assert_eq!(kind(Act::Unstuck(9), 0).as_deref(), Some("unstuck"));
        let line = Act::End.line(12).unwrap();
        assert_eq!(
            line.message,
            "with hints up, after 12 checks without an answer"
        );
    }

    /// A stand-in for the app: a main thread that answers unless `hung`.
    #[derive(Clone)]
    struct Fake {
        beat: Arc<AtomicU64>,
        hung: Arc<AtomicBool>,
        grabbed: Arc<AtomicBool>,
        shown: Arc<AtomicBool>,
        lines: Arc<Mutex<Vec<String>>>,
        asks: mpsc::Sender<()>,
        ended: mpsc::Sender<()>,
    }

    impl Watched for Fake {
        fn ask(&self) {
            let _ = self.asks.send(());
        }
        fn beat(&self) -> u64 {
            self.beat.load(Ordering::Acquire)
        }
        fn grabbed(&self) -> bool {
            self.grabbed.load(Ordering::Acquire)
        }
        fn shown(&self) -> bool {
            self.shown.load(Ordering::Acquire)
        }
        fn release(&self) {
            self.grabbed.store(false, Ordering::Release);
        }
        fn log(&self, line: &ExitLine) {
            self.lines.lock().unwrap().push(line.kind.clone());
        }
        fn end(&self) {
            let _ = self.ended.send(());
        }
    }

    /// The fake, its main thread, and what tells the test it ended.
    fn fake() -> (Fake, mpsc::Receiver<()>) {
        let (asks, asked) = mpsc::channel::<()>();
        let (ended, end) = mpsc::channel();
        let fake = Fake {
            beat: Arc::default(),
            hung: Arc::default(),
            grabbed: Arc::default(),
            shown: Arc::default(),
            lines: Arc::default(),
            asks,
            ended,
        };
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

    #[test]
    fn the_thread_leaves_an_answering_main_thread_alone_then_ends_a_hung_one() {
        let (fake, end) = fake();
        fake.grabbed.store(true, Ordering::Release);
        fake.shown.store(true, Ordering::Release);
        let pace = Pace {
            idle: Duration::from_millis(100),
            busy: Duration::from_millis(100),
        };
        spawn(fake.clone(), pace).unwrap();
        // 10 checks, each answered well within 100 ms.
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
    fn a_grab_wakes_the_thread_from_its_idle_pace() {
        let (fake, end) = fake();
        fake.hung.store(true, Ordering::Release);
        let pace = Pace {
            idle: Duration::from_secs(60),
            busy: Duration::from_millis(10),
        };
        let watchdog = spawn(fake.clone(), pace).unwrap();
        // Its first check is at once; the next would be a minute later.
        thread::sleep(Duration::from_millis(50));
        fake.grabbed.store(true, Ordering::Release);
        let woken = Instant::now();
        watchdog.thread().unpark();
        // The grab is released first, then the line written.
        while lines(&fake).len() < 2 {
            assert!(woken.elapsed() < Duration::from_secs(5), "never released");
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(lines(&fake), ["stuck", "released"]);
        assert!(!fake.grabbed());

        // Hints up end it, so that the thread stops.
        fake.shown.store(true, Ordering::Release);
        watchdog.thread().unpark();
        end.recv_timeout(Duration::from_secs(5)).unwrap();
        fake.hung.store(false, Ordering::Release);
    }
}
