// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike F: what accessibility misses (docs/PLAN.md, M2 step 2).
//!
//!   gaps measure [--label NAME] [--timeout-ms 2000] [--walks 2] [--delay-s 0]
//!   gaps collect [--label NAME] [--timeout-ms 2000] [--walks 2] [--delay-s 0] [--corpus corpus/local]
//!   gaps report LOG.json...
//!   gaps redraw LOG.json CORPUS_RUN_DIR
//!
//! `measure` waits `--delay-s`, so the window to have in front can be
//! clicked, then walks every visible window with Hootkey's query, as many
//! rounds as `--walks`, and measures for each window the share of its
//! visible area that is a gap: covered by no element that a rule counts as
//! known. It writes the run to `spikes/gaps/logs/` and prints its tables.
//! It sends no input and changes no window.
//!
//! `collect` does the same, then reads each monitor's pixels, and saves
//! them as PNG with every element's box as COCO JSON, and pictures of the
//! gaps under each rule, into a new folder of `--corpus`. That folder is
//! git-ignored, and its own `.gitignore` ignores everything in it.
//!
//! `report` prints the tables again from logs, and one per app over all.
//! `redraw` draws a collected run's gap pictures and writes its annotations
//! again from its saved screenshots, after the rules changed.
//!
//! Logs and tables carry executable names, window classes, rectangles,
//! control types, counts and times: never titles, element names or text.

#![cfg_attr(not(windows), allow(dead_code))]

mod analyse;
mod corpus;
mod cover;
mod model;
mod report;
mod rules;
#[cfg(windows)]
mod win;

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use model::Run;

const USAGE: &str = "usage: gaps measure [--label NAME] [--timeout-ms N] [--walks N] [--delay-s N]
       gaps collect [--label NAME] [--timeout-ms N] [--walks N] [--delay-s N] [--corpus DIR]
       gaps report LOG.json...
       gaps redraw LOG.json CORPUS_RUN_DIR";

const LOGS: &str = "spikes/gaps/logs";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("report") => report(&args[1..]),
        Some("redraw") => match &args[1..] {
            [log, dir] => {
                let run = load(Path::new(log))?;
                corpus::redraw(Path::new(dir), &run, &analyse::analyse(&run))
            }
            _ => Err(USAGE.into()),
        },
        Some(cmd @ ("measure" | "collect")) => take(cmd == "collect", &args[1..]),
        _ => Err(USAGE.into()),
    }
}

fn load(path: &Path) -> Result<Run, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let run: Run = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if run.version != model::VERSION {
        return Err(format!(
            "{}: log version {}, not {}",
            path.display(),
            run.version,
            model::VERSION
        ));
    }
    Ok(run)
}

fn report(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err(USAGE.into());
    }
    let mut apps = report::Apps::default();
    for p in paths {
        let run = load(Path::new(p))?;
        let a = analyse::analyse(&run);
        println!("{}", report::run_tables(&run, &a));
        apps.add(&run, &a);
    }
    println!("### Per app, over {} runs\n\n{}", paths.len(), apps.table());
    Ok(())
}

/// Letters, digits, `-` and `_`, so a label is safe in a file name.
fn clean(label: &str) -> String {
    let s: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    if s.is_empty() { "run".into() } else { s }
}

#[cfg(not(windows))]
fn take(_collect: bool, _args: &[String]) -> Result<(), String> {
    Err("measure and collect need Windows; report runs anywhere".into())
}

#[cfg(windows)]
fn take(collect: bool, args: &[String]) -> Result<(), String> {
    let mut opts = win::Options {
        label: "run".into(),
        timeout_ms: 2000,
        walks: 2,
        screenshots: collect,
    };
    let mut corpus_root = std::path::PathBuf::from("corpus/local");
    let mut delay_s = 0;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
        let num = || v.parse::<u64>().map_err(|e| format!("{a}: {e}"));
        match a.as_str() {
            "--label" => opts.label = clean(v),
            "--timeout-ms" => opts.timeout_ms = num()?,
            "--walks" => opts.walks = num()? as usize,
            "--delay-s" => delay_s = num()?,
            "--corpus" if collect => corpus_root = v.into(),
            _ => return Err(format!("bad option {a}\n{USAGE}")),
        }
    }
    if delay_s > 0 {
        eprintln!("starting in {delay_s} s");
        std::thread::sleep(std::time::Duration::from_secs(delay_s));
    }
    let (run, shots) = win::take(&opts)?;

    let logs = Path::new(LOGS);
    fs::create_dir_all(logs).map_err(|e| format!("{}: {e}", logs.display()))?;
    let name = format!("{}-{}", run.unix_time, run.label);
    let log = logs.join(format!("{name}.json"));
    let text = serde_json::to_string(&run).map_err(|e| e.to_string())?;
    fs::write(&log, text).map_err(|e| format!("{}: {e}", log.display()))?;

    let a = analyse::analyse(&run);
    if collect {
        corpus::ensure_ignored(&corpus_root)?;
        let dir = corpus_root.join(&name);
        corpus::write(&dir, &run, &a, &shots)?;
        eprintln!("corpus: {}", dir.display());
    }
    println!("{}", report::run_tables(&run, &a));
    let mut apps = report::Apps::default();
    apps.add(&run, &a);
    println!("### Per app\n\n{}", apps.table());
    eprintln!("log: {}", log.display());
    Ok(())
}
