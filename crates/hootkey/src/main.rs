// SPDX-License-Identifier: GPL-3.0-or-later
//! Hootkey: press the hotkey, type the label on what you want to click.
//!
//!   hootkey                  runs in the tray
//!   hootkey report [file]    p50, p95 and max of each invoke step, from
//!                            invokes.jsonl in the log folder by default
//!
//! A release build is a Windows GUI app, so it never opens a console. For
//! `report` it borrows the console of the terminal it was started from.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// Only the Windows app reads the config and writes invoke lines, for now.
#[cfg_attr(not(windows), allow(dead_code))]
mod config;
#[cfg_attr(not(windows), allow(dead_code))]
mod invokes;
#[cfg_attr(not(windows), allow(dead_code))]
mod paths;
#[cfg(windows)]
mod win;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use paths::Paths;

const USAGE: &str = "\
usage:
  hootkey                  run in the tray
  hootkey report [file]    p50, p95 and max of each invoke step";

/// Prints to the terminal Hootkey was started from, if there is one.
fn out(text: &str) {
    #[cfg(windows)]
    win::attach_console();
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{text}");
    let _ = stdout.flush();
}

fn report(file: Option<&String>) -> ExitCode {
    let path = match (file, Paths::new()) {
        (Some(f), _) => PathBuf::from(f),
        (None, Some(p)) => p.invokes(),
        (None, None) => {
            out("no home folder, so no log folder; give the file");
            return ExitCode::FAILURE;
        }
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            out(&format!("{}\n", path.display()));
            out(&invokes::report(&text));
            ExitCode::SUCCESS
        }
        Err(e) => {
            out(&format!("{}: {e}", path.display()));
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn run() -> ExitCode {
    win::run()
}

#[cfg(not(windows))]
fn run() -> ExitCode {
    out("Hootkey runs on Windows only for now (M1).");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => run(),
        Some("report") => report(args.get(1)),
        Some("help" | "-h" | "--help") => {
            out(USAGE);
            ExitCode::SUCCESS
        }
        Some(other) => {
            out(&format!("unknown argument {other:?}\n{USAGE}"));
            ExitCode::from(2)
        }
    }
}
