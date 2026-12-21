// SPDX-License-Identifier: GPL-3.0-or-later
//! What the watchdog ([`crate::watchdog`], D-033) watches in the Mac app.
//!
//! - **The question goes through the main queue.** The watchdog asks the
//!   main thread to raise [`BEAT`] with a block on the main dispatch queue,
//!   which runs as soon as the main thread gets to it. A timer would do, but
//!   App Nap may put timers off for seconds in an app with no windows, which
//!   would look like a hang.
//! - **The keyboard and the overlay** change with each start of the engine
//!   (a reload, a display change, Accessibility switched on), so the app
//!   puts the newest ones in a [`Slot`] and the watchdog reads them there.
//! - **A released grab** ends the invoke once the main thread answers again:
//!   the app is told through the main queue, behind the stalled work.
//! - **The end** is `_exit`, which runs nothing else: no `atexit` handlers,
//!   no destructors, nothing that could wait on the hung main thread. The
//!   window server then removes the panels.

#![allow(
    unsafe_code,
    reason = "_exit, which ends the process without running anything else"
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::Thread;

use dispatch2::DispatchQueue;
use hootkey_input::mac::GrabRelease;

use crate::exits::ExitLine;
use crate::watchdog::{self, Hints, Pace, Watched};

/// Raised by the main thread each time the watchdog asks.
static BEAT: AtomicU64 = AtomicU64::new(0);

/// The exit code after the watchdog ended a hung Hootkey.
const ENDED: i32 = 3;

/// What the watchdog checks: the running engine's keyboard and overlay.
#[derive(Clone, Debug)]
pub struct Watching {
    pub grab: GrabRelease,
    /// Whether hints, or calibration's dot or note, are up
    /// ([`hootkey_overlay::mac::MacOverlay::shown`]).
    pub shown: Arc<AtomicBool>,
}

/// Where the app puts what the watchdog checks; empty while the engine
/// isn't running.
#[derive(Clone, Debug, Default)]
pub struct Slot(Arc<Mutex<Option<Watching>>>);

impl Slot {
    pub fn set(&self, watching: Option<Watching>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = watching;
    }

    fn with<T>(&self, f: impl FnOnce(&Watching) -> T) -> Option<T> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(f)
    }
}

struct App {
    exits: PathBuf,
    slot: Slot,
    /// Runs on the main thread after a release, once it answers again.
    released: fn(),
}

impl Watched for App {
    fn hints(&self) -> Hints {
        Hints::End
    }

    fn ask(&self) {
        DispatchQueue::main().exec_async(|| {
            BEAT.fetch_add(1, Ordering::AcqRel);
        });
    }

    fn beat(&self) -> u64 {
        BEAT.load(Ordering::Acquire)
    }

    fn grabbed(&self) -> bool {
        self.slot.with(|w| w.grab.is_grabbed()).unwrap_or(false)
    }

    fn shown(&self) -> bool {
        self.slot
            .with(|w| w.shown.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    fn release(&self) {
        self.slot.with(|w| w.grab.release());
        let released = self.released;
        DispatchQueue::main().exec_async(released);
    }

    fn log(&self, line: &ExitLine) {
        let _ = line.append(&self.exits);
        tracing::warn!(kind = %line.kind, "the main thread: {}", line.message);
    }

    fn take_down(&self) {
        // SAFETY: ends the process at once. Nothing else runs, so nothing
        // can wait on the hung main thread.
        unsafe { libc::_exit(ENDED) }
    }
}

/// Starts the watchdog for the app's whole run. `released` runs on the main
/// thread after the watchdog released a grab, once that thread answers.
/// The thread is returned for the tap's waker to unpark when a grab starts.
pub fn start(exits: PathBuf, slot: Slot, released: fn()) -> Option<Thread> {
    let app = App {
        exits,
        slot,
        released,
    };
    match watchdog::spawn(app, Pace::DEFAULT) {
        Ok(handle) => Some(handle.thread().clone()),
        Err(e) => {
            tracing::warn!("can't watch the main thread: {e}");
            None
        }
    }
}
