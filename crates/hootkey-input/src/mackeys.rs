// SPDX-License-Identifier: GPL-3.0-or-later
//! Mac virtual key codes (`kVK_*` in HIToolbox's `Events.h`) ↔ the PC scan
//! codes [`crate::grab`] works on, so the Mac's event tap runs M1's grab
//! unchanged (D-032). No platform code, so it is tested on every OS.
//!
//! **ISO and ANSI keyboards swap two codes.** On ANSI keyboards
//! `kVK_ANSI_Grave` is the key left of 1. On ISO keyboards the key left of 1
//! sends `kVK_ISO_Section`, and the extra key left of Z sends
//! `kVK_ANSI_Grave`. Checked by pressing them on a Danish ISO keyboard on
//! 2026-11-27 (docs/spikes/I-keys.md): left of 1 sent `0x0A`, left of Z
//! `0x32`, and each event said keyboard type 92, ISO.
//!
//! Which kind a keyboard is comes from each key event's own keyboard type
//! (`kCGKeyboardEventKeyboardType`), through a [`KindTable`]. Not from
//! `LMGetKbdType`: it follows the last key event from any source, and read
//! ANSI just before that check, on the same keyboard.

use hootkey_core::PhysicalKey;

use crate::scancode::{self, ModifierKey};

/// `kVK_ISO_Section`: left of 1 on ISO keyboards.
pub const ISO_SECTION: u16 = 0x0A;
/// `kVK_ANSI_Grave`: left of 1 on ANSI keyboards, left of Z on ISO ones.
pub const ANSI_GRAVE: u16 = 0x32;
/// `kVK_Escape`.
pub const ESCAPE: u16 = 0x35;
/// `kVK_Space`.
pub const SPACE: u16 = 0x31;

/// Mac codes without a PC scan code here sit above every PC scan code
/// (0xE0xx at most), so `PhysicalKey::Other` keeps them apart.
pub const OTHER: u32 = 0x1_0000;
const _: () = assert!(OTHER > scancode::EXTENDED + 0xFF);

/// The PC scan code of the key left of 1.
const BACKQUOTE_SCAN: u32 = 0x29;
/// The PC scan code of ISO's extra key, between left Shift and Z.
const ISO_EXTRA_SCAN: u32 = 0x56;

/// What `KBGetLayoutType` says a keyboard type is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyboardKind {
    #[default]
    Ansi,
    Iso,
    /// Taken as ANSI for the two swapped keys; no JIS keyboard was tried.
    Jis,
}

impl KeyboardKind {
    /// From `KBGetLayoutType`'s four-character code: `'ANSI'`, `'ISO '` or
    /// `'JIS '`. Anything else is taken as ANSI, Apple's default.
    pub fn from_layout_type(code: u32) -> Self {
        match &code.to_be_bytes() {
            b"ISO " => Self::Iso,
            b"JIS " => Self::Jis,
            _ => Self::Ansi,
        }
    }
}

/// Each keyboard type's kind. Carbon's keyboard calls may abort the process
/// off the main thread (Spike I), so the table is made there once and the
/// tap only looks types up.
#[derive(Clone, Debug)]
pub struct KindTable([KeyboardKind; 256]);

impl KindTable {
    /// Asks `kind_of` about every keyboard type, 0 to 255.
    pub fn new(mut kind_of: impl FnMut(u8) -> KeyboardKind) -> Self {
        Self(std::array::from_fn(|i| {
            kind_of(u8::try_from(i).unwrap_or(u8::MAX))
        }))
    }

    /// The kind for an event's keyboard type; ANSI outside 0 to 255.
    pub fn get(&self, keyboard_type: i64) -> KeyboardKind {
        u8::try_from(keyboard_type).map_or(KeyboardKind::Ansi, |t| self.0[usize::from(t)])
    }
}

/// Every named key's Mac code, except the key left of 1, which depends on
/// the keyboard ([`to_scan`], [`code_of`]).
const TABLE: &[(PhysicalKey, u16)] = {
    use PhysicalKey::*;
    &[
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
        (Space, SPACE),
        (Backspace, 0x33),
        (Escape, ESCAPE),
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
        // `Events.h` stops at F20: the Mac has no F21 to F24.
        (F13, 0x69),
        (F14, 0x6B),
        (F15, 0x71),
        (F16, 0x6A),
        (F17, 0x40),
        (F18, 0x4F),
        (F19, 0x50),
        (F20, 0x5A),
    ]
};

/// A modifier key as the tap sees it: a modifier change with this code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MacModifier {
    pub code: u16,
    pub key: ModifierKey,
    /// What [`crate::grab`] calls it.
    pub scan: u32,
    /// Its bit in the event's device flags (`NX_DEVICE*KEYMASK`), set while
    /// it is down, so left and right are told apart.
    pub device_flag: u64,
    /// Its generic bit (`kCGEventFlagMask*`), the same for left and right.
    pub generic_flag: u64,
}

/// `kCGEventFlagMaskAlphaShift`, `Shift`, `Control`, `Alternate` and
/// `Command`.
const CAPS_LOCK: u64 = 0x0001_0000;
const SHIFT: u64 = 0x0002_0000;
const CONTROL: u64 = 0x0004_0000;
const OPTION: u64 = 0x0008_0000;
const COMMAND: u64 = 0x0010_0000;

const MODIFIERS: &[MacModifier] = {
    use ModifierKey::*;
    const fn m(
        code: u16,
        key: ModifierKey,
        scan: u32,
        device_flag: u64,
        generic_flag: u64,
    ) -> MacModifier {
        MacModifier {
            code,
            key,
            scan,
            device_flag,
            generic_flag,
        }
    }
    &[
        m(0x3B, LeftCtrl, 0x1D, 0x0000_0001, CONTROL),
        m(0x3E, RightCtrl, 0xE01D, 0x0000_2000, CONTROL),
        m(0x38, LeftShift, 0x2A, 0x0000_0002, SHIFT),
        m(0x3C, RightShift, 0x36, 0x0000_0004, SHIFT),
        m(0x3A, LeftAlt, 0x38, 0x0000_0020, OPTION),
        m(0x3D, RightAlt, 0xE038, 0x0000_0040, OPTION),
        m(0x37, LeftMeta, 0xE05B, 0x0000_0008, COMMAND),
        m(0x36, RightMeta, 0xE05C, 0x0000_0010, COMMAND),
    ]
};

/// The modifier with Mac code `code`: Control, Shift, Option or Command,
/// left or right.
pub fn modifier(code: u16) -> Option<MacModifier> {
    MODIFIERS.iter().find(|m| m.code == code).copied()
}

/// The Mac code of a modifier key, for asking the system whether it is down.
pub fn modifier_code(key: ModifierKey) -> u16 {
    MODIFIERS
        .iter()
        .find(|m| m.key == key)
        .map_or(0, |m| m.code)
}

/// Whether an event's own flags say modifier `key` was down when the event
/// happened: its device bit is set, or, from a source that sets only the
/// generic bits, its generic bit, which then counts for left and right.
///
/// Every key event carries the flags of its own moment, so the answer can't
/// run ahead of the events the tap has seen, as the system's live key state
/// can when the tap gets an event late.
pub fn down_in(flags: u64, key: ModifierKey) -> bool {
    let Some(m) = MODIFIERS.iter().find(|m| m.key == key) else {
        return false;
    };
    if flags & m.device_flag != 0 {
        return true;
    }
    let sides = MODIFIERS
        .iter()
        .filter(|n| n.generic_flag == m.generic_flag)
        .fold(0, |bits, n| bits | n.device_flag);
    flags & m.generic_flag != 0 && flags & sides == 0
}

/// The key codes that text comes with. A program that types text has to give
/// its event some key code, and those looked at for D-qars4 give A's, which
/// is 0, or Space's.
pub const TEXT_CODES: [u16; 2] = [0x00, SPACE];

/// Whether an event that a program posted, with this key code and these
/// flags, may be text rather than a key: [`is_text`] then says. With ⇧, ⌃, ⌥
/// or ⌘ down or caps lock on it is taken as a key, since what a key gives then
/// isn't known. Caps lock gives other letters on some layouts, as on Thai.
pub fn may_be_text(code: u16, flags: u64) -> bool {
    TEXT_CODES.contains(&code) && flags & (CAPS_LOCK | SHIFT | CONTROL | OPTION | COMMAND) == 0
}

/// What a key gives by itself, in at most [`OwnText::MAX`] UTF-16 units, for
/// the main thread to hand to the tap in an atomic. Without a text, or with a
/// longer one, it is unknown, which is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnText(pub u64);

impl OwnText {
    pub const MAX: usize = 4;

    /// What a key gives, from the text macOS gave for it and from what its
    /// label shows. If they differ, macOS may have given the text of a layout
    /// that is no longer in use, and neither can be trusted to tell text from
    /// the key.
    pub fn of_key(text: &[u16], label: Option<char>) -> Self {
        let own = Self::pack(text);
        match label {
            Some(c) if !is_text(c.encode_utf16(&mut [0; 2]), own) => own,
            _ => Self::default(),
        }
    }

    fn pack(text: &[u16]) -> Self {
        if text.len() > Self::MAX || text.contains(&0) {
            return Self::default();
        }
        let packed = text
            .iter()
            .rev()
            .fold(0, |bits, &unit| bits << 16 | u64::from(unit));
        Self(packed)
    }

    fn units(self) -> impl Iterator<Item = u16> {
        (0..Self::MAX)
            .map(move |i| (self.0 >> (16 * i) & 0xFFFF) as u16)
            .take_while(|&unit| unit != 0)
    }
}

/// Whether `typed`, the text of an event that [`may_be_text`], was put there
/// by the program: it isn't `own`, what the event's key gives by itself. Of
/// `typed`, one unit more than [`OwnText::MAX`] is enough. Case is ignored,
/// because a key posted just as ⇧ goes up might have the capital. Without
/// either text there is nothing to go by, and it is a key.
///
/// Text that is just the key's own letter can't be told from the key by its
/// text, so an "a" sent with A's code is taken as a key (D-qars4).
pub fn is_text(typed: &[u16], own: OwnText) -> bool {
    fn lower(text: impl Iterator<Item = u16>) -> impl Iterator<Item = char> {
        char::decode_utf16(text)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .flat_map(char::to_lowercase)
    }
    let unknown = typed.is_empty() || own == OwnText::default();
    !unknown && !lower(typed.iter().copied()).eq(lower(own.units()))
}

/// The scan code [`crate::grab`] gets for Mac code `code` from a keyboard
/// of `kind`. Codes it has no name for become [`OTHER`] plus the code.
pub fn to_scan(code: u16, kind: KeyboardKind) -> u32 {
    if let Some(m) = modifier(code) {
        return m.scan;
    }
    match code {
        ISO_SECTION => BACKQUOTE_SCAN,
        ANSI_GRAVE if kind == KeyboardKind::Iso => ISO_EXTRA_SCAN,
        ANSI_GRAVE => BACKQUOTE_SCAN,
        _ => TABLE
            .iter()
            .find(|&&(_, c)| c == code)
            .and_then(|&(k, _)| scancode::from_physical(k))
            .unwrap_or(OTHER | u32::from(code)),
    }
}

/// The key at Mac code `code` on a keyboard of `kind`.
pub fn to_physical(code: u16, kind: KeyboardKind) -> PhysicalKey {
    scancode::to_physical(to_scan(code, kind))
}

/// The Mac code of `key` on a keyboard of `kind`, for asking the layout
/// what the key shows. `None` for a key the Mac has no code for here, such
/// as ISO's extra key on an ANSI keyboard.
pub fn code_of(key: PhysicalKey, kind: KeyboardKind) -> Option<u16> {
    match key {
        PhysicalKey::Backquote if kind == KeyboardKind::Iso => Some(ISO_SECTION),
        PhysicalKey::Backquote => Some(ANSI_GRAVE),
        PhysicalKey::Other(ISO_EXTRA_SCAN) if kind == KeyboardKind::Iso => Some(ANSI_GRAVE),
        PhysicalKey::Other(scan) if scan & !0xFFFF == OTHER => u16::try_from(scan & 0xFFFF).ok(),
        PhysicalKey::Other(scan) => MODIFIERS.iter().find(|m| m.scan == scan).map(|m| m.code),
        _ => TABLE.iter().find(|&&(k, _)| k == key).map(|&(_, c)| c),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use hootkey_core::{DEFAULT_ALPHABET, Modifiers, Timestamp};

    use super::KeyboardKind::{Ansi, Iso, Jis};
    use super::*;
    use crate::grab::{Decision, GrabState, RawKey};
    use crate::{HookEvent, Hotkey};

    const KINDS: [KeyboardKind; 3] = [Ansi, Iso, Jis];

    #[test]
    fn every_named_key_round_trips_on_every_kind() {
        for kind in KINDS {
            for &(key, code) in TABLE {
                assert_eq!(to_physical(code, kind), key, "{key:?} on {kind:?}");
                assert_eq!(code_of(key, kind), Some(code), "{key:?} on {kind:?}");
            }
        }
    }

    #[test]
    fn codes_and_keys_are_unique() {
        for (i, a) in TABLE.iter().enumerate() {
            assert!(
                TABLE[i + 1..].iter().all(|b| b.0 != a.0 && b.1 != a.1),
                "{a:?}"
            );
            assert!(a.1 != ISO_SECTION && a.1 != ANSI_GRAVE, "{a:?}");
        }
        assert!(TABLE.iter().all(|&(_, c)| modifier(c).is_none()));
    }

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn own(text: &str) -> OwnText {
        OwnText::pack(&utf16(text))
    }

    #[test]
    fn a_keys_own_text_survives_the_atomic_or_is_unknown() {
        for text in ["a", " ", "ф", "لا", "😀", "abcd"] {
            let units: Vec<u16> = own(text).units().collect();
            assert_eq!(units, utf16(text), "{text:?}");
        }
        for text in ["", "\0", "a\0b", "abcde"] {
            assert_eq!(own(text), OwnText::default(), "{text:?}");
        }
    }

    #[test]
    fn a_keys_own_text_is_unknown_unless_its_label_shows_it() {
        for text in ["a", "q", "ф", " ", "😀"] {
            let label = text.chars().next();
            assert_eq!(OwnText::of_key(&utf16(text), label), own(text), "{text:?}");
        }
        // Another layout's, no label, a label of half the text, no text.
        for (text, label) in [
            ("a", Some('q')),
            ("a", None),
            ("لا", Some('ل')),
            ("", Some('a')),
        ] {
            let shown = OwnText::of_key(&utf16(text), label);
            assert_eq!(shown, OwnText::default(), "{text:?} and {label:?}");
        }
    }

    #[test]
    fn text_that_the_key_does_not_give_is_text() {
        let long = "a".repeat(200);
        // What programs send in one event: a character, or up to 200 units.
        for text in [
            "b",
            "é",
            " ",
            "1",
            "😀",
            "aa",
            "hello there",
            "\u{200B}\r",
            &long,
        ] {
            assert!(is_text(&utf16(text), own("a")), "{text:?} with A's code");
        }
        for text in ["a", ":", "\u{A0}", "  "] {
            assert!(is_text(&utf16(text), own(" ")), "{text:?} with Space's");
        }
        // Half of a character that a program cut in two.
        assert!(is_text(&utf16("😀")[..1], own("a")));
        // A's own letter on other layouts.
        assert!(is_text(&utf16("a"), own("q")), "French");
        assert!(is_text(&utf16("a"), own("ф")), "Russian");
        // A key that gives as much as fits, and a text that goes on after it.
        assert!(is_text(&utf16("abcde"), own("abcd")));
    }

    #[test]
    fn what_the_key_gives_is_the_key() {
        for text in ["a", "q", "ф", " ", "لا"] {
            assert!(!is_text(&utf16(text), own(text)), "{text:?}");
        }
        assert!(!is_text(&utf16("A"), own("a")), "a capital");
        assert!(!is_text(&utf16("Ф"), own("ф")), "a capital");
        // Nothing to compare: a key, as before.
        assert!(!is_text(&[], own("a")));
        assert!(!is_text(&utf16("b"), OwnText::default()));
        assert!(!is_text(&[], OwnText::default()));
    }

    #[test]
    fn only_a_and_space_without_modifiers_may_be_text() {
        const NON_COALESCED: u64 = 0x100;
        let a = code_of(PhysicalKey::KeyA, Ansi).unwrap();
        for code in [a, SPACE] {
            for flags in [0, NON_COALESCED] {
                assert!(may_be_text(code, flags), "{code:#x} with {flags:#x}");
            }
            assert!(!may_be_text(code, CAPS_LOCK), "{code:#x} with caps lock");
            for m in MODIFIERS {
                let flags = NON_COALESCED | m.generic_flag | m.device_flag;
                assert!(!may_be_text(code, flags), "{code:#x} with {:?}", m.key);
            }
        }
        let others = TABLE.iter().filter(|&&(_, c)| c != a && c != SPACE);
        assert!(others.clone().count() > 60);
        for &(key, code) in others {
            assert!(!may_be_text(code, 0), "{key:?}");
        }
    }

    #[test]
    fn the_key_left_of_1_is_backquote_on_every_kind() {
        // Pressed on 2026-11-27: left of 1 sent 0x0A, and the events said ISO.
        assert_eq!(to_physical(ISO_SECTION, Iso), PhysicalKey::Backquote);
        assert_eq!(to_physical(ANSI_GRAVE, Ansi), PhysicalKey::Backquote);
        assert_eq!(code_of(PhysicalKey::Backquote, Iso), Some(ISO_SECTION));
        assert_eq!(code_of(PhysicalKey::Backquote, Ansi), Some(ANSI_GRAVE));
        assert_eq!(
            BACKQUOTE_SCAN,
            scancode::from_physical(PhysicalKey::Backquote).unwrap()
        );
    }

    #[test]
    fn the_key_left_of_z_on_iso_is_the_pc_iso_key() {
        // Pressed on 2026-11-27: left of Z sent 0x32.
        let key = to_physical(ANSI_GRAVE, Iso);
        assert_eq!(key, PhysicalKey::Other(ISO_EXTRA_SCAN));
        assert_eq!(
            key,
            scancode::to_physical(0x56),
            "the same key as on Windows"
        );
        assert_eq!(code_of(key, Iso), Some(ANSI_GRAVE));
        assert_eq!(code_of(key, Ansi), None, "ANSI keyboards don't have it");
    }

    #[test]
    fn jis_is_taken_as_ansi_for_the_swapped_keys() {
        assert_eq!(to_physical(ANSI_GRAVE, Jis), PhysicalKey::Backquote);
        assert_eq!(code_of(PhysicalKey::Backquote, Jis), Some(ANSI_GRAVE));
    }

    #[test]
    fn the_default_alphabet_has_its_mac_codes() {
        let codes: Vec<_> = DEFAULT_ALPHABET
            .iter()
            .filter_map(|&k| code_of(k, Iso))
            .collect();
        assert_eq!(
            codes,
            vec![0x00, 0x01, 0x02, 0x03, 0x26, 0x28, 0x25, 0x29, 0x05, 0x04]
        );
    }

    #[test]
    fn modifiers_agree_with_grab_rs_and_are_told_apart() {
        for (i, m) in MODIFIERS.iter().enumerate() {
            assert_eq!(scancode::modifier(m.scan), Some(m.key), "{m:?}");
            assert_eq!(to_scan(m.code, Iso), m.scan);
            assert_eq!(code_of(PhysicalKey::Other(m.scan), Ansi), Some(m.code));
            assert_eq!(modifier_code(m.key), m.code);
            assert_eq!(m.device_flag.count_ones(), 1, "{m:?}");
            assert_eq!(m.generic_flag.count_ones(), 1, "{m:?}");
            assert_eq!(m.device_flag & m.generic_flag, 0, "{m:?}");
            for n in &MODIFIERS[i + 1..] {
                assert!(n.code != m.code && n.key != m.key, "{m:?} {n:?}");
                assert_eq!(n.device_flag & m.device_flag, 0, "{m:?} {n:?}");
            }
        }
        assert_eq!(MODIFIERS.len(), 8);
    }

    #[test]
    fn an_events_flags_say_which_modifiers_were_down() {
        use ModifierKey::*;
        // Left ⌘ and left ⇧, as the keyboard sends them with Space.
        let flags = COMMAND | 0x08 | SHIFT | 0x02 | 0x100;
        let down: Vec<_> = MODIFIERS
            .iter()
            .map(|m| m.key)
            .filter(|&k| down_in(flags, k))
            .collect();
        assert_eq!(down, vec![LeftShift, LeftMeta]);
        assert!(!down_in(0x100, LeftMeta), "nothing down");
        assert!(!down_in(0x08, LeftShift), "another modifier's bit");
    }

    #[test]
    fn generic_bits_alone_count_for_either_side() {
        use ModifierKey::*;
        // Some injected events set only the generic bits.
        assert!(down_in(COMMAND, LeftMeta));
        assert!(down_in(COMMAND, RightMeta));
        assert!(!down_in(COMMAND, LeftShift));
        // With a side's own bit, only that side.
        assert!(down_in(COMMAND | 0x10, RightMeta));
        assert!(!down_in(COMMAND | 0x10, LeftMeta));
    }

    #[test]
    fn the_hotkey_matches_by_its_own_flags_whatever_comes_after() {
        // The tap got Space late: by then ⇧ and ⌘ were up in the system's
        // live state, but Space's own flags still have them down.
        let mut s = GrabState::new(Hotkey::CMD_SHIFT_SPACE, Arc::new(AtomicBool::new(false)));
        let at = Timestamp::now();
        for code in [0x37, 0x38] {
            let m = modifier(code).unwrap();
            s.on_key(
                RawKey {
                    scan: m.scan,
                    down: true,
                    at,
                },
                |_| false,
            );
        }
        let flags = COMMAND | 0x08 | SHIFT | 0x02;
        let space = RawKey {
            scan: to_scan(SPACE, Iso),
            down: true,
            at,
        };
        let d = s.on_key(space, |m| down_in(flags, m));
        assert!(matches!(
            d,
            Decision::Swallow(Some(HookEvent::Hotkey { .. }))
        ));
    }

    #[test]
    fn unnamed_codes_stay_apart_from_pc_scan_codes() {
        // kVK_LeftArrow and kVK_Home have no PhysicalKey name.
        for code in [0x7B, 0x73] {
            let key = to_physical(code, Iso);
            assert_eq!(key, PhysicalKey::Other(OTHER | u32::from(code)));
            assert_eq!(code_of(key, Iso), Some(code));
        }
    }

    #[test]
    fn the_mac_has_f13_to_f20_but_not_f21_to_f24() {
        assert_eq!(to_physical(0x69, Ansi), PhysicalKey::F13);
        assert_eq!(code_of(PhysicalKey::F20, Iso), Some(0x5A));
        for key in [
            PhysicalKey::F21,
            PhysicalKey::F22,
            PhysicalKey::F23,
            PhysicalKey::F24,
        ] {
            for kind in KINDS {
                assert_eq!(code_of(key, kind), None, "{key:?} on {kind:?}");
            }
        }
    }

    #[test]
    fn layout_types_read_as_their_kind() {
        let fourcc = |s: &[u8; 4]| u32::from_be_bytes(*s);
        assert_eq!(KeyboardKind::from_layout_type(fourcc(b"ISO ")), Iso);
        assert_eq!(KeyboardKind::from_layout_type(fourcc(b"ANSI")), Ansi);
        assert_eq!(KeyboardKind::from_layout_type(fourcc(b"JIS ")), Jis);
        assert_eq!(KeyboardKind::from_layout_type(0), Ansi);
    }

    #[test]
    fn the_kind_table_looks_types_up_and_defaults_to_ansi() {
        // As seen on 2026-11-27: 92 from the keyboard, 40 from injected keys.
        let mut asked = 0;
        let table = KindTable::new(|t| {
            asked += 1;
            if t == 92 { Iso } else { Ansi }
        });
        assert_eq!(asked, 256);
        assert_eq!(table.get(92), Iso);
        assert_eq!(table.get(40), Ansi);
        assert_eq!(table.get(-1), Ansi);
        assert_eq!(table.get(300), Ansi);
    }

    #[test]
    fn grab_rs_runs_on_mac_codes_with_cmd_shift_space() {
        // What Spike I did by hand: the hotkey grabs, a label key is reported
        // as its PhysicalKey, and Command's release asks for the Windows
        // disguise, which the Mac's tap turns into letting it through.
        const LEFT_COMMAND: u16 = 0x37;
        const LEFT_SHIFT: u16 = 0x38;
        let grabbed = Arc::new(AtomicBool::new(false));
        let mut s = GrabState::new(Hotkey::CMD_SHIFT_SPACE, grabbed.clone());
        let mut press = |code: u16, down: bool| {
            let key = RawKey {
                scan: to_scan(code, Iso),
                down,
                at: Timestamp(0),
            };
            s.on_key(key, |_| true)
        };

        assert_eq!(press(LEFT_COMMAND, true), Decision::Pass);
        assert_eq!(press(LEFT_SHIFT, true), Decision::Pass);
        assert!(matches!(
            press(SPACE, true),
            Decision::Swallow(Some(HookEvent::Hotkey { .. }))
        ));
        assert!(grabbed.load(Ordering::Acquire));
        assert_eq!(press(SPACE, false), Decision::Swallow(None));
        assert_eq!(press(LEFT_SHIFT, false), Decision::Pass);
        assert_eq!(press(LEFT_COMMAND, false), Decision::DisguiseRelease);

        // Semicolon's code: Æ on the Danish layout.
        match press(0x29, true) {
            Decision::Swallow(Some(HookEvent::Key(k))) => {
                assert_eq!(k.key, PhysicalKey::Semicolon);
                assert_eq!(k.modifiers, Modifiers::NONE);
            }
            other => panic!("expected a label key, got {other:?}"),
        }
    }
}
