// SPDX-License-Identifier: GPL-3.0-or-later
//! Mac virtual key codes (`kVK_*` in HIToolbox's Events.h) for M1's
//! `PhysicalKey`, and the scan codes M1's `grab.rs` works on.

use hootkey_core::PhysicalKey;
use hootkey_input::scancode;

pub const CAPS_LOCK: u16 = 0x39;
pub const ESCAPE: u16 = 0x35;
/// `kVK_F18`: what Caps Lock becomes in `remap`.
pub const F18: u16 = 0x4F;
/// The two keys that ISO and ANSI keyboards swap; see [`table`].
pub const ISO_SECTION: u16 = 0x0A;
pub const ANSI_GRAVE: u16 = 0x32;

/// On ANSI keyboards `kVK_ANSI_Grave` is left of 1. On ISO keyboards the key
/// left of 1 reports `kVK_ISO_Section`, and the extra key left of Z reports
/// `kVK_ANSI_Grave`: the two swap. `iso` picks which.
///
/// Checked by pressing them on 2026-11-27 (I-keys.md): this Mac's Danish
/// keyboard sends ISO's codes, and each of its key events says ISO
/// (`kCGKeyboardEventKeyboardType` 92). But `iso` must come from that field
/// of each event: the spike's commands take it from `LMGetKbdType`, which
/// follows the last key event from any source and read ANSI the same day.
pub fn table(iso: bool) -> Vec<(PhysicalKey, u16)> {
    use PhysicalKey::*;
    let mut t = vec![
        (KeyA, 0x00),
        (KeyS, 0x01),
        (KeyD, 0x02),
        (KeyF, 0x03),
        (KeyH, 0x04),
        (KeyG, 0x05),
        (KeyZ, 0x06),
        (KeyX, 0x07),
        (KeyC, 0x08),
        (KeyV, 0x09),
        (KeyB, 0x0B),
        (KeyQ, 0x0C),
        (KeyW, 0x0D),
        (KeyE, 0x0E),
        (KeyR, 0x0F),
        (KeyY, 0x10),
        (KeyT, 0x11),
        (Digit1, 0x12),
        (Digit2, 0x13),
        (Digit3, 0x14),
        (Digit4, 0x15),
        (Digit6, 0x16),
        (Digit5, 0x17),
        (Equal, 0x18),
        (Digit9, 0x19),
        (Digit7, 0x1A),
        (Minus, 0x1B),
        (Digit8, 0x1C),
        (Digit0, 0x1D),
        (BracketRight, 0x1E),
        (KeyO, 0x1F),
        (KeyU, 0x20),
        (BracketLeft, 0x21),
        (KeyI, 0x22),
        (KeyP, 0x23),
        (Enter, 0x24),
        (KeyL, 0x25),
        (KeyJ, 0x26),
        (Quote, 0x27),
        (KeyK, 0x28),
        (Semicolon, 0x29),
        (Backslash, 0x2A),
        (Comma, 0x2B),
        (Slash, 0x2C),
        (KeyN, 0x2D),
        (KeyM, 0x2E),
        (Period, 0x2F),
        (Tab, 0x30),
        (Space, 0x31),
        (Backspace, 0x33),
        (Escape, 0x35),
        (CapsLock, 0x39),
        (F1, 0x7A),
        (F2, 0x78),
        (F3, 0x63),
        (F4, 0x76),
        (F5, 0x60),
        (F6, 0x61),
        (F7, 0x62),
        (F8, 0x64),
        (F9, 0x65),
        (F10, 0x6D),
        (F11, 0x67),
        (F12, 0x6F),
    ];
    t.push((Backquote, if iso { ISO_SECTION } else { ANSI_GRAVE }));
    t
}

/// The scan code `grab.rs` sees for a Mac key code: a named key's PC scan
/// code, a modifier's, or the Mac code above any PC one for the rest.
pub fn scan(code: u16, iso: bool) -> u32 {
    if let Some(m) = modifier(code) {
        return m.1;
    }
    table(iso)
        .iter()
        .find(|(_, c)| *c == code)
        .and_then(|(k, _)| scancode::from_physical(*k))
        .unwrap_or(0x1_0000 | u32::from(code))
}

/// A modifier's key code: its device flag (left and right apart), and its
/// PC scan code.
pub fn modifier(code: u16) -> Option<(u64, u32)> {
    Some(match code {
        0x3B => (0x0000_0001, 0x1D),   // left Control
        0x3E => (0x0000_2000, 0xE01D), // right Control
        0x38 => (0x0000_0002, 0x2A),   // left Shift
        0x3C => (0x0000_0004, 0x36),   // right Shift
        0x3A => (0x0000_0020, 0x38),   // left Option
        0x3D => (0x0000_0040, 0xE038), // right Option
        0x37 => (0x0000_0008, 0xE05B), // left Command
        0x36 => (0x0000_0010, 0xE05C), // right Command
        _ => return None,
    })
}
