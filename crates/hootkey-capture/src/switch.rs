// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening and closing a stream from another thread.

#![forbid(unsafe_code)]

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Whether a stream should capture, shared between its capture thread and
/// whoever decides. Closed, a stream lets its duplication go and keeps its
/// device, so opening again gives a first image in about 9 ms instead of
/// about 120 ms on NVIDIA (D-034): for a full-screen app in front, opened
/// again at the hotkey. Stopped, it ends its waits for good.
#[derive(Clone, Debug, Default)]
pub struct Switch(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Clone, Copy, Debug, Default)]
struct State {
    closed: bool,
    stopped: bool,
}

impl Switch {
    /// Open.
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_open(&self, open: bool) {
        self.state().closed = !open;
        self.0.changed.notify_all();
    }

    pub fn is_open(&self) -> bool {
        let s = *self.state();
        !s.closed && !s.stopped
    }

    pub fn stop(&self) {
        self.state().stopped = true;
        self.0.changed.notify_all();
    }

    pub fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// Waits up to `timeout` for the switch to be open. True if it is.
    pub fn wait_open(&self, timeout: Duration) -> bool {
        let s = self.state();
        let (s, _) = self
            .0
            .changed
            .wait_timeout_while(s, timeout, |s| s.closed && !s.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        !s.closed && !s.stopped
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
        s.pause(Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(s.is_stopped());
        assert!(!s.is_open());
        t.join().unwrap();
    }
}
