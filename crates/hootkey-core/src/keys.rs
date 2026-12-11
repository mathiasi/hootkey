// SPDX-License-Identifier: GPL-3.0-or-later

/// A physical key position, named after the W3C UI Events `code` values.
///
/// Labels are matched as physical keys, so they work on every layout; what a
/// key *prints* comes from the platform's keyboard layout when drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhysicalKey {
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    BracketLeft,
    BracketRight,
    Backslash,
    Minus,
    Equal,
    Backquote,
    Escape,
    Backspace,
    Enter,
    Space,
    Tab,
    CapsLock,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    /// A key without a name here; the value is the platform scan code.
    Other(u32),
}

/// The default label alphabet (D-013): the home row, left hand first, then G
/// and H. Ten keys give 1,000 labels of up to three keystrokes; Spike C found
/// 640 visible elements on three monitors.
pub const DEFAULT_ALPHABET: [PhysicalKey; 10] = [
    PhysicalKey::KeyA,
    PhysicalKey::KeyS,
    PhysicalKey::KeyD,
    PhysicalKey::KeyF,
    PhysicalKey::KeyJ,
    PhysicalKey::KeyK,
    PhysicalKey::KeyL,
    PhysicalKey::Semicolon,
    PhysicalKey::KeyG,
    PhysicalKey::KeyH,
];

/// The home row alone, left hand first.
pub const HOME_ROW: [PhysicalKey; 8] = [
    PhysicalKey::KeyA,
    PhysicalKey::KeyS,
    PhysicalKey::KeyD,
    PhysicalKey::KeyF,
    PhysicalKey::KeyJ,
    PhysicalKey::KeyK,
    PhysicalKey::KeyL,
    PhysicalKey::Semicolon,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Windows key / Command.
    pub meta: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };
}

/// The named keys with their W3C `code` names, for config files and logs.
macro_rules! named_keys {
    ($($key:ident),* $(,)?) => {
        const NAMED: &[(PhysicalKey, &str)] = &[$((PhysicalKey::$key, stringify!($key))),*];
    };
}

named_keys!(
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    BracketLeft,
    BracketRight,
    Backslash,
    Minus,
    Equal,
    Backquote,
    Escape,
    Backspace,
    Enter,
    Space,
    Tab,
    CapsLock,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
);

impl PhysicalKey {
    /// The W3C `code` name, such as `KeyA`, `Semicolon` or `CapsLock`;
    /// `None` for [`PhysicalKey::Other`].
    pub fn name(self) -> Option<&'static str> {
        NAMED.iter().find(|(k, _)| *k == self).map(|(_, n)| *n)
    }

    /// F1 to F24. They print nothing on any layout.
    pub fn is_function_key(self) -> bool {
        use PhysicalKey::*;
        matches!(
            self,
            F1 | F2
                | F3
                | F4
                | F5
                | F6
                | F7
                | F8
                | F9
                | F10
                | F11
                | F12
                | F13
                | F14
                | F15
                | F16
                | F17
                | F18
                | F19
                | F20
                | F21
                | F22
                | F23
                | F24
        )
    }

    /// A key by its W3C `code` name, ignoring case.
    pub fn from_name(name: &str) -> Option<Self> {
        NAMED
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name.trim()))
            .map(|(k, _)| *k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for &(key, name) in NAMED {
            assert_eq!(key.name(), Some(name));
            assert_eq!(PhysicalKey::from_name(name), Some(key));
        }
    }

    #[test]
    fn names_ignore_case_and_spaces() {
        assert_eq!(
            PhysicalKey::from_name(" capslock "),
            Some(PhysicalKey::CapsLock)
        );
        assert_eq!(PhysicalKey::from_name("Caps"), None);
        assert_eq!(PhysicalKey::Other(0x56).name(), None);
    }

    #[test]
    fn function_keys_are_f1_to_f24() {
        let named = NAMED.iter().filter(|(k, _)| k.is_function_key());
        let names: Vec<&str> = named.map(|(_, n)| *n).collect();
        let expected: Vec<String> = (1..=24).map(|n| format!("F{n}")).collect();
        assert_eq!(names, expected);
        assert!(!PhysicalKey::Other(0x76).is_function_key());
    }

    #[test]
    fn every_default_alphabet_key_has_a_name() {
        assert!(DEFAULT_ALPHABET.iter().all(|k| k.name().is_some()));
    }
}
