// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening, closing and parking a stream from another thread, and hearing
//! from it that it ended by itself.

#![forbid(unsafe_code)]

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hootkey_core::Timestamp;

/// What a stream should do, as its [`Switch`] says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Capture {
    /// Capturing.
    #[default]
    Open,
    /// The duplication goes and the device stays, so opening again gives a
    /// first image in about 9 ms instead of about 120 ms on NVIDIA (D-034):
    /// for a full-screen app in front, opened again at the hotkey.
    Closed,
    /// The device goes too, and with it the driver's thread that wakes 65
    /// times a second on NVIDIA (PLAN.md, What we know): for a still screen
    /// with no input, and for vision switched off. Opening again makes a new
    /// device, 103–199 ms on NVIDIA (D-034).
    Parked,
}

/// Why the user's side keeps a stream from capturing. It then stays off
/// until its switch next opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// The system's permission isn't there.
    NotAllowed,
    /// Someone stopped it with the system's own control: the Mac's recording
    /// indicator in the menu bar.
    Stopped,
}

/// How often a [`Switch`] had been opened when a refusal was told, or when
/// its stream last looked. None yet, by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Openings(u64);

/// Whether a stream should capture, shared between its capture thread and
/// whoever decides. Stopped, a stream ends its waits for good.
#[derive(Clone, Debug, Default)]
pub struct Switch(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Clone, Copy, Debug, Default)]
struct State {
    capture: Capture,
    stopped: bool,
    /// How often it went from closed or parked to open.
    openings: u64,
    /// When the stream last ended by itself, until that is taken.
    lost: Option<Timestamp>,
    /// Why the user's side last ended it, until that is taken.
    refused: Option<Refusal>,
}

impl Switch {
    /// Open.
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, capture: Capture) {
        let mut s = self.state();
        if capture == Capture::Open && s.capture != Capture::Open {
            s.openings += 1;
        }
        s.capture = capture;
        drop(s);
        self.0.changed.notify_all();
    }

    pub fn get(&self) -> Capture {
        self.state().capture
    }

    /// What to do now, and whether to let go what is open first: the switch
    /// isn't open, or it was closed and opened again since the stream `seen`
    /// it last. Only a stream that starts again gives a whole image, and
    /// until one comes, whoever closed it takes what it had for old.
    pub fn look(&self, seen: &mut Openings) -> (Capture, bool) {
        let s = *self.state();
        let now = Openings(s.openings);
        let reopened = std::mem::replace(seen, now) != now;
        (s.capture, s.capture != Capture::Open || reopened)
    }

    /// Open, or closed with the device kept.
    pub fn set_open(&self, open: bool) {
        self.set(if open { Capture::Open } else { Capture::Closed });
    }

    pub fn is_open(&self) -> bool {
        let s = *self.state();
        s.capture == Capture::Open && !s.stopped
    }

    /// Parked: the device should go too.
    pub fn is_parked(&self) -> bool {
        self.state().capture == Capture::Parked
    }

    pub fn stop(&self) {
        self.state().stopped = true;
        self.0.changed.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// The stream has ended by itself, or couldn't start, though the switch
    /// is open: from `at` on it sees nothing, until its next frame. So it is
    /// on Windows while its monitor is rotated.
    pub fn report_lost(&self, at: Timestamp) {
        let mut s = self.state();
        s.lost = s.lost.max(Some(at));
    }

    /// When the stream last ended by itself, if that is news: it is given
    /// once. The stream's own calls can't tell in time, since they go on
    /// waiting for the next frame.
    pub fn take_lost(&self) -> Option<Timestamp> {
        self.state().lost.take()
    }

    /// The user's side ended the stream, or kept it from starting. Told
    /// beside [`Switch::report_lost`]. What it gives tells
    /// [`Switch::wait_reopened`] which openings came after.
    pub fn report_refused(&self, why: Refusal) -> Openings {
        let mut s = self.state();
        s.refused = Some(why);
        Openings(s.openings)
    }

    /// Why the user's side last ended the stream, if that is news: it is
    /// given once.
    pub fn take_refused(&self) -> Option<Refusal> {
        self.state().refused.take()
    }

    /// Waits up to `timeout` for the switch to be open. True if it is.
    pub fn wait_open(&self, timeout: Duration) -> bool {
        let s = self.state();
        let (s, _) = self
            .0
            .changed
            .wait_timeout_while(s, timeout, |s| s.capture != Capture::Open && !s.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        s.capture == Capture::Open && !s.stopped
    }

    /// Waits up to `timeout` for the switch to change from `from`, or to
    /// stop. True if it changed.
    pub fn wait_change(&self, from: Capture, timeout: Duration) -> bool {
        let s = self.state();
        let (s, _) = self
            .0
            .changed
            .wait_timeout_while(s, timeout, |s| s.capture == from && !s.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        s.capture != from || s.stopped
    }

    /// Waits up to `timeout` for the switch to be open and to have been
    /// opened since `told`. True if it is. One that was closed and opened
    /// again before this looked counts too, as
    /// [`wait_change`](Self::wait_change) can't see.
    pub fn wait_reopened(&self, told: Openings, timeout: Duration) -> bool {
        let reopened = |s: &State| s.capture == Capture::Open && s.openings != told.0;
        let s = self.state();
        let (s, _) = self
            .0
            .changed
            .wait_timeout_while(s, timeout, |s| !reopened(s) && !s.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        reopened(&s) && !s.stopped
    }

    /// Sleeps for `d`, or until stopped.
    pub fn pause(&self, d: Duration) {
        let until = Instant::now() + d;
        let mut s = self.state();
        while !s.stopped {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = self
                .0
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn a_new_switch_is_open() {
        let s = Switch::new();
        assert!(s.is_open());
        assert_eq!(s.get(), Capture::Open);
        assert!(s.wait_open(Duration::ZERO));
    }

    #[test]
    fn closing_and_opening_from_another_thread_wakes_the_wait() {
        let s = Switch::new();
        s.set_open(false);
        assert!(!s.wait_open(Duration::from_millis(5)));
        let other = s.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            other.set_open(true);
        });
        let start = Instant::now();
        assert!(s.wait_open(Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_secs(5));
        t.join().unwrap();
    }

    #[test]
    fn parked_is_closed_too() {
        let s = Switch::new();
        s.set(Capture::Parked);
        assert!(s.is_parked());
        assert!(!s.is_open());
        assert!(!s.wait_open(Duration::from_millis(5)));
        s.set(Capture::Closed);
        assert!(!s.is_parked());
        assert!(!s.is_open());
    }

    #[test]
    fn a_change_ends_the_wait_for_one() {
        let s = Switch::new();
        s.set(Capture::Parked);
        assert!(!s.wait_change(Capture::Parked, Duration::from_millis(5)));
        let other = s.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            other.set(Capture::Closed);
        });
        let start = Instant::now();
        assert!(s.wait_change(Capture::Parked, Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_secs(5));
        t.join().unwrap();
    }

    #[test]
    fn a_stream_that_ended_is_news_once_and_the_last_time_counts() {
        let (stream, engine) = {
            let s = Switch::new();
            (s.clone(), s)
        };
        assert_eq!(engine.take_lost(), None);
        stream.report_lost(Timestamp(5));
        stream.report_lost(Timestamp(9));
        stream.report_lost(Timestamp(7));
        assert!(engine.is_open(), "the switch stays as it was set");
        assert_eq!(engine.take_lost(), Some(Timestamp(9)));
        assert_eq!(engine.take_lost(), None);
    }

    #[test]
    fn a_refusal_is_news_once_and_leaves_the_switch_as_it_was() {
        let s = Switch::new();
        assert_eq!(s.take_refused(), None);
        s.report_refused(Refusal::Stopped);
        assert!(s.is_open());
        assert_eq!(s.take_refused(), Some(Refusal::Stopped));
        assert_eq!(s.take_refused(), None);
    }

    #[test]
    fn a_reopening_counts_though_nobody_saw_it_closed() {
        let s = Switch::new();
        let reopen = |s: &Switch| {
            s.set(Capture::Parked);
            s.set_open(true);
        };
        // Before the refusal was told.
        reopen(&s);
        let told = s.report_refused(Refusal::Stopped);
        // Open already, so it isn't opened.
        s.set_open(true);
        assert!(!s.wait_reopened(told, Duration::from_millis(5)));
        s.set(Capture::Parked);
        assert!(!s.wait_reopened(told, Duration::from_millis(5)));
        s.set_open(true);
        assert!(s.wait_reopened(told, Duration::ZERO));
        // Opened since, but closed now.
        s.set(Capture::Closed);
        assert!(!s.wait_reopened(told, Duration::from_millis(5)));

        let told = s.report_refused(Refusal::Stopped);
        let other = s.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            reopen(&other);
        });
        let start = Instant::now();
        assert!(s.wait_reopened(told, Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_secs(5));
        t.join().unwrap();
    }

    #[test]
    fn a_stream_lets_go_what_was_closed_even_if_it_is_open_again() {
        let s = Switch::new();
        let mut seen = Openings::default();
        assert_eq!(s.look(&mut seen), (Capture::Open, false));
        s.set_open(true);
        assert_eq!(s.look(&mut seen), (Capture::Open, false), "it was open");
        for closed in [Capture::Closed, Capture::Parked] {
            s.set(closed);
            assert_eq!(s.look(&mut seen), (closed, true));
            s.set_open(true);
            s.look(&mut seen);
            assert_eq!(s.look(&mut seen), (Capture::Open, false));

            s.set(closed);
            s.set_open(true);
            assert_eq!(s.look(&mut seen), (Capture::Open, true));
            assert_eq!(s.look(&mut seen), (Capture::Open, false), "once");
        }
    }

    #[test]
    fn stopping_ends_waits_and_pauses() {
        let s = Switch::new();
        s.set_open(false);
        let other = s.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            other.stop();
        });
        let start = Instant::now();
        assert!(!s.wait_open(Duration::from_secs(5)));
        let told = s.report_refused(Refusal::Stopped);
        assert!(!s.wait_reopened(told, Duration::from_secs(5)));
        s.pause(Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(s.is_stopped());
        assert!(!s.is_open());
        t.join().unwrap();
    }
}
