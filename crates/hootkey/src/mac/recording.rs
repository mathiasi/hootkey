// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen Recording, which vision needs and the rest of Hootkey doesn't:
//! whether it's there, and when to ask for it.
//!
//! - **It's asked for once,** in the Accessibility window and as optional
//!   (M3.md, open question 10). An answer is a click on its button or the
//!   window closed, and a file beside the config remembers that there was
//!   one. After that only the menu says that it's off.
//! - **A change is only seen by trying.** macOS's own answer to a running app
//!   stays what it was at the app's start (D-uvtkr), while a real try notices
//!   the switch at once. Off is seen when a stream next starts. On is looked
//!   for once a second, for [`LOOK_FOR`] after the user was sent to the switch
//!   or a stream was refused. Never before that: an app that macOS doesn't
//!   list yet makes it ask the user.

#![forbid(unsafe_code)]

use std::path::Path;
use std::time::{Duration, Instant};

/// How long to look for the switch. After that the window's button starts it
/// again, and so does Hootkey's next start.
pub const LOOK_FOR: Duration = Duration::from_secs(10 * 60);

/// Whether vision may record the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recording {
    on: bool,
    /// The switch may come on until then, and macOS lists Hootkey by now.
    until: Option<Instant>,
}

impl Recording {
    pub fn new(on: bool) -> Self {
        Self { on, until: None }
    }

    pub fn on(self) -> bool {
        self.on
    }

    /// The newest answer. Off after on means that a stream was refused.
    pub fn told(self, on: bool, now: Instant) -> Self {
        match (self.on, on) {
            (_, true) => Self::new(true),
            (true, false) => Self::new(false).sent(now),
            (false, false) => self,
        }
    }

    /// macOS was asked to list Hootkey, and the user sent to the switch.
    pub fn sent(self, now: Instant) -> Self {
        Self {
            until: Some(now + LOOK_FOR),
            ..self
        }
    }

    /// Whether to look if the switch is on now.
    pub fn look(self, now: Instant) -> bool {
        !self.on && self.until.is_some_and(|until| now < until)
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

    const SECOND: Duration = Duration::from_secs(1);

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

    /// Before that, a look would make macOS ask.
    #[test]
    fn it_looks_only_once_the_user_was_sent_to_the_switch() {
        let start = Instant::now();
        let off = Recording::new(false);
        assert!(!off.look(start));
        assert!(!off.told(false, start).look(start + SECOND));
        let sent = off.sent(start);
        assert!(sent.look(start + SECOND) && !sent.on());
        // The same old no, every second.
        let still = sent.told(false, start + SECOND);
        assert!(still.look(start + LOOK_FOR - SECOND));
        assert!(!still.look(start + LOOK_FOR));
        assert!(still.sent(start + LOOK_FOR).look(start + LOOK_FOR));
    }

    #[test]
    fn it_stops_looking_once_the_switch_is_on() {
        let start = Instant::now();
        let on = Recording::new(false).sent(start).told(true, start + SECOND);
        assert!(on.on() && !on.look(start + SECOND));
        assert_eq!(on, Recording::new(true));
    }

    #[test]
    fn a_refused_stream_is_a_no_and_is_looked_after() {
        let start = Instant::now();
        let refused = Recording::new(true).told(false, start);
        assert!(!refused.on() && refused.look(start + SECOND));
        assert!(refused.told(true, start + SECOND).on());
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
