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
use std::time::Duration;

use hootkey_input::machid;

use crate::exits::ExitLine;
use crate::paths::Paths;

use machid::GuardFailed;
pub use machid::{GUARD_ARG as ARG, Guard};

/// How long a new run waits for an earlier run's guard to finish putting
/// that run's remap back. A guard is done in about a second at most: a
/// read-back takes up to half a second for each of the two ways.
const GUARD_WAIT: Duration = Duration::from_secs(3);

/// What runs that ended without putting Caps Lock back left, and their
/// guards did not: done before this run maps Caps Lock or starts its guard.
/// Every run's file is looked at, this process's ID included: until then
/// this run has none, so one by that name is an earlier run's. Each run's
/// guard is waited for ([`machid::wait_for_guard`]), so that two processes
/// never write the mapping at once. Says what was done with each; an error
/// leaves that run's files for a later try.
pub fn restore_leftovers(paths: &Paths) -> Vec<Result<String, String>> {
    let files = match paths.caps_lock_leftovers() {
        Ok(files) => files,
        // The remap's own file goes in the same folder, so applying it
        // fails too, and says so.
        Err(e) => return vec![Err(format!("couldn't look for them: {e}"))],
    };
    files
        .into_iter()
        .filter_map(|file| restore_one(&file).transpose())
        .collect()
}

fn restore_one(file: &Path) -> Result<Option<String>, String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let lock = machid::wait_for_guard(file, GUARD_WAIT).map_err(at)?;
    let done = machid::restore_leftover(file).map_err(at)?;
    let _ = std::fs::remove_file(machid::guard_lock_path(file));
    drop(lock);
    Ok(done)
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
