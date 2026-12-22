// SPDX-License-Identifier: GPL-3.0-or-later
//! Recording injector, scriptable keyboard hook and a US QWERTY layout.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hootkey_core::{GlobalPoint, Modifiers, PhysicalKey, Timestamp};

use crate::grab::Grab;
use crate::{
    HookEvent, Hotkey, InputError, InputInjector, KeyEvent, KeyboardGrab, KeyboardLayout,
    MouseButton,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputCall {
    MoveTo(GlobalPoint),
    Click(MouseButton, u8),
}

/// Shared view of what a [`MockInjector`] did, readable after the injector
/// has moved into the engine.
#[derive(Clone, Debug, Default)]
pub struct InputLog(Arc<Mutex<InputState>>);

#[derive(Debug, Default)]
struct InputState {
    calls: Vec<InputCall>,
    out_of_reach: Option<GlobalPoint>,
}

impl InputLog {
    pub fn calls(&self) -> Vec<InputCall> {
        self.lock().calls.clone()
    }

    /// From now, the cursor doesn't get to `point`: a move there fails.
    pub fn set_out_of_reach(&self, point: GlobalPoint) {
        self.lock().out_of_reach = Some(point);
    }

    fn push(&self, call: InputCall) {
        self.lock().calls.push(call);
    }

    fn lock(&self) -> MutexGuard<'_, InputState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub struct MockInjector {
    cursor: GlobalPoint,
    log: InputLog,
}

impl MockInjector {
    pub fn new(cursor: GlobalPoint) -> Self {
        Self {
            cursor,
            log: InputLog::default(),
        }
    }

    pub fn log(&self) -> InputLog {
        self.log.clone()
    }
}

impl InputInjector for MockInjector {
    fn cursor(&self) -> Result<GlobalPoint, InputError> {
        Ok(self.cursor)
    }

    fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError> {
        self.log.push(InputCall::MoveTo(to));
        if self.log.lock().out_of_reach == Some(to) {
            return Err(InputError::CursorNotThere);
        }
        self.cursor = to;
        Ok(())
    }

    fn click(&mut self, button: MouseButton, count: u8) -> Result<(), InputError> {
        self.log.push(InputCall::Click(button, count));
        Ok(())
    }
}

/// Behaves like the real hook: the hotkey grabs, grabbed keys are forwarded,
/// everything else passes through. Clones share state, so a test can keep
/// pressing keys after handing a clone to the engine.
#[derive(Clone, Debug, Default)]
pub struct MockKeyboard {
    shared: Arc<KeyboardState>,
}

#[derive(Debug, Default)]
struct KeyboardState {
    grab: Grab,
    /// When the last key or mouse event came.
    last: Mutex<Timestamp>,
    started: Mutex<Option<(Hotkey, Sender<HookEvent>)>>,
}

impl MockKeyboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_grabbed(&self) -> bool {
        self.shared.grab.is_on()
    }

    /// The time now, but later than the last event's. Two events here can come
    /// within one step of the clock, which no real ones do.
    fn next_time(&self) -> Timestamp {
        let last = &self.shared.last;
        let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
        *last = Timestamp::now().max(Timestamp(last.0 + 1));
        *last
    }

    /// Simulates a key press. Returns true if the hook swallowed it.
    pub fn press(&self, key: PhysicalKey, modifiers: Modifiers) -> bool {
        let started = self
            .shared
            .started
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some((hotkey, tx)) = started.as_ref() else {
            return false;
        };
        let at = self.next_time();
        if key == hotkey.key && modifiers == hotkey.modifiers {
            self.shared.grab.grab(at);
            // A closed channel means the engine is gone; the press is still ours.
            let _ = tx.send(HookEvent::Hotkey { at });
            return true;
        }
        if !self.is_grabbed() {
            return false;
        }
        let _ = tx.send(HookEvent::Key(KeyEvent {
            key,
            down: true,
            modifiers,
            at,
        }));
        true
    }

    /// Simulates the user's mouse: a button going down, or the wheel. True
    /// if it was reported, which it is only while the keyboard is grabbed.
    pub fn mouse(&self) -> bool {
        let started = self
            .shared
            .started
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some((_, tx)) = started.as_ref() else {
            return false;
        };
        if !self.is_grabbed() {
            return false;
        }
        let _ = tx.send(HookEvent::Mouse {
            at: self.next_time(),
        });
        true
    }
}

impl KeyboardGrab for MockKeyboard {
    fn start(&mut self, hotkey: Hotkey, events: Sender<HookEvent>) -> Result<(), InputError> {
        let mut started = self
            .shared
            .started
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if started.is_some() {
            return Err(InputError::AlreadyStarted);
        }
        *started = Some((hotkey, events));
        Ok(())
    }

    fn set_grabbed(&self, grabbed: bool) {
        self.shared.grab.set(grabbed);
    }

    fn end_grab(&self, hotkey: Timestamp) {
        self.shared.grab.end_up_to(hotkey);
    }

    fn stop(&mut self) {
        *self
            .shared
            .started
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.shared.grab.end();
    }
}

/// US QWERTY, for tests and as a fallback when no layout can be read.
#[derive(Clone, Copy, Debug, Default)]
pub struct QwertyLayout;

impl KeyboardLayout for QwertyLayout {
    fn label(&self, key: PhysicalKey) -> Option<char> {
        use PhysicalKey::*;
        let c = match key {
            KeyA => 'a',
            KeyB => 'b',
            KeyC => 'c',
            KeyD => 'd',
            KeyE => 'e',
            KeyF => 'f',
            KeyG => 'g',
            KeyH => 'h',
            KeyI => 'i',
            KeyJ => 'j',
            KeyK => 'k',
            KeyL => 'l',
            KeyM => 'm',
            KeyN => 'n',
            KeyO => 'o',
            KeyP => 'p',
            KeyQ => 'q',
            KeyR => 'r',
            KeyS => 's',
            KeyT => 't',
            KeyU => 'u',
            KeyV => 'v',
            KeyW => 'w',
            KeyX => 'x',
            KeyY => 'y',
            KeyZ => 'z',
            Digit0 => '0',
            Digit1 => '1',
            Digit2 => '2',
            Digit3 => '3',
            Digit4 => '4',
            Digit5 => '5',
            Digit6 => '6',
            Digit7 => '7',
            Digit8 => '8',
            Digit9 => '9',
            Semicolon => ';',
            Quote => '\'',
            Comma => ',',
            Period => '.',
            Slash => '/',
            BracketLeft => '[',
            BracketRight => ']',
            Backslash => '\\',
            Minus => '-',
            Equal => '=',
            Backquote => '`',
            _ => return None,
        };
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    const HOTKEY: Hotkey = Hotkey {
        modifiers: Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        },
        key: PhysicalKey::Semicolon,
    };

    #[test]
    fn keys_pass_through_until_the_hotkey() {
        let (tx, rx) = channel();
        let mut kb = MockKeyboard::new();
        kb.start(HOTKEY, tx).unwrap();

        assert!(!kb.press(PhysicalKey::KeyA, Modifiers::NONE));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn hotkey_grabs_and_forwards_following_keys() {
        let (tx, rx) = channel();
        let mut kb = MockKeyboard::new();
        kb.start(HOTKEY, tx).unwrap();

        assert!(kb.press(HOTKEY.key, HOTKEY.modifiers));
        assert!(kb.press(PhysicalKey::KeyA, Modifiers::NONE));
        assert!(matches!(rx.try_recv(), Ok(HookEvent::Hotkey { .. })));
        assert!(matches!(
            rx.try_recv(),
            Ok(HookEvent::Key(KeyEvent {
                key: PhysicalKey::KeyA,
                ..
            }))
        ));
    }

    #[test]
    fn starting_twice_fails() {
        let mut kb = MockKeyboard::new();
        kb.start(HOTKEY, channel().0).unwrap();
        assert_eq!(
            kb.start(HOTKEY, channel().0),
            Err(InputError::AlreadyStarted)
        );
    }

    #[test]
    fn qwerty_prints_home_row() {
        let printed: String = hootkey_core::HOME_ROW
            .iter()
            .filter_map(|&k| QwertyLayout.label(k))
            .collect();
        assert_eq!(printed, "asdfjkl;");
    }
}
