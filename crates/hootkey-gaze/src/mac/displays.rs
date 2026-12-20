// SPDX-License-Identifier: GPL-3.0-or-later
//! A display's stable ID, for the calibration file (D-068): its UUID. Its
//! number, which is the monitor's ID elsewhere, can change when the Mac
//! starts or a display is plugged in again.

#![allow(unsafe_code, reason = "ColorSync's one call")]

use std::ptr::NonNull;

use hootkey_core::MonitorId;
use objc2_core_foundation::{CFRetained, CFUUID};

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C" {
    /// From ColorSyncDevice.h; the caller owns the result.
    fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> *mut CFUUID;
}

/// The UUID of the display with this number, or None if there is none.
pub fn monitor_device(id: MonitorId) -> Option<String> {
    // SAFETY: takes any number; the result is ours to release.
    let uuid =
        unsafe { CFRetained::from_raw(NonNull::new(CGDisplayCreateUUIDFromDisplayID(id.0))?) };
    Some(CFUUID::new_string(None, Some(&uuid))?.to_string())
}

#[cfg(test)]
mod tests {
    use objc2_core_graphics::CGGetActiveDisplayList;

    use super::*;

    fn displays() -> Vec<MonitorId> {
        let mut ids = [0; 16];
        let mut n = 0;
        // SAFETY: room for 16, and the count in our own local.
        unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut n) };
        ids[..n as usize].iter().map(|&id| MonitorId(id)).collect()
    }

    #[test]
    fn each_display_has_its_own_uuid() {
        let displays = displays();
        let mut all: Vec<String> = displays
            .iter()
            .map(|&id| monitor_device(id).expect("a display has a UUID"))
            .collect();
        println!("{} displays", all.len());
        // 8-4-4-4-12 hex digits.
        assert!(all.iter().all(|u| u.len() == 36));
        // The same at the next look, and no two alike.
        let again = displays.iter().filter_map(|&id| monitor_device(id));
        assert!(all.iter().cloned().eq(again));
        all.sort();
        all.dedup();
        assert_eq!(all.len(), displays.len());
    }

    #[test]
    fn a_display_that_isnt_there_has_none() {
        // Not 0: macOS takes that as the main display.
        assert_eq!(monitor_device(MonitorId(1000)), None);
    }
}
