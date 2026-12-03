// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike K: does `uiAccess` put hints above Windows' own popups and over
//! elevated apps, and what does it take to start such a program?
//! (docs/spikes/K-uiaccess.md)
//!
//! One source, two programs that differ only in their manifest:
//! `uiaccess-probe` asks for uiAccess, `uiaccess-plain` doesn't.
//!
//!   info [--out FILE]    this process's token: integrity level, uiAccess,
//!                        elevation, and whether it is in a job
//!   run [--seconds N] [--allow-messages] [--walk-popups]
//!                        a marker grid on every monitor, a keyboard hook
//!                        and a tray icon, and a log of every window above
//!                        the desktop band with how many of its markers can
//!                        be seen. Caps Lock walks those windows (and an
//!                        elevated foreground window) with Hootkey's own
//!                        query and outlines what would get hints;
//!                        `--walk-popups` does that for each popup as it
//!                        appears.
//!   launch EXE           starts `EXE info` with CreateProcess, then with
//!                        ShellExecuteEx, and reports both
//!   quit                 asks a running `run` to quit, as `hootkey quit`
//!                        does: FindWindow and a posted WM_APP message
//!
//! Logs go to %LOCALAPPDATA%\hootkey-spike-k\ as JSON lines: executable
//! names, window classes, bands, sizes, counts and times. Never window
//! titles, element names, text or pixels.

#![cfg(windows)]
#![allow(unsafe_code, reason = "a Windows spike: Win32 calls throughout")]

pub mod desk;
mod hook;
pub mod launch;
pub mod log;
mod markers;
mod overlay;
pub mod probe;
pub mod token;

use std::process::ExitCode;

const USAGE: &str =
    "usage: info [--out FILE] | run [--seconds N] [--allow-messages] [--walk-popups] | launch EXE | quit";

/// Both programs' `main`. `name` is the program's, for the log.
pub fn main(name: &'static str) -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or(&[]);
    match args.first().map(String::as_str) {
        Some("info") => token::info_command(name, rest),
        Some("run") => probe::run(name, rest),
        Some("launch") => launch::launch(rest),
        Some("quit") => launch::quit(),
        _ => {
            println!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
