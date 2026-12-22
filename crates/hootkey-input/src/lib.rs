// SPDX-License-Identifier: GPL-3.0-or-later
//! Mouse injection, the global keyboard hook and keyboard layouts.

use std::sync::mpsc::Sender;

use hootkey_core::{GlobalPoint, Modifiers, PhysicalKey, Timestamp};

pub mod grab;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(target_os = "macos")]
pub mod machid;
pub mod mackeys;
pub mod macremap;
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
    /// After an error, a click could land anywhere, so don't send one.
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
    /// Caps Lock alone, the default (D-014, and D-072 on the Mac). A hotkey
    /// with Alt makes apps such as Notepad show their menu access keys.
    /// Shift + Caps Lock still toggles caps lock, because the hotkey matches
    /// only with no modifier held. On the Mac, where Caps Lock is F18 while
    /// the tap runs, the tap switches caps lock by hand.
    pub const CAPS_LOCK: Self = Self {
        modifiers: Modifiers::NONE,
        key: PhysicalKey::CapsLock,
    };

    /// ⌘⇧Space, the Mac's default until D-072 (D-032). An event tap alone
    /// can't make Caps Lock a hotkey there: macOS switches caps lock on even
    /// when its events are dropped. Caps Lock mapped to F18 below the tap
    /// can ([`macremap`]).
    pub const CMD_SHIFT_SPACE: Self = Self {
        modifiers: Modifiers {
            shift: true,
            meta: true,
            ..Modifiers::NONE
        },
        key: PhysicalKey::Space,
    };

    /// The default on every platform (D-014). On the Mac, the tap maps
    /// Caps Lock to F18 while it runs (D-072).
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
    /// Grabs the keyboard without the hotkey, for calibration, or ends any
    /// grab, whoever made it. A hotkey's grab that is there already stays
    /// that hotkey's. To end only the one made here, give [`Self::end_grab`]
    /// [`grab::NO_HOTKEY`].
    fn set_grabbed(&self, grabbed: bool);
    /// Ends the grab that the hotkey at `hotkey` made, or an earlier one, or
    /// one made without a hotkey. A later hotkey's stays: its report is still
    /// on its way to the app, and what is typed after it is for the hints it
    /// may show.
    fn end_grab(&self, hotkey: Timestamp);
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
    /// macOS: the cursor wasn't where it was sent in time. It may still get
    /// there, or the user's mouse took it elsewhere.
    #[error("the cursor didn't get to where it was sent in time")]
    CursorNotThere,
    #[error("the keyboard hook is already running")]
    AlreadyStarted,
    /// macOS: Caps Lock couldn't be mapped to F18, which a hotkey with Caps
    /// Lock needs there (D-072).
    #[error("couldn't map Caps Lock to F18 for the hotkey: {0}")]
    Remap(String),
    #[error("input failed: {0}")]
    Os(String),
}
