// SPDX-License-Identifier: GPL-3.0-or-later
//! Mouse injection, the global keyboard hook and keyboard layouts.

use std::sync::mpsc::Sender;

use hootkey_core::{GlobalPoint, Modifiers, PhysicalKey, Timestamp};

pub mod grab;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod mackeys;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
pub mod scancode;
#[cfg(windows)]
pub mod win;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

pub trait InputInjector: Send {
    fn cursor(&self) -> Result<GlobalPoint, InputError>;
    fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError>;
    fn click(&mut self, button: MouseButton, count: u8) -> Result<(), InputError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: PhysicalKey,
    pub down: bool,
    pub modifiers: Modifiers,
    pub at: Timestamp,
}

/// `key` with exactly `modifiers` held. With other modifiers held too, the
/// key passes through as usual.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: Modifiers,
    pub key: PhysicalKey,
}

impl Hotkey {
    /// Caps Lock alone, the default on Windows (D-014). A hotkey with Alt
    /// makes apps such as Notepad show their menu access keys. Shift + Caps
    /// Lock still toggles caps lock, because the hotkey matches only with no
    /// modifier held.
    pub const CAPS_LOCK: Self = Self {
        modifiers: Modifiers::NONE,
        key: PhysicalKey::CapsLock,
    };

    /// ⌘⇧Space, the default on the Mac (D-032). An event tap can't make
    /// Caps Lock a hotkey there: macOS switches caps lock on even when its
    /// events are dropped.
    pub const CMD_SHIFT_SPACE: Self = Self {
        modifiers: Modifiers {
            shift: true,
            meta: true,
            ..Modifiers::NONE
        },
        key: PhysicalKey::Space,
    };

    /// This platform's default.
    #[cfg(target_os = "macos")]
    pub const DEFAULT: Self = Self::CMD_SHIFT_SPACE;
    /// This platform's default.
    #[cfg(not(target_os = "macos"))]
    pub const DEFAULT: Self = Self::CAPS_LOCK;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookEvent {
    Hotkey {
        at: Timestamp,
    },
    Key(KeyEvent),
    /// A mouse button went down or the wheel turned, by the user, while the
    /// keyboard was grabbed (D-064). It reaches the app as usual.
    Mouse {
        at: Timestamp,
    },
}

pub trait KeyboardGrab: Send {
    /// Installs the global low-level hook on its own thread. When `hotkey` is
    /// pressed the hook switches to grabbed *itself*, so keys typed straight
    /// after the hotkey are swallowed even before the engine reacts.
    fn start(&mut self, hotkey: Hotkey, events: Sender<HookEvent>) -> Result<(), InputError>;
    /// An atomic flag read by the hook; the engine clears it on click or Esc.
    fn set_grabbed(&self, grabbed: bool);
    fn stop(&mut self);
}

/// What a physical key prints on the active layout, for drawing labels.
pub trait KeyboardLayout {
    /// Re-reads the active layout. The engine calls it when the hotkey
    /// fires, since the user may have switched layouts since.
    fn refresh(&mut self) {}
    fn label(&self, key: PhysicalKey) -> Option<char>;
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InputError {
    /// Windows UIPI: the target runs elevated and we don't have uiAccess.
    #[error("input blocked by a higher-privilege window")]
    Blocked,
    /// macOS: Hootkey isn't switched on under Accessibility, so it may not
    /// see keys or send clicks.
    #[error("Hootkey isn't allowed under Privacy & Security, Accessibility")]
    NotAllowed,
    #[error("the keyboard hook is already running")]
    AlreadyStarted,
    #[error("input failed: {0}")]
    Os(String),
}
