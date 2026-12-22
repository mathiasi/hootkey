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
//!   ones in a [`Slot`] and the watchdog reads them there. The keyboard goes
//!   in as soon as its hook runs, before the overlays start: each waits for
//!   its monitor's graphics driver, which may hang, and the hotkey grabs the
//!   keyboard meanwhile. They wait for it as they end too, so the hook goes
//!   before them.
//! - **The hints are hidden from the watchdog's thread,** with the grab's
//!   release: each monitor's overlay has a render thread of its own, which
//!   takes the hide straight from it. Nothing ends the process, so a
//!   Hootkey whose main thread comes back goes on.
//! - **A release ends the invoke or the calibration** once the main thread
//!   answers again: the watchdog marks it ([`take_released`]) and posts a
//!   wake-up, which comes behind the stalled work.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// What the watchdog checks: the keyboard and the overlay of the engine that
/// runs or starts.
#[derive(Clone, Debug)]
pub struct Watching {
    pub grab: GrabRelease,
    /// None while the overlays start: it reaches only render threads that
    /// have started, and nothing is up yet.
    pub hints: Option<Hider>,
}

/// Emptied once a running engine's hook has gone, and before its render
/// threads do, which the handles in it reach. A start that fails empties it
/// right after both went.
pub type Slot = watchdog::Slot<Watching>;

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
        self.slot
            .with(|w| w.hints.as_ref().is_some_and(Hider::shown))
            .unwrap_or(false)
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
        self.slot.with(|w| w.hints.as_ref().map(Hider::hide));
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
