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
mod drive;
#[cfg(windows)]
mod record;

use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  capture-dirty-rects record [--label NAME] [--seconds N] [--out DIR]
                             [--scenario scrolling|typing|video|blank|dragging]
                             [--monitor DISPLAYn] [--page scenario.html]
  capture-dirty-rects summarize FILE.jsonl...

--scenario drives the run itself (the label defaults to the scenario name).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("record") => record_cmd(&args[1..]),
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
