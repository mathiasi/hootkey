// SPDX-License-Identifier: GPL-3.0-or-later
//! Display changes: docking, undocking, resolution and scale. macOS posts
//! `NSApplicationDidChangeScreenParametersNotification` for each, several
//! in a row when docking, so the app acts [`SETTLE`] after the last one, as
//! on Windows and in Spike J (M3.md, Overlay).

#![allow(
    unsafe_code,
    reason = "a class to receive the notification, and the notification centre's calls"
)]

use std::time::Duration;

use hootkey_core::Monitor;
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol};

/// How long after the last change the app acts.
pub const SETTLE: Duration = Duration::from_millis(500);

/// Tells the last change of a burst from the ones before it.
#[derive(Debug, Default)]
pub struct Settle {
    latest: u64,
}

impl Settle {
    /// A change came; its number.
    pub fn change(&mut self) -> u64 {
        self.latest += 1;
        self.latest
    }

    /// Whether change `n` is still the latest, so it's time to act.
    pub fn is_latest(&self, n: u64) -> bool {
        n == self.latest
    }
}

/// Whether the panels need making again: the displays aren't the same as
/// before. A burst can end where it began, as when a display wakes.
pub fn differ(before: &[Monitor], now: &[Monitor]) -> bool {
    before != now
}

struct Ivars {
    on_change: fn(),
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Observer
    // doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Observer;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Observer {}

    impl Observer {
        #[unsafe(method(screensChanged:))]
        fn screens_changed(&self, _note: &NSNotification) {
            (self.ivars().on_change)();
        }
    }
);

/// Calls `on_change` on the main thread at every screen change, for as
/// long as it lives.
pub struct Watch {
    observer: Retained<Observer>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}

impl Watch {
    pub fn new(mtm: MainThreadMarker, on_change: fn()) -> Self {
        let this = Observer::alloc(mtm).set_ivars(Ivars { on_change });
        // SAFETY: NSObject's init, on an object just allocated.
        let observer: Retained<Observer> = unsafe { msg_send![super(this), init] };
        // SAFETY: the name is AppKit's constant, which lives as long as the
        // process. The observer has the method, which takes the
        // notification, and `Drop` removes it before it is freed.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &observer,
                sel!(screensChanged:),
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
            );
        }
        Self { observer }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the observer added in `new`.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(&self.observer) };
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::{GlobalPoint, MonitorId};

    use super::*;

    #[test]
    fn only_the_last_change_of_a_burst_acts() {
        let mut settle = Settle::default();
        let first = settle.change();
        let second = settle.change();
        let third = settle.change();
        assert!(!settle.is_latest(first));
        assert!(!settle.is_latest(second));
        assert!(settle.is_latest(third));
        let fourth = settle.change();
        assert!(!settle.is_latest(third), "a later change wins");
        assert!(settle.is_latest(fourth));
    }

    fn display(id: u32, width: u32, x: f64) -> Monitor {
        Monitor {
            id: MonitorId(id),
            name: String::new(),
            size_px: (width, 1600),
            scale: 2.0,
            origin: GlobalPoint::new(x, 0.0),
            px_per_global: 2.0,
            primary: id == 1,
        }
    }

    #[test]
    fn only_different_displays_need_new_panels() {
        let two = [display(1, 2560, 0.0), display(2, 6016, 1280.0)];
        assert!(!differ(&two, &two.clone()), "the same two");
        assert!(differ(&two, &two[..1]), "one unplugged");
        assert!(differ(&two[..1], &two), "one plugged in");
        let moved = [display(1, 2560, 0.0), display(2, 6016, -3008.0)];
        assert!(differ(&two, &moved), "arranged differently");
        let scaled = [display(1, 2560, 0.0), display(2, 5120, 1280.0)];
        assert!(differ(&two, &scaled), "another resolution");
    }
}
