// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike A: hotkey to hints on screen.
//!
//!   overlay-latency run [--triggers 200] [--hints 300] [--monitors all|DISPLAY5,DISPLAY1]
//!                       [--prewarm] [--threads single|per-monitor] [--text drawtext|layouts]
//!
//! For each trigger and monitor it records:
//!   t0  hotkey seen in the low-level keyboard hook
//!   t1  overlay rendered, presented and shown (renderer has handed off)
//!   t2  the compositor's present time of the first frame showing the marker,
//!       from Desktop Duplication
//! and whether the foreground window changed (the overlay must never take focus).

#[cfg(windows)]
mod common;
#[cfg(windows)]
mod harness;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod observer;

use std::process::ExitCode;

const USAGE: &str =
    "usage: overlay-latency run [--triggers N] [--hints N] [--monitors all|DISPLAYa,DISPLAYb]
                           [--prewarm] [--threads single|per-monitor] [--text drawtext|layouts]
                           [--order render-show|show-render|always-visible] [--no-transitions]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn run() -> Result<(), String> {
    Err("overlay-latency needs Windows".into())
}

#[cfg(windows)]
fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("run") {
        return Err(USAGE.into());
    }
    let mut opts = harness::Options {
        triggers: 200,
        hints: 300,
        monitors: "all".into(),
        prewarm: false,
        per_monitor: false,
        layouts: false,
        order: harness::Order::RenderShow,
        no_transitions: false,
    };
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        if a == "--no-transitions" {
            opts.no_transitions = true;
            continue;
        }
        if a == "--prewarm" {
            opts.prewarm = true;
            continue;
        }
        let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
        match (a.as_str(), v.as_str()) {
            ("--triggers", v) => {
                opts.triggers = v.parse().map_err(|e| format!("--triggers: {e}"))?
            }
            ("--hints", v) => opts.hints = v.parse().map_err(|e| format!("--hints: {e}"))?,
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
    harness::run(&opts)
}
