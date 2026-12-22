// SPDX-License-Identifier: GPL-3.0-or-later
//! PC scan codes (set 1) ↔ [`PhysicalKey`].
//!
//! A scan code names a key position, whatever the layout prints on it. This
//! is what Windows' low-level keyboard hook reports, except for right Shift
//! ([`from_hook`]), and Linux evdev codes are the same numbers for these
//! keys. Extended keys (the second Ctrl and Alt, the Windows keys, the
//! arrows, numpad Enter, ...) carry [`EXTENDED`], as `MapVirtualKeyEx`
//! expects.

use hootkey_core::PhysicalKey;

/// Marks an extended (E0-prefixed) scan code.
pub const EXTENDED: u32 = 0xE000;

const TABLE: &[(PhysicalKey, u32)] = {
    use PhysicalKey::*;
    &[
        (Escape, 0x01),
        (Digit1, 0x02),
        (Digit2, 0x03),
        (Digit3, 0x04),
        (Digit4, 0x05),
        (Digit5, 0x06),
        (Digit6, 0x07),
        (Digit7, 0x08),
        (Digit8, 0x09),
        (Digit9, 0x0A),
        (Digit0, 0x0B),
        (Minus, 0x0C),
        (Equal, 0x0D),
        (Backspace, 0x0E),
        (Tab, 0x0F),
        (KeyQ, 0x10),
        (KeyW, 0x11),
        (KeyE, 0x12),
        (KeyR, 0x13),
        (KeyT, 0x14),
        (KeyY, 0x15),
        (KeyU, 0x16),
        (KeyI, 0x17),
        (KeyO, 0x18),
        (KeyP, 0x19),
        (BracketLeft, 0x1A),
        (BracketRight, 0x1B),
        (Enter, 0x1C),
        (KeyA, 0x1E),
        (KeyS, 0x1F),
        (KeyD, 0x20),
        (KeyF, 0x21),
        (KeyG, 0x22),
        (KeyH, 0x23),
        (KeyJ, 0x24),
        (KeyK, 0x25),
        (KeyL, 0x26),
        (Semicolon, 0x27),
        (Quote, 0x28),
        (Backquote, 0x29),
        (Backslash, 0x2B),
        (KeyZ, 0x2C),
        (KeyX, 0x2D),
        (KeyC, 0x2E),
        (KeyV, 0x2F),
        (KeyB, 0x30),
        (KeyN, 0x31),
        (KeyM, 0x32),
        (Comma, 0x33),
        (Period, 0x34),
        (Slash, 0x35),
        (Space, 0x39),
        (CapsLock, 0x3A),
        (F1, 0x3B),
        (F2, 0x3C),
        (F3, 0x3D),
        (F4, 0x3E),
        (F5, 0x3F),
        (F6, 0x40),
        (F7, 0x41),
        (F8, 0x42),
        (F9, 0x43),
        (F10, 0x44),
        (F11, 0x57),
        (F12, 0x58),
        // What Windows maps VK_F13 to VK_F24 to (checked 2026-12-11), and
        // what HID keyboards' F13 to F24 send. F24 isn't next to F23.
        (F13, 0x64),
        (F14, 0x65),
        (F15, 0x66),
        (F16, 0x67),
        (F17, 0x68),
        (F18, 0x69),
        (F19, 0x6A),
        (F20, 0x6B),
        (F21, 0x6C),
        (F22, 0x6D),
        (F23, 0x6E),
        (F24, 0x76),
    ]
};

/// The key at a scan code; keys without a name become [`PhysicalKey::Other`]
/// carrying the scan code (with [`EXTENDED`] if set).
pub fn to_physical(scan: u32) -> PhysicalKey {
    TABLE
        .iter()
        .find(|&&(_, s)| s == scan)
        .map_or(PhysicalKey::Other(scan), |&(k, _)| k)
}

/// The scan code of a key, with [`EXTENDED`] if it is an extended key.
pub fn from_physical(key: PhysicalKey) -> Option<u32> {
    match key {
        PhysicalKey::Other(scan) => Some(scan),
        _ => TABLE.iter().find(|&&(k, _)| k == key).map(|&(_, s)| s),
    }
}

/// The modifier keys, left and right apart, so releasing one of two held
/// Shift keys leaves Shift down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModifierKey {
    LeftCtrl,
    RightCtrl,
    LeftShift,
    RightShift,
    LeftAlt,
    /// AltGr on many layouts, which Windows reports as Ctrl + right Alt.
    RightAlt,
    LeftMeta,
    RightMeta,
}

/// The scan code used here for one from Windows' keyboard hook, where
/// [`EXTENDED`] stands for the hook's extended flag.
///
/// The flag means an E0 prefix, except on two keys that Windows' layouts mark
/// extended without one: right Shift, a plain 0x36, and Num Lock, a plain
/// 0x45 (216 of Windows 11's 217 layout files, checked 2026-12-22). Only right
/// Shift is converted, as nothing here knows Num Lock by its scan code. None
/// of the layouts has a key at E0 36.
pub fn from_hook(scan: u32) -> u32 {
    const MARKED_RIGHT_SHIFT: u32 = EXTENDED | 0x36;
    match scan {
        MARKED_RIGHT_SHIFT => 0x36,
        _ => scan,
    }
}

pub fn modifier(scan: u32) -> Option<ModifierKey> {
    use ModifierKey::*;
    Some(match scan {
        0x1D => LeftCtrl,
        0xE01D => RightCtrl,
        0x2A => LeftShift,
        0x36 => RightShift,
        0x38 => LeftAlt,
        0xE038 => RightAlt,
        0xE05B => LeftMeta,
        0xE05C => RightMeta,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::ModifierKey::RightShift;
    use super::*;
    use hootkey_core::{DEFAULT_ALPHABET, PhysicalKey};

    #[test]
    fn every_named_key_round_trips() {
        for &(key, scan) in TABLE {
            assert_eq!(from_physical(key), Some(scan));
            assert_eq!(to_physical(scan), key);
        }
    }

    #[test]
    fn scan_codes_are_unique() {
        for (i, a) in TABLE.iter().enumerate() {
            assert!(
                TABLE[i + 1..].iter().all(|b| b.1 != a.1 && b.0 != a.0),
                "{a:?}"
            );
        }
    }

    #[test]
    fn the_default_alphabet_is_the_home_row_then_g_and_h() {
        let scans: Vec<_> = DEFAULT_ALPHABET
            .iter()
            .filter_map(|&k| from_physical(k))
            .collect();
        assert_eq!(
            scans,
            vec![0x1E, 0x1F, 0x20, 0x21, 0x24, 0x25, 0x26, 0x27, 0x22, 0x23]
        );
    }

    #[test]
    fn unnamed_and_extended_keys_carry_their_scan_code() {
        // The ISO key between left Shift and Z, and numpad Enter.
        assert_eq!(to_physical(0x56), PhysicalKey::Other(0x56));
        assert_eq!(to_physical(EXTENDED | 0x1C), PhysicalKey::Other(0xE01C));
        assert_eq!(from_physical(PhysicalKey::Other(0xE01C)), Some(0xE01C));
    }

    #[test]
    fn left_and_right_modifiers_are_told_apart() {
        assert_eq!(modifier(0x1D), Some(ModifierKey::LeftCtrl));
        assert_eq!(modifier(EXTENDED | 0x1D), Some(ModifierKey::RightCtrl));
        assert_eq!(modifier(EXTENDED | 0x38), Some(ModifierKey::RightAlt));
        assert_eq!(modifier(0x1E), None);
    }

    #[test]
    fn only_right_shift_loses_the_hooks_extended_flag() {
        assert_eq!(from_hook(EXTENDED | 0x36), 0x36);
        assert_eq!(modifier(from_hook(EXTENDED | 0x36)), Some(RightShift));
        for scan in (0..=0xFF).chain(EXTENDED..=EXTENDED | 0xFF) {
            if scan != EXTENDED | 0x36 {
                assert_eq!(from_hook(scan), scan, "{scan:#x}");
            }
        }
    }
}
