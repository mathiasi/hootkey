// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen Recording, which vision needs and the rest of Hootkey doesn't:
//! whether it's there, and when to ask for it.
//!
//! - **It's asked for once,** in the Accessibility window and as optional
//!   (M3.md, open question 10). An answer is a click on its button or the
//!   window closed, and a file beside the config remembers that there was
//!   one. After that only the menu says that it's off.
//! - **macOS's answer is looked at once a second,** but a running app may go
//!   on getting its old one (M3 step 12): System Settings says at the switch
//!   that the change counts once the app has quit, and offers to reopen it.
//!   So a stream that macOS refuses counts as a no too, until macOS's answer
//!   turns to yes, the user asks again, or Hootkey restarts.

#![forbid(unsafe_code)]

use std::path::Path;

/// Whether vision may record the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recording {
    /// macOS's own answer, as last looked at.
    says: bool,
    /// macOS refused a stream since, whatever its answer is.
    refused: bool,
}

impl Recording {
    pub fn new(says: bool) -> Self {
        Self {
            says,
            refused: false,
        }
    }

    pub fn on(self) -> bool {
        self.says && !self.refused
    }

    /// macOS's answer now. A yes after a no is a new one.
    pub fn told(self, says: bool) -> Self {
        Self {
            says,
            refused: self.refused && self.says,
        }
    }

    pub fn refused(self) -> Self {
        Self {
            refused: true,
            ..self
        }
    }

    /// The user wants it: a stream may try again.
    pub fn wanted(self) -> Self {
        Self {
            refused: false,
            ..self
        }
    }
}

/// What the window asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asks {
    pub accessibility: bool,
    pub recording: bool,
}

impl Asks {
    pub fn any(self) -> bool {
        self.accessibility || self.recording
    }

    /// At launch: what is off, and Screen Recording only if it was never
    /// asked for and vision is wanted.
    pub fn at_launch(trusted: bool, recording: bool, asked: bool, vision: bool) -> Self {
        Self {
            accessibility: !trusted,
            recording: !recording && !asked && vision,
        }
    }

    /// What is left of it once some of it is on.
    pub fn left(self, trusted: bool, recording: bool) -> Self {
        Self {
            accessibility: self.accessibility && !trusted,
            recording: self.recording && !recording,
        }
    }
}

/// Whether the user was asked before. A file that can't be looked at counts
/// as a yes, so that nobody is asked at every start.
pub fn asked(file: &Path) -> bool {
    file.try_exists().unwrap_or(true)
}

/// Remembers that the user was asked.
pub fn note_asked(file: &Path) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(
        file,
        "Hootkey asked for Screen Recording, and asks only once. Delete this file to be asked again at the next start.\n",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: Asks = Asks {
        accessibility: true,
        recording: true,
    };

    #[test]
    fn a_first_start_asks_for_both_and_drops_what_comes_on() {
        let first = Asks::at_launch(false, false, false, true);
        assert_eq!(first, BOTH);
        let left = first.left(true, false);
        assert!(!left.accessibility && left.recording && left.any());
        assert!(!left.left(true, true).any());
        assert_eq!(first.left(false, false), first);
    }

    #[test]
    fn who_was_set_up_already_is_asked_for_screen_recording_once() {
        assert!(Asks::at_launch(true, false, false, true).recording);
        assert!(!Asks::at_launch(true, false, true, true).any());
        assert!(!Asks::at_launch(true, true, false, true).any());
    }

    #[test]
    fn without_vision_it_is_not_asked_for() {
        assert!(!Asks::at_launch(true, false, false, false).any());
    }

    /// Someone who said no before still has to switch Accessibility on.
    #[test]
    fn accessibility_is_asked_for_each_time_it_is_off() {
        let again = Asks::at_launch(false, false, true, true);
        assert!(again.accessibility && !again.recording);
    }

    #[test]
    fn a_refused_stream_is_a_no_until_something_new() {
        let on = Recording::new(true);
        assert!(on.on());
        let refused = on.refused();
        assert!(!refused.on());
        // The same old yes, every second.
        assert!(!refused.told(true).on());
        assert!(refused.told(false).told(true).on());
        assert!(refused.wanted().on());
        assert!(!Recording::new(false).wanted().on());
    }

    #[test]
    fn being_asked_is_remembered_in_a_folder_made_for_it() {
        let dir = std::env::temp_dir().join(format!("hootkey-asked-{}", std::process::id()));
        let file = dir.join("support").join("asked");
        assert!(!asked(&file));
        note_asked(&file).unwrap();
        assert!(asked(&file));
        let _ = std::fs::remove_dir_all(dir);
    }
}
