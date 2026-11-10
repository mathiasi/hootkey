// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike A: hotkey to hints on screen, for the native overlay.
//!
//!   overlay-latency run   [options] [--triggers 200] [--first-delay 2]
//!   overlay-latency idle  [options] [--seconds 60]
//!   overlay-latency check click-through|menus|clicks [options] [--notepad]
//!
//!   options: [--hints 300] [--monitors all|DISPLAY5,DISPLAY1] [--prewarm]
//!            [--threads single|per-monitor] [--text drawtext|layouts]
//!            [--order render-show|show-render|always-visible] [--no-transitions]
//!
//! `run` records, for each trigger and monitor:
//!   t0  hotkey seen in the low-level keyboard hook
//!   t1  overlay rendered, presented and shown (renderer has handed off)
//!   t2  the compositor's present time of the first frame showing the marker,
//!       from Desktop Duplication
//! and whether the foreground window changed (the overlay must never take focus).
//! `idle` only creates the overlays and waits, for measuring idle cost from
//! outside. `check` runs one pass/fail check (see `checks.rs`).

use std::process::ExitCode;

#[cfg(windows)]
use overlay_latency::harness;

const USAGE: &str = "usage: overlay-latency run   [options] [--triggers N] [--first-delay SECS]
       overlay-latency idle  [options] [--seconds N]
       overlay-latency check click-through|menus|clicks [options] [--notepad]
options: [--hints N] [--monitors all|DISPLAYa,DISPLAYb] [--prewarm]
         [--threads single|per-monitor] [--text drawtext|layouts]
         [--order render-show|show-render|always-visible] [--no-transitions]";

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn run() -> Result<bool, String> {
    Err("overlay-latency needs Windows".into())
}

/// Ok(false) when a check ran and failed.
#[cfg(windows)]
fn run() -> Result<bool, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (task, rest) = match args.first().map(String::as_str) {
        Some("run") => ("run", &args[1..]),
        Some("idle") => ("idle", &args[1..]),
        Some("check") => (
            "check",
            args.get(2..).ok_or(format!("check needs a name\n{USAGE}"))?,
        ),
        _ => return Err(USAGE.into()),
    };
    let mut opts = harness::Options {
        triggers: 200,
        hints: 300,
        monitors: "all".into(),
        prewarm: false,
        per_monitor: false,
        layouts: false,
        order: harness::Order::RenderShow,
        no_transitions: false,
        first_delay: std::time::Duration::from_secs(2),
    };
    let (mut seconds, mut notepad) = (60, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--no-transitions" => {
                opts.no_transitions = true;
                continue;
            }
            "--prewarm" => {
                opts.prewarm = true;
                continue;
            }
            "--notepad" => {
                notepad = true;
                continue;
            }
            _ => {}
        }
        let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
        let num = |v: &str| v.parse::<u64>().map_err(|e| format!("{a}: {e}"));
        match (a.as_str(), v.as_str()) {
            ("--triggers", v) => opts.triggers = num(v)?,
            ("--first-delay", v) => opts.first_delay = std::time::Duration::from_secs(num(v)?),
            ("--seconds", v) => seconds = num(v)?,
            ("--hints", v) => opts.hints = num(v)? as usize,
            ("--monitors", v) => opts.monitors = v.to_string(),
            ("--threads", "single") => opts.per_monitor = false,
            ("--threads", "per-monitor") => opts.per_monitor = true,
            ("--text", "drawtext") => opts.layouts = false,
            ("--text", "layouts") => opts.layouts = true,
            ("--order", v) => {
                opts.order = harness::Order::parse(v).ok_or(format!("bad --order {v}\n{USAGE}"))?
            }
            _ => return Err(format!("bad option {a} {v}\n{USAGE}")),
        }
    }
    match task {
        "run" => harness::run(&opts).map(|()| true),
        "idle" => harness::idle(&opts, seconds).map(|()| true),
        _ => harness::check(&opts, &args[1], notepad),
    }
}
