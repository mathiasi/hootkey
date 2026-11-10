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
