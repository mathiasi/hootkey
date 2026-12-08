// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike J: how fast a hint overlay gets on screen on macOS
//! (docs/plans/M3-spikes.md).
//!
//!   mac-overlay check [--prompt]
//!   mac-overlay run   --kind layers|metal --mode always|order [--hints 300]
//!                     [--triggers 200] [--log FILE]
//!   mac-overlay suite [--log FILE]
//!   mac-overlay checks
//!   mac-overlay idle  --kind layers|metal
//!   mac-overlay cold  --kind layers|metal [--minutes 10]
//!   mac-overlay show  --kind layers|metal --mode always|order [--seconds 60]
//!
//! One borderless panel per display, above everything, which ignores the
//! mouse and never activates. `layers` draws with one `CALayer` per hint,
//! `metal` with one `CAMetalLayer` per display. `always` keeps the panels on
//! screen, empty; `order` orders them in and out.
//!
//! t0 is when a trigger fires on a thread of its own, t1 when the frame has
//! been handed over, t2 the display time of the first captured frame with the
//! trigger's marker colour. Capture is 12×12 points around the marker, and
//! needs Screen Recording. No pixel is kept or written: a frame is reduced to
//! one of seven colour codes.
//!
//! Nothing here sends input or changes any setting.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod checks;
#[cfg(target_os = "macos")]
mod clock;
#[cfg(target_os = "macos")]
mod crate_run;
#[cfg(target_os = "macos")]
mod hints;
#[cfg(target_os = "macos")]
mod layers;
#[cfg(target_os = "macos")]
mod metal;
#[cfg(target_os = "macos")]
mod observer;
#[cfg(target_os = "macos")]
mod run;
#[cfg(target_os = "macos")]
mod stage;

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("mac-overlay needs macOS");
    ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
const USAGE: &str = "usage: mac-overlay check  [--prompt]
       mac-overlay run    --kind layers|metal --mode always|order [--hints N] [--triggers N] [--log FILE]
       mac-overlay suite  [--log FILE]
       mac-overlay tune   [--log FILE]
       mac-overlay checks
       mac-overlay idle   --kind layers|metal
       mac-overlay cold   --kind layers|metal [--minutes N]
       mac-overlay show   --kind layers|metal --mode always|order [--seconds N]
       mac-overlay crate-run [--hints N] [--triggers N] [--only DISPLAY] [--style NAME] [--log FILE]
       mac-overlay crate-idle [--seconds N]";

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("main must run on the main thread");
        return ExitCode::FAILURE;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // The harness runs beside the main run loop, as Hootkey's hook would.
    std::thread::spawn(move || {
        let code = match run::dispatch(&options) {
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

#[cfg(target_os = "macos")]
fn parse(args: &[String]) -> Result<run::Options, String> {
    use stage::{Kind, Mode};

    let mut o = run::Options {
        command: args.first().ok_or(USAGE)?.clone(),
        kind: Kind::Layers,
        mode: Mode::Always,
        hints: 300,
        triggers: 200,
        minutes: 10,
        seconds: 60,
        prompt: false,
        log: None,
        extra: stage::Extra::default(),
        only: None,
        style: "default".into(),
    };
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--prompt" => {
                o.prompt = true;
                continue;
            }
            "--hot" => {
                o.extra.hot = true;
                continue;
            }
            "--unsynced" => {
                o.extra.unsynced = true;
                continue;
            }
            _ => {}
        }
        let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
        let number = || v.parse::<u64>().map_err(|e| format!("{a}: {e}"));
        match a.as_str() {
            "--kind" => {
                o.kind = match v.as_str() {
                    "layers" => Kind::Layers,
                    "metal" => Kind::Metal,
                    _ => return Err(format!("{a}: layers or metal\n{USAGE}")),
                }
            }
            "--mode" => {
                o.mode = match v.as_str() {
                    "always" => Mode::Always,
                    "order" => Mode::Order,
                    _ => return Err(format!("{a}: always or order\n{USAGE}")),
                }
            }
            "--hints" => o.hints = number()? as usize,
            "--triggers" => o.triggers = number()? as usize,
            "--minutes" => o.minutes = number()?,
            "--seconds" => o.seconds = number()?,
            "--log" => o.log = Some(v.clone()),
            "--only" => o.only = Some(number()? as usize),
            "--style" => o.style = v.clone(),
            _ => return Err(format!("bad option {a}\n{USAGE}")),
        }
    }
    const COMMANDS: &[&str] = &[
        "check",
        "run",
        "suite",
        "tune",
        "checks",
        "idle",
        "cold",
        "show",
        "crate-run",
        "crate-idle",
    ];
    if !COMMANDS.contains(&o.command.as_str()) {
        return Err(USAGE.into());
    }
    Ok(o)
}
