// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike B: records Desktop Duplication dirty and move rects on every monitor
//! (geometry only, never pixels) and summarises them per scenario.
//!
//!   capture-dirty-rects record --label idle --seconds 120
//!   capture-dirty-rects record --scenario scrolling --monitor DISPLAY6
//!   capture-dirty-rects summarize spikes/capture-dirty-rects/logs/*.jsonl

mod log;
mod summarize;

#[cfg(windows)]
mod bench;
#[cfg(windows)]
mod drive;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod record;
#[cfg(windows)]
mod switch;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  capture-dirty-rects record [--label NAME] [--seconds N] [--out DIR]
                             [--scenario scrolling|typing|video|blank|dragging|desktop-switch]
                             [--monitor DISPLAYn] [--page scenario.html] [--readback]
  capture-dirty-rects bench [--iterations N]
  capture-dirty-rects summarize FILE.jsonl...

--scenario drives the run itself (the label defaults to the scenario name).
--readback copies every frame's dirty rects (and every 10th frame in full) to the CPU.
bench times GPU -> CPU and GPU -> CPU -> other GPU transfers on synthetic textures.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("record") => record_cmd(&args[1..]),
        Some("bench") => bench_cmd(&args[1..]),
        Some("summarize") => {
            summarize::run(&args[1..].iter().map(PathBuf::from).collect::<Vec<_>>())
        }
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn record_cmd(args: &[String]) -> Result<(), String> {
    let mut opts = record::Options::default();
    let mut label_given = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or(format!("{arg} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--label" => {
                opts.label = value()?;
                label_given = true;
            }
            "--seconds" => {
                opts.seconds = value()?.parse().map_err(|e| format!("--seconds: {e}"))?
            }
            "--out" => opts.out_dir = PathBuf::from(value()?),
            "--scenario" => {
                let name = value()?;
                opts.scenario = Some(
                    drive::Scenario::parse(&name)
                        .ok_or(format!("unknown scenario {name}\n{USAGE}"))?,
                );
            }
            "--monitor" => opts.monitor = value()?,
            "--page" => opts.page = PathBuf::from(value()?),
            "--readback" => opts.readback = true,
            other => return Err(format!("unknown option {other}\n{USAGE}")),
        }
    }
    if let (Some(s), false) = (opts.scenario, label_given) {
        opts.label = s.name().to_string();
    }
    record::run(&opts)
}

#[cfg(not(windows))]
fn record_cmd(_args: &[String]) -> Result<(), String> {
    Err("record needs Windows (DXGI Desktop Duplication)".to_string())
}

#[cfg(windows)]
fn bench_cmd(args: &[String]) -> Result<(), String> {
    let iterations = match args {
        [] => 200,
        [flag, n] if flag == "--iterations" => {
            n.parse().map_err(|e| format!("--iterations: {e}"))?
        }
        _ => return Err(USAGE.to_string()),
    };
    bench::run(iterations)
}

#[cfg(not(windows))]
fn bench_cmd(_args: &[String]) -> Result<(), String> {
    Err("bench needs Windows (D3D11)".to_string())
}
