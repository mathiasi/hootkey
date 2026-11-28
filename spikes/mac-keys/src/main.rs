// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike I: whether a macOS event tap can do what M1's keyboard hook does
//! (docs/plans/M3-spikes.md).
//!
//!   mac-keys check  [--prompt]   the permissions this needs
//!   mac-keys taps                 every event tap on the system
//!   mac-keys layout               Mac key codes and labels on this layout
//!   mac-keys caps   [--swallow]   what Caps Lock sends, and whether
//!                                 dropping it stops the toggle
//!   mac-keys grab [HOTKEY]        M1's grab.rs on real keys: caps,
//!                                 cmd-shift-space or ctrl-option-space
//!   mac-keys inject               1,000 injected keys while grabbed
//!   mac-keys slow                 how slow a callback may be
//!   mac-keys secure               what a tap sees in a password field
//!   mac-keys swap                 which codes the key left of 1 and the
//!                                 key left of Z send (ISO or ANSI)
//!   mac-keys clicks               enigo and CGEvent clicks on targets
//!   mac-keys crate-grab           hootkey-input's own tap, by hand (M3)
//!   mac-keys crate-inject         inject, with hootkey-input's own tap
//!   mac-keys crate-clicks         hootkey-input's clicks, all four actions
//!
//! **Safety.** Every command with an active tap ends it after at most
//! `--seconds` (55 at most), and starts a second process that kills this one
//! 5 s after that if it hasn't ended. Developers report that input freezes
//! system-wide when Accessibility is revoked while an active tap runs, so
//! never change Accessibility while this runs.
//!
//! No typed key is printed or written: only counts, times, and which events
//! Caps Lock and the modifiers send. `swap` keeps the code of two keys
//! only, `kVK_ISO_Section` and `kVK_ANSI_Grave`, and counts the rest.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod carbon;
#[cfg(target_os = "macos")]
mod clicks;
#[cfg(target_os = "macos")]
mod clock;
#[cfg(target_os = "macos")]
mod keymap;
#[cfg(target_os = "macos")]
mod tap;
#[cfg(target_os = "macos")]
mod tests;
#[cfg(target_os = "macos")]
mod ui;

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("mac-keys needs macOS");
    ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
const USAGE: &str = "usage: mac-keys check [--prompt] | taps | layout
       mac-keys caps   [--swallow] [--seconds N]
       mac-keys grab   [caps|cmd-shift-space|ctrl-option-space] [--seconds N]
       mac-keys inject [--count N]
       mac-keys slow   [--seconds N]
       mac-keys secure [--seconds N]
       mac-keys swap   [--seconds N]
       mac-keys clicks
       mac-keys crate-grab [--seconds N] | crate-inject [--count N] | crate-clicks";

#[cfg(target_os = "macos")]
#[derive(Clone, Debug)]
pub struct Options {
    pub command: String,
    pub seconds: u64,
    pub count: usize,
    pub prompt: bool,
    pub swallow: bool,
    pub rest: Vec<String>,
}

#[cfg(target_os = "macos")]
fn parse() -> Result<Options, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Options {
        command: args.first().ok_or(USAGE)?.clone(),
        seconds: 30,
        count: 1000,
        prompt: false,
        swallow: false,
        rest: Vec::new(),
    };
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--prompt" => o.prompt = true,
            "--swallow" => o.swallow = true,
            "--seconds" | "--count" => {
                let v = it.next().ok_or(format!("{a} needs a value"))?;
                let n: u64 = v.parse().map_err(|e| format!("{a}: {e}"))?;
                if a == "--seconds" {
                    o.seconds = n;
                } else {
                    o.count = n as usize;
                }
            }
            _ => o.rest.push(a.clone()),
        }
    }
    Ok(o)
}

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let o = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    // The watchdog is this binary too, and needs no app.
    if o.command == "watchdog" {
        tap::watchdog(&o.rest);
        return ExitCode::SUCCESS;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    std::thread::spawn(move || {
        let code = match tests::dispatch(&o) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
        std::process::exit(code);
    });
    app.run();
    ExitCode::SUCCESS
}
