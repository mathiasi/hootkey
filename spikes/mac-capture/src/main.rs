// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike L: ScreenCaptureKit for vision on the Mac (docs/plans/M3.md,
//! Part B, step 9). Run as an app of its own, which needs Screen
//! Recording; `run.sh` starts each part with `open`.
//!
//!   mac-capture check [--prompt]
//!   mac-capture rects      --out DIR --pages DIR [--each MS]
//!   mac-capture hints      --out DIR
//!   mac-capture reads      --out DIR --pages DIR [--n 20] [--res pixels,points] [--depth 8] [--only D]
//!                          [--readers held,copy,shot] [--qos default|utility|ui] [--all]
//!   mac-capture depth      --out DIR --pages DIR [--only D]
//!   mac-capture points     --out DIR --renders DIR
//!   mac-capture idle       --out DIR [--rounds 3] [--slice 60] [--res pixels]
//!   mac-capture busy       --out DIR --pages DIR [--rounds 2] [--slice 30] [--res pixels]
//!   mac-capture open       --out DIR --pages DIR [--n 10] [--res pixels]
//!   mac-capture watch      --out DIR [--seconds 300] [--each MS] [--phases open,slowed,stopped,none]
//!   mac-capture fullscreen --out DIR --pages DIR [--rounds 3] [--slice 11] [--res pixels]
//!
//! It logs counts, sizes, rects, times, statuses and executable names, as
//! lines of JSON in DIR. Pixels stay in memory, except our own fixture
//! pages' in `points`. It sends no input and changes no setting; `run.sh`
//! keeps the Mac awake with `caffeinate` while it runs. A plain grey
//! window of its own covers each display during most parts (`--no-curtain`
//! leaves it out), so that other apps' windows don't count.

use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod chrome;
#[cfg(target_os = "macos")]
mod points;
#[cfg(target_os = "macos")]
mod power;
#[cfg(target_os = "macos")]
mod procs;
#[cfg(target_os = "macos")]
mod reads;
#[cfg(target_os = "macos")]
mod rec;
#[cfg(target_os = "macos")]
mod rects;
#[cfg(target_os = "macos")]
mod sck;
#[cfg(target_os = "macos")]
mod util;
#[cfg(target_os = "macos")]
mod windows;

/// macOS's own video, the default wallpaper's: a full-screen video that
/// isn't anyone's file.
pub const GOLDEN_GATE: &str = "/System/Library/Wallpapers/.default/Golden Gate.mov";

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("mac-capture needs macOS");
    ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
const USAGE: &str = "usage: mac-capture check [--prompt]
       mac-capture rects|hints|reads|depth|points|idle|busy|open|watch|fullscreen --out DIR [options]
       (see src/main.rs)";

#[cfg(target_os = "macos")]
#[derive(Clone, Debug)]
pub struct Options {
    pub command: String,
    pub out: std::path::PathBuf,
    pub pages: std::path::PathBuf,
    pub renders: Option<std::path::PathBuf>,
    pub n: usize,
    pub res_list: Vec<sck::Res>,
    pub depth: isize,
    pub rounds: usize,
    pub slice_s: u64,
    pub seconds: u64,
    pub each_ms: u64,
    pub phases: String,
    pub only: Option<usize>,
    pub prompt: bool,
    /// Reads at points while the screen is still too.
    pub all: bool,
    /// The readers `reads` runs: held, copy, shot.
    pub readers: Vec<String>,
    /// The QoS of the thread that measures: default, utility or ui.
    pub qos: String,
    /// A plain window of ours over each display, at normal window level,
    /// so that apps animating beneath don't count: a still screen.
    pub curtain: bool,
}

#[cfg(target_os = "macos")]
pub struct Ctx {
    pub log: std::sync::Arc<util::Log>,
    pub displays: Vec<sck::Display>,
    pub opts: Options,
    pub pages: std::path::PathBuf,
    pub work: std::path::PathBuf,
}

#[cfg(target_os = "macos")]
fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        command: args.first().ok_or(USAGE)?.clone(),
        out: std::env::temp_dir().join("mac-capture"),
        pages: std::path::PathBuf::new(),
        renders: None,
        n: 20,
        res_list: vec![sck::Res::Pixels],
        depth: 8,
        rounds: 3,
        slice_s: 60,
        seconds: 300,
        each_ms: 12_000,
        phases: "open,slowed,stopped,none".into(),
        only: None,
        prompt: false,
        all: false,
        curtain: true,
        readers: vec!["held".into(), "copy".into(), "shot".into()],
        qos: "default".into(),
    };
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--prompt" => {
                o.prompt = true;
                continue;
            }
            "--all" => {
                o.all = true;
                continue;
            }
            "--no-curtain" => {
                o.curtain = false;
                continue;
            }
            _ => {}
        }
        let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
        let number = || v.parse::<u64>().map_err(|e| format!("{a}: {e}"));
        match a.as_str() {
            "--out" => o.out = v.into(),
            "--pages" => o.pages = v.into(),
            "--renders" => o.renders = Some(v.into()),
            "--n" => o.n = number()? as usize,
            "--res" => {
                o.res_list = v
                    .split(',')
                    .map(sck::Res::parse)
                    .collect::<Result<_, _>>()?
            }
            "--depth" => o.depth = number()? as isize,
            "--rounds" => o.rounds = number()? as usize,
            "--slice" => o.slice_s = number()?,
            "--seconds" => o.seconds = number()?,
            "--each" => o.each_ms = number()?,
            "--phases" => o.phases = v.clone(),
            "--only" => o.only = Some(number()? as usize),
            "--readers" => o.readers = v.split(',').map(String::from).collect(),
            "--qos" => o.qos = v.clone(),
            _ => return Err(format!("bad option {a}\n{USAGE}")),
        }
    }
    Ok(o)
}

#[cfg(target_os = "macos")]
fn dispatch(opts: Options) -> Result<(), String> {
    use std::sync::Arc;

    if opts.command == "check" {
        let allowed = sck::allowed();
        println!("screen recording allowed: {allowed}");
        if !allowed && opts.prompt {
            println!("asked: {}", sck::ask());
        }
        if allowed {
            let content = sck::content()?;
            for d in sck::displays(&content) {
                println!("{}", d.json());
            }
        }
        return Ok(());
    }
    if !sck::allowed() {
        return Err("no Screen Recording for this app; run `mac-capture check --prompt`".into());
    }
    let qos_set = match opts.qos.as_str() {
        "ui" => Some(procs::set_qos(procs::QOS_USER_INTERACTIVE)),
        "utility" => Some(procs::set_qos(procs::QOS_UTILITY)),
        _ => None,
    };
    let log = Arc::new(util::Log::new(&opts.out, &opts.command)?);
    let content = sck::content()?;
    let displays = sck::displays(&content);
    log.rec(
        "start",
        serde_json::json!({
            "command": opts.command, "displays": displays.iter().map(sck::Display::json).collect::<Vec<_>>(),
            "res": opts.res_list.iter().map(|r| r.name()).collect::<Vec<_>>(), "depth": opts.depth,
            "n": opts.n, "rounds": opts.rounds, "slice_s": opts.slice_s,
            "curtain": opts.curtain, "readers": opts.readers, "qos": opts.qos, "qos_set": qos_set,
        }),
    );
    let work = opts.out.join("work");
    let ctx = Ctx {
        log,
        displays,
        pages: opts.pages.clone(),
        work,
        opts,
    };
    let curtain = ctx.opts.curtain
        && matches!(
            ctx.opts.command.as_str(),
            "rects" | "hints" | "reads" | "depth" | "open" | "idle" | "busy"
        );
    if curtain {
        windows::curtain(&ctx.displays)?;
        util::sleep_ms(1500);
    }
    let result = match ctx.opts.command.as_str() {
        "rects" => rects::rects(&ctx),
        "hints" => rects::hints(&ctx),
        "reads" => reads::reads(&ctx),
        "depth" => reads::depth(&ctx),
        "points" => points::points(&ctx),
        "idle" => power::idle(&ctx),
        "busy" => power::busy(&ctx),
        "open" => power::open(&ctx),
        "watch" => power::watch(&ctx),
        "fullscreen" => power::fullscreen(&ctx),
        _ => Err(USAGE.into()),
    };
    if let Err(e) = &result {
        ctx.log.rec("error", serde_json::json!({ "error": e }));
    }
    if curtain {
        let _ = windows::hide_images();
    }
    ctx.log.flush();
    let _ = std::fs::remove_dir_all(&ctx.work);
    result
}

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse(&args) {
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
    // The measures run beside the main run loop, which AppKit needs.
    std::thread::spawn(move || {
        let code = match dispatch(opts) {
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
