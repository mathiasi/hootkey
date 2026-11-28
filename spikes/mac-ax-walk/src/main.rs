// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike H: what walking the macOS accessibility tree costs
//! (docs/plans/M3-spikes.md).
//!
//!   mac-ax-walk check [--prompt]
//!   mac-ax-walk walk  [--warm 5] [--budget 480] [--covered] [--log FILE]
//!   mac-ax-walk wake  --apps Chrome,Claude [--log FILE]
//!   mac-ax-walk unwake --apps Chrome,Claude
//!   mac-ax-walk rewake --apps Claude
//!   mac-ax-walk watch [--seconds 120] [--interval-ms 250] [--log FILE]
//!
//! `check` says whether macOS trusts this app for Accessibility. `--prompt`
//! asks for it.
//!
//! `walk` walks each visible window (`--covered`: each on-screen one) once
//! cold, then `--warm` times in every variant, and reports times, calls,
//! elements and the target apps' CPU time. Then it measures the occlusion
//! checks, one thread per app, and what is outside windows.
//!
//! `wake` walks the named apps' windows, switches their accessibility tree on
//! with the private attributes, walks them again, and puts the attributes
//! back, also if it is interrupted. It leaves apps alone whose tree is on
//! already. `unwake` only switches them off. `rewake` switches Electron's on
//! and leaves it, for an app whose tree was on before.
//!
//! `watch` re-walks the window in front while you use it, and counts the
//! notifications its app sent, to see what signals a change.
//!
//! Nothing here sends input. Only executable names, accessibility roles,
//! counts, positions and times are printed or logged: never window titles,
//! element names, values or text.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod ax;
#[cfg(target_os = "macos")]
mod desk;
#[cfg(target_os = "macos")]
mod stats;
#[cfg(target_os = "macos")]
mod wake;
#[cfg(target_os = "macos")]
mod walk;
#[cfg(target_os = "macos")]
mod watch;

#[cfg(target_os = "macos")]
const USAGE: &str = "usage: mac-ax-walk check [--prompt]
       mac-ax-walk walk   [--warm N] [--budget SECONDS] [--covered] [--log FILE]
       mac-ax-walk wake   --apps NAME,... [--log FILE]
       mac-ax-walk unwake --apps NAME,...
       mac-ax-walk rewake --apps NAME,...
       mac-ax-walk watch  [--seconds N] [--interval-ms N] [--log FILE]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn run() -> Result<(), String> {
    Err("mac-ax-walk needs macOS".into())
}

#[cfg(target_os = "macos")]
fn run() -> Result<(), String> {
    use std::time::Duration;

    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or(USAGE)?;
    let (mut warm, mut budget_s, mut seconds, mut interval_ms) = (5, 480, 120, 250);
    let (mut covered, mut prompt) = (false, false);
    let mut log = stats::Log::none();
    let mut apps: Vec<String> = Vec::new();
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value\n{USAGE}"));
        let number = |v: String| v.parse::<u64>().map_err(|e| format!("{v}: {e}"));
        match a.as_str() {
            "--warm" => warm = number(value()?)?,
            "--budget" => budget_s = number(value()?)?,
            "--seconds" => seconds = number(value()?)?,
            "--interval-ms" => interval_ms = number(value()?)?,
            "--covered" => covered = true,
            "--prompt" => prompt = true,
            "--log" => log = stats::Log::create(&value()?)?,
            "--apps" => apps = value()?.split(',').map(str::to_owned).collect(),
            _ => return Err(format!("bad option {a}\n{USAGE}")),
        }
    }

    let trusted = ax::trusted(prompt);
    if command == "check" {
        println!(
            "accessibility trusted: {}",
            if trusted { "yes" } else { "no" }
        );
        return Ok(());
    }
    // Without the permission most calls fail, and some come back empty.
    if !trusted {
        return Err("not trusted for Accessibility; run: mac-ax-walk check --prompt".into());
    }
    ax::set_timeout(Duration::from_secs(2));
    match command.as_str() {
        "walk" => walk::run(
            warm as usize,
            Duration::from_secs(budget_s),
            covered,
            &mut log,
        ),
        "wake" => wake::run(&apps, &mut log),
        "unwake" => wake::leave(&apps, false),
        "rewake" => wake::leave(&apps, true),
        "watch" => watch::run(
            Duration::from_secs(seconds),
            Duration::from_millis(interval_ms),
            &mut log,
        ),
        _ => Err(USAGE.into()),
    }
}
