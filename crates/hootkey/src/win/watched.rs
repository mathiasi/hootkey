// SPDX-License-Identifier: GPL-3.0-or-later
//! What the watchdog ([`crate::watchdog`], D-033, D-073) watches in the
//! Windows app.
//!
//! - **The question is a message** to the app's window,
//!   [`super::sys::Message::Beat`], which the window procedure answers as
//!   soon as the main thread handles messages, in a nested loop (the tray
//!   menu) too. The one-second timer won't do: Windows makes `WM_TIMER` only
//!   when the queue is empty, so it would miss checks at 250 ms.
//! - **The keyboard and the overlay** change with each start of the engine
//!   (a reload, a display change, an unlock), so the app puts the newest
//!   ones in a [`Slot`] and the watchdog reads them there.
//! - **The hints are hidden from the watchdog's thread,** with the grab's
//!   release: each monitor's overlay has a render thread of its own, which
//!   takes the hide straight from it. Nothing ends the process, so a
//!   Hootkey whose main thread comes back goes on.
//! - **A release ends the invoke or the calibration** once the main thread
//!   answers again: the watchdog marks it ([`take_released`]) and posts a
//!   wake-up, which comes behind the stalled work.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::Thread;

use hootkey_input::win::GrabRelease;
use hootkey_overlay::win::Hider;

use super::sys::AppWindow;
use crate::exits::ExitLine;
use crate::watchdog::{self, Hints, Pace, Watched};

/// Raised by the main thread each time the watchdog asks.
static BEAT: AtomicU64 = AtomicU64::new(0);
/// The watchdog released the grab or hid the hints, and the app hasn't
/// heard yet.
static RELEASED: AtomicBool = AtomicBool::new(false);

/// The main thread's answer to [`super::sys::Message::Beat`].
pub fn answer() {
    BEAT.fetch_add(1, Ordering::AcqRel);
}

/// Whether the watchdog released something since this was last asked.
pub fn take_released() -> bool {
    RELEASED.swap(false, Ordering::AcqRel)
}

/// What the watchdog checks: the running engine's keyboard and overlay.
#[derive(Clone, Debug)]
pub struct Watching {
    pub grab: GrabRelease,
    pub hints: Hider,
}

/// Where the app puts what the watchdog checks; empty while the engine
/// isn't running. Emptied before the engine goes, whose hook and render
/// threads the handles in it reach.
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
    window: AppWindow,
}

impl App {
    /// Tells the app, for when its main thread answers again.
    fn tell(&self) {
        RELEASED.store(true, Ordering::Release);
        self.window.wake();
    }
}

impl Watched for App {
    fn hints(&self) -> Hints {
        Hints::Hide
    }

    fn ask(&self) {
        self.window.beat();
    }

    fn beat(&self) -> u64 {
        BEAT.load(Ordering::Acquire)
    }

    fn grabbed(&self) -> bool {
        self.slot.with(|w| w.grab.is_grabbed()).unwrap_or(false)
    }

    fn shown(&self) -> bool {
        self.slot.with(|w| w.hints.shown()).unwrap_or(false)
    }

    fn release(&self) {
        self.slot.with(|w| w.grab.release());
        self.tell();
    }

    fn log(&self, line: &ExitLine) {
        let _ = line.append(&self.exits);
        tracing::warn!(kind = %line.kind, "the main thread: {}", line.message);
    }

    fn take_down(&self) {
        self.slot.with(|w| w.hints.hide());
        self.tell();
    }
}

/// Starts the watchdog for the app's whole run. The thread is returned for
/// the hook's waker to unpark when a grab starts.
pub fn start(exits: PathBuf, slot: Slot, window: AppWindow) -> Option<Thread> {
    let app = App {
        exits,
        slot,
        window,
    };
    match watchdog::spawn(app, Pace::DEFAULT) {
        Ok(handle) => Some(handle.thread().clone()),
        Err(e) => {
            tracing::warn!("can't watch the main thread: {e}");
            None
        }
    }
}
