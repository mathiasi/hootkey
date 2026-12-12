// SPDX-License-Identifier: GPL-3.0-or-later
//! The Caps Lock guard (D-072): a process of its own that puts Caps Lock
//! back when Hootkey ends without doing so.
//!
//! While Caps Lock is the hotkey, Caps Lock is mapped to F18 system-wide,
//! and the mapping outlives Hootkey. Hootkey puts it back when it stops the
//! tap, but an abort, a crash, the watchdog's `_exit` (D-033) and SIGKILL
//! run nothing in Hootkey. So the first remap starts `hootkey
//! caps-lock-guard <file>`, with its stdin a pipe that only Hootkey holds.
//! Whichever way Hootkey ends, the pipe closes, and the guard puts back what
//! the file saved wherever Caps Lock is still F18 (`machid::guard`).
//! After a clean stop there's no file, and it does nothing.
//!
//! The guard has a process group of its own and ignores the quit signals,
//! so neither Ctrl+C in a terminal nor `pkill hootkey` ends it before
//! Hootkey. It holds a lock beside the file until it's done, which the next
//! start waits on.

use std::path::Path;
use std::process::ExitCode;

use hootkey_input::machid;

use crate::exits::ExitLine;
use crate::paths::Paths;

use machid::GuardFailed;
pub use machid::{GUARD_ARG as ARG, Guard};

/// What runs that ended without putting Caps Lock back left, and their
/// guards did not ([`machid::restore_leftovers`]): done at the start, and
/// again before each remap, since an example may have left one since. Once
/// this run's guard is started, `guarded`, this run's own file is skipped:
/// its guard holds its lock, and the remap reads it itself. Says what was
/// done with each; an error leaves that run's files for a later try.
pub fn restore_leftovers(paths: &Paths, guarded: bool) -> Vec<Result<String, String>> {
    let own = guarded.then(|| paths.caps_lock_remap());
    machid::restore_leftovers(&paths.caps_lock_dir(), own.as_deref())
}

/// `hootkey caps-lock-guard <file>`: waits for Hootkey to end, then puts
/// Caps Lock back if it's still F18 (`machid::guard`). Notes in
/// `exits.jsonl` that it checked a remap left over, and what came of it.
pub fn run(file: Option<&String>) -> ExitCode {
    let Some(file) = file else {
        return ExitCode::from(2);
    };
    let ended = "Hootkey ended without putting Caps Lock back";
    let (message, code) = match machid::guard(Path::new(file)) {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(what)) => (format!("{ended}: {what}"), ExitCode::SUCCESS),
        // Hootkey still runs: it refuses this guard and says so.
        Err(e @ GuardFailed::NoLock(_)) => (format!("Caps Lock: {e}"), ExitCode::FAILURE),
        Err(e @ GuardFailed::Restore(_)) => (format!("{ended}: {e}"), ExitCode::FAILURE),
    };
    if let Some(paths) = Paths::new() {
        let _ = ExitLine::new("caps-lock", message).append(&paths.exits());
    }
    code
}
