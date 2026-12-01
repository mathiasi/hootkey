// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike G: pixels on demand (docs/PLAN.md, step 4). Run from the repository
//! root on Windows:
//!
//!   shadow-copy devices
//!   shadow-copy reads [--monitor DISPLAYn]... [--reader shared|own|none]... [--per-size N] [--cold N]
//!   shadow-copy scroll --monitor DISPLAYn [--reader R]... [--seconds S]
//!   shadow-copy case <overlay|capture-own-device|capture-on-overlay|capture-on-overlay-reader-own> [--seconds S]
//!   shadow-copy open [--monitor DISPLAYn]... [--fullscreen] [--times N]
//!   shadow-copy pair [--seconds S]
//!   shadow-copy run [--quick]
//!
//! Everything goes to a JSON-lines log in `spikes/shadow-copy/logs/` (or
//! `--log FILE`): counts, sizes, times and executable names, never pixels,
//! window titles or text. Read pixels stay in memory and are dropped.

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod census;
#[cfg(windows)]
mod devices;
#[cfg(windows)]
mod drive;
#[cfg(windows)]
mod fullscreen;
#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod open;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod pair;
#[cfg(windows)]
mod reads;
#[cfg(windows)]
mod stats;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod tiles;

#[cfg(not(windows))]
mod gpu {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Rect {
        pub x: u32,
        pub y: u32,
        pub w: u32,
        pub h: u32,
    }
}

use std::process::ExitCode;

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn run_cli() -> Result<(), String> {
    Err("shadow-copy needs Windows (DXGI Desktop Duplication)".into())
}

#[cfg(windows)]
use windows_main::run_cli;

#[cfg(windows)]
mod windows_main {
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };

    use crate::capture::Reading;
    use crate::fullscreen::FullScreen;
    use crate::gpu::{self, OutputInfo};
    use crate::stats::Log;
    use crate::{devices, open, pair, reads};

    const USAGE: &str = "usage: see the top of spikes/shadow-copy/src/main.rs";

    struct Args {
        cmd: String,
        monitors: Vec<String>,
        readers: Vec<Reading>,
        per_size: usize,
        cold: usize,
        seconds: Option<u64>,
        times: usize,
        fullscreen: bool,
        quick: bool,
        log: Option<PathBuf>,
        page: PathBuf,
        case: Option<String>,
        /// `run`'s parts: cases, reads, scroll, open.
        parts: Vec<String>,
    }

    fn parse() -> Result<Args, String> {
        let mut it = std::env::args().skip(1);
        let cmd = it.next().ok_or(USAGE)?;
        let mut a = Args {
            cmd,
            monitors: Vec::new(),
            readers: Vec::new(),
            per_size: 20,
            cold: 3,
            seconds: None,
            times: 15,
            fullscreen: false,
            quick: false,
            log: None,
            page: PathBuf::from("spikes/capture-dirty-rects/scenarios/scenario.html"),
            case: None,
            parts: ["cases", "reads", "scroll", "open"]
                .map(String::from)
                .to_vec(),
        };
        while let Some(arg) = it.next() {
            let mut value = || it.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--monitor" => a.monitors.push(value()?.to_ascii_uppercase()),
                "--reader" => {
                    let v = value()?;
                    a.readers
                        .push(Reading::parse(&v).ok_or(format!("unknown reader {v}"))?);
                }
                "--per-size" => a.per_size = value()?.parse().map_err(|e| format!("{e}"))?,
                "--cold" => a.cold = value()?.parse().map_err(|e| format!("{e}"))?,
                "--seconds" => a.seconds = Some(value()?.parse().map_err(|e| format!("{e}"))?),
                "--times" => a.times = value()?.parse().map_err(|e| format!("{e}"))?,
                "--fullscreen" => a.fullscreen = true,
                "--quick" => a.quick = true,
                "--log" => a.log = Some(PathBuf::from(value()?)),
                "--page" => a.page = PathBuf::from(value()?),
                "--parts" => a.parts = value()?.split(',').map(String::from).collect(),
                other if !other.starts_with("--") && a.case.is_none() => {
                    a.case = Some(other.to_string());
                }
                other => return Err(format!("unknown option {other}\n{USAGE}")),
            }
        }
        Ok(a)
    }

    fn pick(all: &[OutputInfo], names: &[String]) -> Result<Vec<OutputInfo>, String> {
        if names.is_empty() {
            return Ok(all.to_vec());
        }
        names
            .iter()
            .map(|n| {
                all.iter()
                    .find(|o| o.name.eq_ignore_ascii_case(n))
                    .cloned()
                    .ok_or(format!("no monitor {n}"))
            })
            .collect()
    }

    fn log_for(a: &Args) -> Result<Log, String> {
        let path = a.log.clone().unwrap_or_else(|| {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            PathBuf::from(format!("spikes/shadow-copy/logs/{}-{stamp}.jsonl", a.cmd))
        });
        Log::open(&path)
    }

    #[derive(serde::Serialize)]
    struct Start<'a> {
        kind: &'static str,
        cmd: &'a str,
        outputs: &'a [OutputInfo],
    }

    pub fn run_cli() -> Result<(), String> {
        // Before any DXGI call: DuplicateOutput1 wants per-monitor v2.
        // SAFETY: plain call with a predefined context.
        if let Err(e) =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        {
            eprintln!("warning: per-monitor DPI awareness v2: {e}");
        }
        // Keep the display on and the machine out of standby while this
        // process runs, as scripts/idle-run.ps1 does; no setting changes.
        // SAFETY: plain call; the request ends with the process.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        let a = parse()?;
        let all = gpu::outputs().map_err(|e| format!("outputs: {e}"))?;
        let readers = if a.readers.is_empty() {
            vec![Reading::Shared, Reading::Own, Reading::None]
        } else {
            a.readers.clone()
        };
        match a.cmd.as_str() {
            "devices" => {
                for o in &all {
                    println!(
                        "{}: {}x{} at {},{}, {:.0}%, {} ({}), driver {}{}, {} tiles",
                        o.name,
                        o.w,
                        o.h,
                        o.x,
                        o.y,
                        o.scale * 100.0,
                        o.gpu,
                        o.vendor,
                        o.driver,
                        if o.primary { ", primary" } else { "" },
                        crate::tiles::grid(o.w, o.h, o.scale).len()
                    );
                }
                Ok(())
            }
            "fullscreen" => {
                let o = pick(&all, &a.monitors)?
                    .into_iter()
                    .next()
                    .ok_or("--monitor")?;
                let fs = FullScreen::start(&o)?;
                println!("ready");
                // Ends when the parent closes stdin, or after --seconds.
                let limit = Duration::from_secs(a.seconds.unwrap_or(600));
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
                    let _ = tx.send(());
                });
                let _ = rx.recv_timeout(limit);
                fs.finish()
            }
            cmd => {
                let log = log_for(&a)?;
                log.write(&Start {
                    kind: "start",
                    cmd,
                    outputs: &all,
                });
                println!("log: {}", log.path().display());
                let result = match cmd {
                    "reads" => reads::reads(
                        &log,
                        &pick(&all, &a.monitors)?,
                        &readers,
                        a.per_size,
                        a.cold,
                    ),
                    "scroll" => {
                        let o = pick(&all, &a.monitors)?
                            .into_iter()
                            .next()
                            .ok_or("--monitor")?;
                        reads::scroll(&log, &o, &readers, a.seconds.unwrap_or(40), &a.page)
                    }
                    "case" => devices::case(
                        &log,
                        a.case.as_deref().ok_or("which case?")?,
                        a.seconds.unwrap_or(40),
                    ),
                    "open" => {
                        for o in pick(&all, &a.monitors)? {
                            open::open(&log, &o, a.fullscreen, a.times)?;
                        }
                        Ok(())
                    }
                    "pair" => pair::pair(&log, &all, a.seconds.unwrap_or(15)),
                    "run" => run_all(&a, &log, &all, &readers),
                    _ => Err(USAGE.to_string()),
                };
                log.flush();
                result
            }
        }
    }

    /// The whole hands-off run, or with `--quick` a short check that changes
    /// nothing on screen.
    fn run_all(a: &Args, log: &Log, all: &[OutputInfo], readers: &[Reading]) -> Result<(), String> {
        let q = a.quick;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let started = std::time::Instant::now();
        let elapsed = || format!("{:.1} min", started.elapsed().as_secs_f32() / 60.0);
        let part = |p: &str| a.parts.iter().any(|x| x == p);

        println!(
            "\n## Devices and driver threads, still screen ({})",
            elapsed()
        );
        for case in devices::CASES {
            if !part("cases") || (q && case != "capture-own-reader-on-overlay") {
                continue;
            }
            let status = Command::new(&exe)
                .args([
                    "case",
                    case,
                    "--seconds",
                    if q { "5" } else { "30" },
                    "--log",
                ])
                .arg(log.path())
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                println!("  case {case} failed: {status}");
            }
        }

        println!("\n## Reads on a still screen ({})", elapsed());
        // A part that fails is reported, and the run goes on.
        let report = |what: &str, r: Result<(), String>| {
            if let Err(e) = r {
                println!("  {what} failed: {e}");
                log.write(&serde_json::json!({ "kind": "failed", "what": what, "error": e }));
            }
        };
        for o in all.iter().filter(|_| part("reads")) {
            report(
                "reads",
                reads::reads(
                    log,
                    std::slice::from_ref(o),
                    readers,
                    if q { 2 } else { 20 },
                    if q { 1 } else { 3 },
                ),
            );
        }

        if !q && part("scroll") {
            let nvidia = all
                .iter()
                .filter(|o| o.vendor == "nvidia")
                .min_by_key(|o| o.primary)
                .cloned();
            let intel = all.iter().find(|o| o.vendor == "intel").cloned();
            // The shared reader is left out: on a still screen it waits for
            // the capture thread's acquire (see the reads above).
            let scroll_readers: Vec<Reading> = readers
                .iter()
                .copied()
                .filter(|&r| r != Reading::Shared)
                .collect();
            for o in [nvidia, intel].into_iter().flatten() {
                println!("\n## Scrolling on {} ({})", o.name, elapsed());
                report(
                    "scroll",
                    reads::scroll(log, &o, &scroll_readers, 40, &a.page),
                );
            }
        }

        println!("\n## Opening a duplication ({})", elapsed());
        for o in all.iter().filter(|_| part("open")) {
            report("open", open::open(log, o, false, if q { 3 } else { 15 }));
            if !q {
                report("open full-screen", open::open(log, o, true, 15));
            }
        }
        println!("\ndone in {}", elapsed());
        Ok(())
    }
}
