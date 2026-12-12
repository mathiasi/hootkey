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
//!                                 cmd-shift-space, ctrl-option-space or f18
//!   mac-keys remap                Caps Lock remapped to F18 at the HID level,
//!                                 then the grab with F18 as the hotkey
//!   mac-keys unmap                puts back a mapping a remap left behind
//!   mac-keys mapping              the HID-level key mapping now
//!   mac-keys caps-set             each way of switching caps lock by hand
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
//! `remap` changes a system-wide setting that outlives this process. It
//! saves the original first, and puts it back when it ends; its watchdog
//! puts it back if this process dies, and `unmap` if both do.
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
mod hid;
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
       mac-keys grab   [caps|cmd-shift-space|ctrl-option-space|f18] [--seconds N]
       mac-keys remap  [--seconds N] | unmap | mapping | caps-set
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
    // These two only talk to the HID system.
    if o.command == "unmap" {
        // A remap holds this while it runs, whichever build it is: one from
        // another binary wouldn't pass `is_spike`, and its file would look
        // abandoned.
        let _no_remap = match hid::RunLock::take() {
            Ok(lock) => lock,
            Err(e) => {
                eprintln!("{e}; its mapping is left to it");
                return ExitCode::FAILURE;
            }
        };
        // Hootkey's: while it or an example has Caps Lock, this leaves it.
        let remapper = match hid::RemapLock::take() {
            Ok(lock) => lock,
            Err(e) => {
                eprintln!("{e}; its mapping is left to it");
                return ExitCode::FAILURE;
            }
        };
        let (done, running) = match hid::restore_abandoned(&remapper, |pid| {
            i32::try_from(pid).is_ok_and(tap::is_spike)
        }) {
            Ok(found) => found,
            Err(e) => {
                eprintln!("couldn't look for originals to put back: {e}");
                return ExitCode::FAILURE;
            }
        };
        for what in &done {
            println!("{what}");
        }
        for pid in &running {
            println!("run {pid} still runs; its mapping is left to it");
        }
        if done.is_empty() && running.is_empty() {
            println!("nothing to put back");
        }
        return if done.iter().any(|d| d.contains("couldn't")) {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }
    if o.command == "mapping" {
        return match hid::describe() {
            Ok(text) => {
                print!("{text}");
                match hid::restore_files() {
                    Ok(files) => {
                        for (pid, file) in files {
                            println!(
                                "run {pid}'s original waits to be put back in {}",
                                file.display()
                            );
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("couldn't look for originals to put back: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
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
