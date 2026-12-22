// SPDX-License-Identifier: GPL-3.0-or-later
//! Hootkey: press the hotkey, type the label on what you want to click.
//!
//!   hootkey                  runs in the tray, or the menu bar on the Mac
//!   hootkey --measure        the same, and logs when hints are on screen
//!                            (t2), watching a marker with Desktop
//!                            Duplication, or ScreenCaptureKit on the Mac
//!   hootkey report [file]    p50, p95 and max of each invoke step, from
//!                            invokes.1.jsonl and invokes.jsonl in the log
//!                            folder, or from the given file alone
//!   hootkey quit             asks the running Hootkey to quit
//!
//! On the Mac, `hootkey caps-lock-guard <file>` is the process the app
//! starts to put Caps Lock back if it ends without doing so (D-072). On
//! Windows, a build with the `stall` feature also has `hootkey stall`, which
//! holds the running Hootkey's main thread for 20 s (D-073), and one with
//! `device-loss` has `hootkey lose-device`, which loses its overlays' GPU
//! devices as a GPU reset would (#83).
//!
//! A release build is a Windows GUI app, so it never opens a console. For
//! `report` it borrows the console of the terminal it was started from.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// Calibrating the camera, as both apps do it, and tested everywhere.
#[cfg(any(windows, target_os = "macos", test))]
mod calibration;
// Only the apps on Windows and the Mac read the config and write invoke
// lines; Linux has none yet.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    expect(dead_code, reason = "only Windows and the Mac read the config")
)]
mod config;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac follow display changes")
)]
mod displays;
#[cfg(any(target_os = "macos", test))]
mod dump;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    expect(dead_code, reason = "only Windows and the Mac record how runs end")
)]
mod exits;
// What both apps say about gaze, and tested everywhere.
#[cfg(any(windows, target_os = "macos", test))]
mod gaze;
// The tray's and the menu bar's owl, platform-free so that it is tested
// everywhere.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac show the owl")
)]
mod icons;
// Only the Mac uses it, though it is tested on Linux too.
#[cfg(unix)]
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "only the Mac takes this lock")
)]
mod instance;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac write invoke lines")
)]
mod invokes;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac write these files")
)]
mod jsonl;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac show hints")
)]
mod lifecycle;
#[cfg(any(windows, target_os = "macos"))]
mod logging;
#[cfg(target_os = "macos")]
mod mac;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    expect(dead_code, reason = "only Windows and the Mac need every path")
)]
mod paths;
// Platform-free, so that it is tested everywhere.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac try a start again")
)]
mod starts;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    expect(dead_code, reason = "only Windows and the Mac run vision")
)]
mod vision;
// Only Windows uses it, and it is platform-free so that it is tested
// everywhere.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "only Windows tries vision again")
)]
mod vision_tries;
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac walk windows")
)]
mod walks;
// The apps' on Windows and the Mac (D-033, D-073), and platform-free so
// that it is tested everywhere.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    expect(dead_code, reason = "only Windows and the Mac watch for hangs")
)]
mod watchdog;
#[cfg(windows)]
mod win;
// Platform-free, so that it is tested everywhere.
#[cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only Windows and the Mac restart hints")
)]
mod workers;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use paths::Paths;

const USAGE: &str = "\
usage:
  hootkey                  run in the tray
  hootkey --measure        also log when hints are on screen (t2)
  hootkey report [file]    p50, p95 and max of each invoke step, from
                           invokes.1.jsonl (the older lines) and invokes.jsonl
                           in the log folder, or from the given file alone
  hootkey quit             ask the running Hootkey to quit";

/// Prints to the terminal Hootkey was started from, if there is one.
fn out(text: &str) {
    #[cfg(windows)]
    win::attach_console();
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{text}");
    let _ = stdout.flush();
}

fn report(file: Option<&String>) -> ExitCode {
    let files = match (file, Paths::new()) {
        (Some(f), _) => vec![PathBuf::from(f)],
        (None, Some(p)) => vec![jsonl::older(&p.invokes()), p.invokes()],
        (None, None) => {
            out("no home folder, so no log folder; give the file");
            return ExitCode::FAILURE;
        }
    };
    match jsonl::read(&files) {
        Ok((found, text)) => {
            for path in found {
                out(&path.display().to_string());
            }
            out(&format!("\n{}", invokes::report(&text)));
            ExitCode::SUCCESS
        }
        Err(e) => {
            out(&e);
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn quit() -> ExitCode {
    told(win::quit_running())
}

/// Whether the running Hootkey took a message; `Ok(false)` if none runs.
#[cfg(windows)]
fn told(sent: Result<bool, String>) -> ExitCode {
    match sent {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            out("Hootkey isn't running.");
            ExitCode::FAILURE
        }
        Err(e) => {
            out(&format!(
                "Hootkey is running, but didn't take the message: {e}"
            ));
            ExitCode::FAILURE
        }
    }
}

/// `hootkey stall`: the running Hootkey holds its main thread, as a hung
/// one would, to see the watchdog at work (D-073).
#[cfg(all(windows, feature = "stall"))]
fn stall() -> ExitCode {
    told(win::stall_running())
}

/// How long `hootkey quit` waits for the running Hootkey to end.
#[cfg(target_os = "macos")]
const QUIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(target_os = "macos")]
fn quit() -> ExitCode {
    use instance::Quit;

    let Some(paths) = Paths::new() else {
        out("no home folder, so no Hootkey to find");
        return ExitCode::FAILURE;
    };
    let path = paths.instance();
    match instance::quit_running(&path, QUIT_WAIT) {
        Ok(Quit::Ended(_)) => ExitCode::SUCCESS,
        Ok(Quit::NotRunning) => {
            out("Hootkey isn't running.");
            ExitCode::FAILURE
        }
        Ok(Quit::StillRunning(pid)) => {
            out(&format!(
                "Hootkey (process {pid}) was asked to quit, and still runs after {} s.",
                QUIT_WAIT.as_secs()
            ));
            ExitCode::FAILURE
        }
        Err(e) => {
            out(&format!("{}: {e}", path.display()));
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn quit() -> ExitCode {
    out("Hootkey runs on Windows only for now (M1).");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn run(measure: bool) -> ExitCode {
    win::run(measure)
}

#[cfg(target_os = "macos")]
fn run(measure: bool) -> ExitCode {
    mac::run(measure)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run(_measure: bool) -> ExitCode {
    out("Hootkey runs on Windows only for now (M1).");
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => run(false),
        Some("--measure") => run(true),
        Some("quit") => quit(),
        #[cfg(all(windows, feature = "stall"))]
        Some("stall") => stall(),
        #[cfg(all(windows, feature = "device-loss"))]
        Some("lose-device") => told(win::lose_device_running()),
        #[cfg(target_os = "macos")]
        Some(mac::guard::ARG) => mac::guard::run(args.get(1)),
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

#[cfg(test)]
mod tests {
    /// The `uiAccess` build's manifest is this one with `uiAccess="true"`
    /// (build.rs, D-048), which needs `uiAccess="false"` here exactly once.
    #[test]
    fn the_manifest_says_uiaccess_false_once() {
        let manifest = include_str!("../hootkey.exe.manifest");
        assert_eq!(manifest.matches(r#"uiAccess="false""#).count(), 1);
        assert!(!manifest.contains(r#"uiAccess="true""#));
    }
}
