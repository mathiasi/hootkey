// SPDX-License-Identifier: GPL-3.0-or-later
//! A monitor's stable device ID, for the calibration file (D-068): the
//! device interface path of the monitor on `\\.\DISPLAYn`. Unlike the
//! display number it stays with the monitor when Windows numbers the
//! displays anew, and it tells two monitors of one model apart.

#![allow(unsafe_code, reason = "EnumDisplayDevicesW")]

use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW};
use windows::core::PCWSTR;

/// `EDD_GET_DEVICE_INTERFACE_NAME`: DeviceID is the interface path.
const INTERFACE_NAME: u32 = 1;

/// The device interface path of the active monitor on this display
/// (`\\.\DISPLAYn`), or None if there is none.
pub fn monitor_device(display: &str) -> Option<String> {
    let wide: Vec<u16> = display.encode_utf16().chain(Some(0)).collect();
    for i in 0.. {
        let mut dd = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: a null-terminated name that outlives the call, and a
        // struct with its size set.
        if !unsafe { EnumDisplayDevicesW(PCWSTR(wide.as_ptr()), i, &mut dd, INTERFACE_NAME) }
            .as_bool()
        {
            return None;
        }
        if dd.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0 == 0 {
            continue;
        }
        let id = text(&dd.DeviceID);
        if !id.is_empty() {
            return Some(id);
        }
    }
    None
}

fn text(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_ends_at_the_first_null() {
        let w: Vec<u16> = "ab\0cd".encode_utf16().collect();
        assert_eq!(text(&w), "ab");
        assert_eq!(text(&[]), "");
    }

    #[test]
    fn no_display_has_no_device() {
        assert_eq!(monitor_device(r"\\.\DISPLAY999"), None);
    }
}
