// SPDX-License-Identifier: GPL-3.0-or-later
//! `scroll`'s keys, as the Mac numbers them: which of the two ways is held,
//! and which keys the app in front must not get. Nothing here keeps or logs
//! any other key. All of it hangs on right Command, since the user's right
//! Option starts their dictation.
//!
//! - Held alone: the head scrolls.
//! - With J or K: down or up, with Shift three times as fast. The head then
//!   does nothing until Command is let go, so that the two never mix.
//! - With Esc: the trial ends.
//! - With any other key it's a shortcut, and the head does nothing either.

pub const RIGHT_COMMAND: u16 = 54;
pub const J: u16 = 38;
pub const K: u16 = 40;
pub const ESC: u16 = 53;

/// The flags' bit for the right one alone (`NX_DEVICERCMDKEYMASK`), and those
/// for either side's keys.
pub const COMMAND_BIT: u64 = 0x10;
pub const SHIFT: u64 = 0x2_0000;
pub const CONTROL: u64 = 0x4_0000;
pub const OPTION: u64 = 0x8_0000;
pub const COMMAND: u64 = 0x10_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Down,
    Up,
    /// A modifier went down or up; the flags say which are down now.
    Modifiers,
}

/// What scrolls now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Held {
    #[default]
    Nothing,
    Tilt,
    Keys {
        down: bool,
        fast: bool,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Keys {
    flags: u64,
    /// Another key came while Command was held, so the head is out of it
    /// until Command is let go.
    keyed: bool,
    j: bool,
    k: bool,
    /// Keys whose key-down was kept from the app, so their repeats and their
    /// key-up are too.
    kept: Vec<u16>,
    quit: bool,
}

impl Keys {
    fn command(&self) -> bool {
        self.flags & COMMAND_BIT != 0 && self.flags & (CONTROL | OPTION) == 0
    }

    /// A key event. True when the app in front must not get it.
    pub fn on(&mut self, what: What, code: u16, flags: u64) -> bool {
        match what {
            What::Modifiers => {
                self.flags = flags;
                self.keyed &= flags & COMMAND_BIT != 0;
                false
            }
            What::Down if self.kept.contains(&code) => true,
            What::Down if code == ESC && self.command() => {
                self.quit = true;
                self.kept.push(code);
                true
            }
            What::Down if (code == J || code == K) && self.command() => {
                self.press(code, true);
                self.kept.push(code);
                self.keyed = true;
                true
            }
            What::Down => {
                self.keyed |= self.flags & COMMAND_BIT != 0;
                false
            }
            What::Up => {
                let ours = self.kept.contains(&code);
                if ours {
                    self.kept.retain(|c| *c != code);
                    self.press(code, false);
                }
                ours
            }
        }
    }

    fn press(&mut self, code: u16, down: bool) {
        match code {
            J => self.j = down,
            K => self.k = down,
            _ => {}
        }
    }

    pub fn held(&self) -> Held {
        let fast = self.flags & SHIFT != 0;
        if self.command() && self.j != self.k {
            Held::Keys { down: self.j, fast }
        } else if self.command() && !self.keyed && !fast {
            Held::Tilt
        } else {
            Held::Nothing
        }
    }

    /// Lets go of everything, after events may have been missed. Keys kept
    /// from the app stay so until they come up.
    pub fn forget(&mut self) {
        self.flags = 0;
        self.keyed = false;
        self.j = false;
        self.k = false;
    }

    pub fn quit(&self) -> bool {
        self.quit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use What::{Down, Modifiers, Up};

    const R_COMMAND: u64 = COMMAND_BIT | COMMAND;
    const DOWN: Held = Held::Keys {
        down: true,
        fast: false,
    };
    const A: u16 = 0;

    #[test]
    fn right_command_alone_is_the_heads() {
        let mut k = Keys::default();
        assert!(!k.on(Modifiers, RIGHT_COMMAND, R_COMMAND));
        assert_eq!(k.held(), Held::Tilt);
        assert!(!k.on(Modifiers, RIGHT_COMMAND, 0));
        assert_eq!(k.held(), Held::Nothing);
        // The left one, the right one with others, and right Option, which
        // is the user's dictation.
        for flags in [
            0x8 | COMMAND,
            R_COMMAND | SHIFT,
            R_COMMAND | OPTION,
            R_COMMAND | CONTROL,
            0x40 | OPTION,
        ] {
            k.on(Modifiers, RIGHT_COMMAND, flags);
            assert_eq!(k.held(), Held::Nothing, "{flags:x}");
        }
    }

    #[test]
    fn a_shortcut_reaches_its_app_and_does_not_scroll() {
        let mut k = Keys::default();
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        assert!(!k.on(Down, A, R_COMMAND), "the app gets it");
        assert!(!k.on(Up, A, R_COMMAND));
        assert_eq!(k.held(), Held::Nothing);
        k.on(Modifiers, RIGHT_COMMAND, 0);
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        assert_eq!(k.held(), Held::Tilt);
    }

    #[test]
    fn after_j_or_k_the_head_waits_for_the_next_command() {
        let mut k = Keys::default();
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        assert!(k.on(Down, J, R_COMMAND));
        assert!(k.on(Down, J, R_COMMAND), "a repeat");
        assert_eq!(k.held(), DOWN);
        assert!(k.on(Up, J, R_COMMAND));
        assert_eq!(k.held(), Held::Nothing, "between two presses");
        assert!(k.on(Down, J, R_COMMAND));
        assert_eq!(k.held(), DOWN);
        assert!(k.on(Up, J, R_COMMAND));
        k.on(Modifiers, RIGHT_COMMAND, 0);
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        assert_eq!(k.held(), Held::Tilt);
    }

    #[test]
    fn j_and_k_are_kept_from_the_app_only_with_right_command() {
        let mut k = Keys::default();
        assert!(!k.on(Down, J, 0));
        assert!(!k.on(Up, J, 0));
        k.on(Modifiers, 55, 0x8 | COMMAND);
        assert!(!k.on(Down, J, COMMAND), "the left one is the app's");
        assert!(!k.on(Up, J, COMMAND));
        assert_eq!(k.held(), Held::Nothing);
    }

    #[test]
    fn k_goes_up_and_shift_makes_it_fast() {
        let mut k = Keys::default();
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        k.on(Down, K, R_COMMAND);
        k.on(Modifiers, 56, R_COMMAND | SHIFT);
        let up = Held::Keys {
            down: false,
            fast: true,
        };
        assert_eq!(k.held(), up);
        k.on(Down, J, R_COMMAND | SHIFT);
        assert_eq!(k.held(), Held::Nothing, "both at once");
    }

    #[test]
    fn a_j_held_longer_than_command_types_nothing() {
        let mut k = Keys::default();
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        k.on(Down, J, R_COMMAND);
        k.on(Modifiers, RIGHT_COMMAND, 0);
        assert_eq!(k.held(), Held::Nothing);
        assert!(k.on(Down, J, 0), "its repeats");
        assert!(k.on(Up, J, 0));
        assert!(!k.on(Down, J, 0), "the next one is the app's");
    }

    #[test]
    fn command_and_esc_end_it() {
        let mut k = Keys::default();
        assert!(!k.on(Down, ESC, 0));
        assert!(!k.on(Up, ESC, 0));
        assert!(!k.quit());
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        assert!(k.on(Down, ESC, R_COMMAND));
        assert!(k.quit());
    }

    #[test]
    fn forgetting_lets_go_but_keeps_the_key_up() {
        let mut k = Keys::default();
        k.on(Modifiers, RIGHT_COMMAND, R_COMMAND);
        k.on(Down, J, R_COMMAND);
        k.forget();
        assert_eq!(k.held(), Held::Nothing);
        assert!(k.on(Up, J, 0));
    }
}
