// SPDX-License-Identifier: GPL-3.0-or-later
//! What the global keyboard hook does with each key event, as a state
//! machine with no platform code, so it can be tested anywhere.
//!
//! The rules:
//! - The hotkey grabs the keyboard and is swallowed.
//! - While grabbed, every key-down is swallowed and reported, except
//!   modifier keys: their state rides along on the next key's report.
//! - A key whose key-down was swallowed also has its repeats and its key-up
//!   swallowed, even after the grab ends. So no app sees a key go up that it
//!   never saw go down, and a held key doesn't start typing into the app
//!   once the grab ends.
//! - A key that went down *before* the grab (typically the hotkey's own
//!   modifiers) has its key-up let through, so the app doesn't see it stuck.
//! - Reported modifiers are only those pressed during the grab. The hotkey's
//!   own Ctrl and Alt, still held while the first label key is typed, don't
//!   turn a click into a double click or a move.
//! - When the hotkey's own Alt or Windows key is released, the release is
//!   held back, and the hook sends a harmless key followed by the release.
//!   The app then sees another key between Alt going down and up. Without
//!   that, releasing Alt shows the app's menu access keys (Notepad did, in
//!   M1's first manual test), and releasing Windows opens Start.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hootkey_core::{Modifiers, Timestamp};

use crate::scancode::{self, ModifierKey};
use crate::{HookEvent, Hotkey, KeyEvent};

/// One key event as the hook sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawKey {
    /// Scan code, with [`scancode::EXTENDED`] for extended keys.
    pub scan: u32,
    pub down: bool,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Keep the event from every app.
    pub swallow: bool,
    pub report: Option<HookEvent>,
    /// This is the release of the hotkey's own Alt or Windows key. The hook
    /// swallows it and injects a harmless key, then this release, so the
    /// app doesn't treat it as "show the menu" (or "open Start").
    pub disguise_release: bool,
}

impl Decision {
    const PASS: Self = Self {
        swallow: false,
        report: None,
        disguise_release: false,
    };
    const SWALLOW: Self = Self {
        swallow: true,
        report: None,
        disguise_release: false,
    };
    const DISGUISE: Self = Self {
        swallow: true,
        report: None,
        disguise_release: true,
    };
}

#[derive(Debug)]
pub struct GrabState {
    hotkey: Hotkey,
    /// Shared with whoever ends the grab (the engine, through `set_grabbed`).
    grabbed: Arc<AtomicBool>,
    /// Modifier keys that are down, left and right apart.
    modifiers_down: HashSet<ModifierKey>,
    /// Keys whose key-down was swallowed and whose key-up hasn't come yet.
    held: HashSet<u32>,
    /// Alt and Windows keys that were down when the hotkey fired, whose
    /// release still needs disguising.
    disguise: HashSet<ModifierKey>,
}

impl GrabState {
    pub fn new(hotkey: Hotkey, grabbed: Arc<AtomicBool>) -> Self {
        Self {
            hotkey,
            grabbed,
            modifiers_down: HashSet::new(),
            held: HashSet::new(),
            disguise: HashSet::new(),
        }
    }

    pub fn is_grabbed(&self) -> bool {
        self.grabbed.load(Ordering::Acquire)
    }

    /// Every modifier that is down.
    fn all_modifiers(&self) -> Modifiers {
        self.modifiers_where(|_| true)
    }

    /// Modifiers that are down and were pressed during the grab.
    fn grab_modifiers(&self) -> Modifiers {
        self.modifiers_where(|m| self.held.contains(&scancode_of(m)))
    }

    fn modifiers_where(&self, keep: impl Fn(ModifierKey) -> bool) -> Modifiers {
        use ModifierKey::*;
        let down = |a, b| {
            [a, b]
                .into_iter()
                .any(|m| self.modifiers_down.contains(&m) && keep(m))
        };
        Modifiers {
            ctrl: down(LeftCtrl, RightCtrl),
            alt: down(LeftAlt, RightAlt),
            shift: down(LeftShift, RightShift),
            meta: down(LeftMeta, RightMeta),
        }
    }

    pub fn on_key(&mut self, k: RawKey) -> Decision {
        let modifier = scancode::modifier(k.scan);
        if let Some(m) = modifier {
            if k.down {
                self.modifiers_down.insert(m);
            } else {
                self.modifiers_down.remove(&m);
            }
        }

        // A key we swallowed the key-down of: swallow its repeats and key-up,
        // grabbed or not.
        if self.held.contains(&k.scan) {
            if !k.down {
                self.held.remove(&k.scan);
            }
            return Decision::SWALLOW;
        }

        // The release of an Alt or Windows key that was part of the hotkey.
        if !k.down
            && let Some(m) = modifier
            && self.disguise.remove(&m)
        {
            return Decision::DISGUISE;
        }

        let key = scancode::to_physical(k.scan);
        if k.down
            && modifier.is_none()
            && key == self.hotkey.key
            && self.all_modifiers() == self.hotkey.modifiers
        {
            self.grabbed.store(true, Ordering::Release);
            self.held.insert(k.scan);
            // Only keys whose key-down reached the app need their release disguised.
            let disguise: Vec<ModifierKey> = self
                .modifiers_down
                .iter()
                .copied()
                .filter(|&m| is_alt_or_meta(m) && !self.held.contains(&scancode_of(m)))
                .collect();
            self.disguise.extend(disguise);
            return Decision {
                swallow: true,
                report: Some(HookEvent::Hotkey { at: k.at }),
                disguise_release: false,
            };
        }

        if !self.is_grabbed() {
            return Decision::PASS;
        }
        if !k.down {
            // Its key-down happened before the grab and reached the app.
            return Decision::PASS;
        }
        self.held.insert(k.scan);
        if modifier.is_some() {
            return Decision::SWALLOW;
        }
        Decision {
            swallow: true,
            report: Some(HookEvent::Key(KeyEvent {
                key,
                down: true,
                modifiers: self.grab_modifiers(),
                at: k.at,
            })),
            disguise_release: false,
        }
    }
}

fn is_alt_or_meta(m: ModifierKey) -> bool {
    use ModifierKey::*;
    matches!(m, LeftAlt | RightAlt | LeftMeta | RightMeta)
}

fn scancode_of(m: ModifierKey) -> u32 {
    use ModifierKey::*;
    match m {
        LeftCtrl => 0x1D,
        RightCtrl => 0xE01D,
        LeftShift => 0x2A,
        RightShift => 0x36,
        LeftAlt => 0x38,
        RightAlt => 0xE038,
        LeftMeta => 0xE05B,
        RightMeta => 0xE05C,
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::PhysicalKey;

    use super::*;

    const CTRL: u32 = 0x1D;
    const ALT: u32 = 0x38;
    const SHIFT: u32 = 0x2A;
    const ALT_GR: u32 = 0xE038;
    const LEFT_WIN: u32 = 0xE05B;
    const SPACE: u32 = 0x39;
    const A: u32 = 0x1E;
    const S: u32 = 0x1F;
    const ESC: u32 = 0x01;

    /// Ctrl + Alt + Space, the M1 default.
    fn state() -> GrabState {
        let hotkey = Hotkey {
            modifiers: Modifiers {
                ctrl: true,
                alt: true,
                ..Modifiers::NONE
            },
            key: PhysicalKey::Space,
        };
        GrabState::new(hotkey, Arc::new(AtomicBool::new(false)))
    }

    fn down(s: &mut GrabState, scan: u32) -> Decision {
        s.on_key(RawKey {
            scan,
            down: true,
            at: Timestamp(0),
        })
    }

    fn up(s: &mut GrabState, scan: u32) -> Decision {
        s.on_key(RawKey {
            scan,
            down: false,
            at: Timestamp(0),
        })
    }

    fn reported_key(d: Decision) -> Option<(PhysicalKey, Modifiers)> {
        match d.report {
            Some(HookEvent::Key(k)) => Some((k.key, k.modifiers)),
            _ => None,
        }
    }

    /// Presses Ctrl + Alt + Space and lets go of everything, the way people do.
    fn hotkey(s: &mut GrabState) -> Decision {
        down(s, CTRL);
        down(s, ALT);
        let d = down(s, SPACE);
        up(s, SPACE);
        up(s, ALT);
        up(s, CTRL);
        d
    }

    #[test]
    fn keys_pass_until_the_hotkey() {
        let mut s = state();
        assert_eq!(down(&mut s, A), Decision::PASS);
        assert_eq!(down(&mut s, SPACE), Decision::PASS);
        assert!(!s.is_grabbed());
    }

    #[test]
    fn the_hotkey_grabs_is_swallowed_and_reported() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        let d = down(&mut s, SPACE);
        assert!(d.swallow);
        assert!(matches!(d.report, Some(HookEvent::Hotkey { .. })));
        assert!(!d.disguise_release);
        assert!(s.is_grabbed());
    }

    #[test]
    fn the_hotkeys_own_modifiers_are_released_to_the_app() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        // Space went down while being swallowed: its key-up is swallowed too.
        assert!(up(&mut s, SPACE).swallow);
        // Ctrl and Alt went down before the grab and reached the app. Ctrl's
        // release passes; Alt's is disguised, which still releases it.
        assert_eq!(up(&mut s, ALT), Decision::DISGUISE);
        assert_eq!(up(&mut s, CTRL), Decision::PASS);
    }

    #[test]
    fn alt_is_disguised_once_even_after_the_grab_ends() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        s.grabbed.store(false, Ordering::Release); // e.g. Esc came first
        assert_eq!(up(&mut s, ALT), Decision::DISGUISE);
        // A later, unrelated Alt tap is the user's own business.
        assert_eq!(down(&mut s, ALT), Decision::PASS);
        assert_eq!(up(&mut s, ALT), Decision::PASS);
    }

    #[test]
    fn altgr_release_is_disguised_too() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT_GR);
        down(&mut s, SPACE);
        assert_eq!(up(&mut s, ALT_GR), Decision::DISGUISE);
    }

    #[test]
    fn modifiers_pressed_during_the_grab_need_no_disguise() {
        // The hotkey again while grabbed: its Ctrl and Alt were swallowed,
        // so the app never saw them and their releases are swallowed too.
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        assert_eq!(up(&mut s, ALT), Decision::SWALLOW);
        assert_eq!(up(&mut s, CTRL), Decision::SWALLOW);
    }

    #[test]
    fn altgr_counts_as_ctrl_alt() {
        let mut s = state();
        down(&mut s, CTRL); // the fake left Ctrl Windows sends with AltGr
        down(&mut s, ALT_GR);
        assert!(down(&mut s, SPACE).swallow);
        assert!(s.is_grabbed());
    }

    #[test]
    fn a_hotkey_with_extra_modifiers_does_not_trigger() {
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SHIFT);
        assert_eq!(down(&mut s, SPACE), Decision::PASS);
        assert!(!s.is_grabbed());
    }

    #[test]
    fn grabbed_keys_are_swallowed_and_reported() {
        let mut s = state();
        hotkey(&mut s);
        let d = down(&mut s, A);
        assert!(d.swallow);
        assert_eq!(reported_key(d), Some((PhysicalKey::KeyA, Modifiers::NONE)));
        assert!(up(&mut s, A).swallow);
    }

    #[test]
    fn modifiers_pressed_during_the_grab_ride_along_but_are_not_reported_alone() {
        let mut s = state();
        hotkey(&mut s);
        let d = down(&mut s, SHIFT);
        assert!(d.swallow);
        assert_eq!(d.report, None);
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        assert_eq!(
            reported_key(down(&mut s, A)),
            Some((PhysicalKey::KeyA, shifted))
        );
        assert!(up(&mut s, SHIFT).swallow);
    }

    #[test]
    fn hotkey_modifiers_still_held_are_not_reported() {
        // Ctrl + Alt held through the first label key.
        let mut s = state();
        down(&mut s, CTRL);
        down(&mut s, ALT);
        down(&mut s, SPACE);
        up(&mut s, SPACE);
        assert_eq!(
            reported_key(down(&mut s, A)),
            Some((PhysicalKey::KeyA, Modifiers::NONE))
        );
    }

    #[test]
    fn keys_held_when_the_grab_ends_stay_swallowed_until_released() {
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, S);
        s.grabbed.store(false, Ordering::Release); // the engine clicked
        // Auto-repeat while still held, then the key-up: none reach the app.
        assert!(down(&mut s, S).swallow);
        assert!(down(&mut s, S).swallow);
        assert!(up(&mut s, S).swallow);
        // Afterwards S is an ordinary key again.
        assert_eq!(down(&mut s, S), Decision::PASS);
    }

    #[test]
    fn repeats_while_grabbed_are_reported_once() {
        let mut s = state();
        hotkey(&mut s);
        assert!(down(&mut s, A).report.is_some());
        let repeat = down(&mut s, A);
        assert!(repeat.swallow);
        assert_eq!(repeat.report, None);
    }

    #[test]
    fn escape_is_reported_like_any_key() {
        let mut s = state();
        hotkey(&mut s);
        assert_eq!(
            reported_key(down(&mut s, ESC)),
            Some((PhysicalKey::Escape, Modifiers::NONE))
        );
    }

    #[test]
    fn the_hotkey_again_while_grabbed_is_reported_as_the_hotkey() {
        let mut s = state();
        hotkey(&mut s);
        down(&mut s, CTRL);
        down(&mut s, ALT);
        let d = down(&mut s, SPACE);
        assert!(matches!(d.report, Some(HookEvent::Hotkey { .. })));
    }

    const CAPS: u32 = 0x3A;

    #[test]
    fn caps_lock_alone_grabs_and_is_swallowed_both_ways() {
        let mut s = GrabState::new(Hotkey::DEFAULT, Arc::new(AtomicBool::new(false)));
        let d = down(&mut s, CAPS);
        assert!(d.swallow && matches!(d.report, Some(HookEvent::Hotkey { .. })));
        assert!(!d.disguise_release);
        // Swallowing the key-down keeps caps lock from toggling; the
        // key-up is swallowed too.
        assert_eq!(up(&mut s, CAPS), Decision::SWALLOW);
        assert!(s.is_grabbed());
    }

    #[test]
    fn shift_caps_lock_still_toggles_caps_lock() {
        let mut s = GrabState::new(Hotkey::DEFAULT, Arc::new(AtomicBool::new(false)));
        down(&mut s, SHIFT);
        assert_eq!(down(&mut s, CAPS), Decision::PASS);
        assert_eq!(up(&mut s, CAPS), Decision::PASS);
        assert!(!s.is_grabbed());
    }

    #[test]
    fn caps_lock_again_while_grabbed_is_the_hotkey() {
        let mut s = GrabState::new(Hotkey::DEFAULT, Arc::new(AtomicBool::new(false)));
        down(&mut s, CAPS);
        up(&mut s, CAPS);
        assert!(matches!(
            down(&mut s, CAPS).report,
            Some(HookEvent::Hotkey { .. })
        ));
    }

    #[test]
    fn a_ctrl_only_hotkey_needs_no_disguise() {
        let hotkey = Hotkey {
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            key: PhysicalKey::Semicolon,
        };
        let mut s = GrabState::new(hotkey, Arc::new(AtomicBool::new(false)));
        down(&mut s, CTRL);
        assert!(down(&mut s, 0x27).swallow);
        assert_eq!(up(&mut s, CTRL), Decision::PASS);
    }

    #[test]
    fn a_windows_key_hotkey_disguises_its_release() {
        let hotkey = Hotkey {
            modifiers: Modifiers {
                meta: true,
                ..Modifiers::NONE
            },
            key: PhysicalKey::Space,
        };
        let mut s = GrabState::new(hotkey, Arc::new(AtomicBool::new(false)));
        down(&mut s, LEFT_WIN);
        down(&mut s, SPACE);
        up(&mut s, SPACE);
        assert_eq!(up(&mut s, LEFT_WIN), Decision::DISGUISE);
    }
}
