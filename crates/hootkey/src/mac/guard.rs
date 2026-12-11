// SPDX-License-Identifier: GPL-3.0-or-later
//! The Caps Lock guard (D-069): a process of its own that puts Caps Lock
//! back when Hootkey ends without doing so.
//!
//! While Caps Lock is the hotkey, Caps Lock is mapped to F18 system-wide,
//! and the mapping outlives Hootkey. Hootkey puts it back when it stops the
//! tap, but an abort, a crash, the watchdog's `_exit` (D-033) and SIGKILL
//! run nothing in Hootkey. So the first remap starts `hootkey
//! caps-lock-guard <file>`, with its stdin a pipe that only Hootkey holds.
//! Whichever way Hootkey ends, the pipe closes, and the guard puts back what
//! the file saved if Caps Lock is still F18 (`machid::restore_leftover`).
//! After a clean stop there's no file, and it does nothing.
//!
//! The guard has a process group of its own and ignores the quit signals,
//! so neither Ctrl+C in a terminal nor `pkill hootkey` ends it before
//! Hootkey.

#![allow(unsafe_code, reason = "signal(2), to ignore the quit signals")]

use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use hootkey_input::machid;

use crate::exits::ExitLine;
use crate::paths::Paths;

/// The argument that makes `hootkey` the guard.
pub const ARG: &str = "caps-lock-guard";

/// The running guard. Its stdin is the pipe it watches.
#[derive(Debug)]
pub struct Guard(Child);

impl Guard {
    /// Starts a guard for the remap that saves its original in `file`.
    pub fn spawn(file: &Path) -> io::Result<Self> {
        Command::new(std::env::current_exe()?)
            .arg(ARG)
            .arg(file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(Self)
    }

    /// At the end of a clean run: closes the pipe and waits for the guard,
    /// which finds nothing to put back unless Hootkey couldn't.
    pub fn end(mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

/// How long a new run waits for an earlier run's guard to put that run's
/// remap back, before it does so itself.
const GUARD_WAIT: Duration = Duration::from_secs(1);

/// At start, before anything maps Caps Lock: what runs that ended without
/// putting Caps Lock back left. Hootkey runs once at a time, so these runs
/// are gone, but a guard may be putting one back right now: it gets
/// [`GUARD_WAIT`] first. Says what was done with each.
pub fn restore_leftovers(paths: &Paths) -> Vec<Result<String, String>> {
    let mut done = Vec::new();
    let files = match paths.caps_lock_leftovers() {
        Ok(files) => files,
        // The remap's own file goes in the same folder, so applying it
        // fails too, and says so.
        Err(e) => return vec![Err(format!("couldn't look for them: {e}"))],
    };
    for file in files {
        let start = Instant::now();
        while file.exists() && start.elapsed() < GUARD_WAIT {
            sleep(Duration::from_millis(50));
        }
        match machid::restore_leftover(&file) {
            Ok(None) => {}
            Ok(Some(what)) => done.push(Ok(what)),
            Err(e) => done.push(Err(format!("{}: {e}", file.display()))),
        }
    }
    done
}

/// `hootkey caps-lock-guard <file>`: waits for the pipe to close, then puts
/// Caps Lock back if it's still F18, and notes it in `exits.jsonl`.
pub fn run(file: Option<&String>) -> ExitCode {
    let Some(file) = file else {
        return ExitCode::from(2);
    };
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: plain call. An ignored signal no longer ends the process.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    // Until Hootkey ends, whichever way.
    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
    let (message, code) = match machid::restore_leftover(Path::new(file)) {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(what)) => (what, ExitCode::SUCCESS),
        Err(e) => (format!("couldn't put it back: {e}"), ExitCode::FAILURE),
    };
    if let Some(paths) = Paths::new() {
        let line = ExitLine::new(
            "caps-lock",
            format!("Hootkey ended without putting Caps Lock back: {message}"),
        );
        let _ = line.append(&paths.exits());
    }
    code
}
