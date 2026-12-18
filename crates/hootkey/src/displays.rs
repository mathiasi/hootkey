// SPDX-License-Identifier: GPL-3.0-or-later
//! What a display change does to the hints: docking, undocking, resolution
//! and scale. The same for both apps, and platform-free, so that it is
//! tested everywhere. How each hears of a change, and waits for a burst of
//! them to settle, is its own (`win/sys.rs`, `mac/displays.rs`).

#![forbid(unsafe_code)]

use hootkey_core::Monitor;

/// Whether the hints start again once the displays are `now`. `drawn_on` is
/// what the running hints are on: `None` while nothing runs, as after a
/// start that failed, perhaps for want of the display that just came. Only
/// `allowed` hints start: not paused, and nothing else keeps them off, such
/// as a locked session or a missing permission.
///
/// The same displays change nothing: a burst of changes can end where it
/// began, as when a display wakes.
pub fn starts_again(drawn_on: Option<&[Monitor]>, now: &[Monitor], allowed: bool) -> bool {
    allowed && drawn_on != Some(now)
}

#[cfg(test)]
mod tests {
    use hootkey_core::{GlobalPoint, MonitorId};

    use super::*;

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
    fn only_different_displays_start_running_hints_again() {
        let two = [display(1, 2560, 0.0), display(2, 6016, 1280.0)];
        let again = |from: &[Monitor], to: &[Monitor]| starts_again(Some(from), to, true);
        assert!(!again(&two, &two.clone()), "the same two");
        assert!(again(&two, &two[..1]), "one unplugged");
        assert!(again(&two[..1], &two), "one plugged in");
        let moved = [display(1, 2560, 0.0), display(2, 6016, -3008.0)];
        assert!(again(&two, &moved), "arranged differently");
        let scaled = [display(1, 2560, 0.0), display(2, 5120, 1280.0)];
        assert!(again(&two, &scaled), "another resolution");
    }

    #[test]
    fn a_display_change_starts_hints_that_could_not_start() {
        let one = [display(1, 2560, 0.0)];
        assert!(starts_again(None, &one, true));
    }

    #[test]
    fn hints_that_are_kept_off_stay_off() {
        let one = [display(1, 2560, 0.0)];
        let two = [display(1, 2560, 0.0), display(2, 6016, 1280.0)];
        assert!(!starts_again(None, &one, false));
        assert!(!starts_again(Some(&one), &two, false));
    }
}
