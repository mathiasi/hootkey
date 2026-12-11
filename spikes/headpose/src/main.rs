// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike N: faces, landmarks and pose (docs/plans/M4.md, step 2). Run from
//! the repository's root on Windows:
//!
//!   headpose models
//!   headpose live [--seconds 30] [--no-preview]
//!   headpose pass [--settle-ms 1500] [--sample-ms 3000] [--postures sit,back,in] [--preview]
//!   headpose trial --what hand|second [--dot-ms 3000] [--rounds 2] [--preview]
//!   headpose analyse FILE..
//!
//! Common options: [--cands yunet640,yunet320,mediapipe,qualcomm,pair,pair-track]
//! [--models DIR] [--ort DLL] [--device C920] [--fps 10] [--hfov 60]
//! [--log-dir spikes/headpose/logs] [--setup JSON].
//!
//! `models` loads every model, prints its inputs and outputs, and runs the
//! MediaPipe pair on a fixed synthetic pattern. It prints each output's
//! first values and sum, to compare by hand with the TFLite originals'; it
//! doesn't compare them itself. It opens no camera.
//!
//! Frames stay in memory. The preview window shows the camera's image with
//! the landmarks; its pixels are never saved. The logs, in
//! `spikes/headpose/logs/` (git-ignored), hold numbers only.

#![allow(dead_code)]

mod analyse;
mod cand;
mod classify;
mod convert;
mod det;
mod euro;
mod img;
mod pnp;

#[cfg(windows)]
mod cam;
#[cfg(windows)]
mod cycles;
#[cfg(windows)]
mod mf;
#[cfg(windows)]
mod mp;
#[cfg(windows)]
mod onnx;
#[cfg(windows)]
mod pair;
#[cfg(windows)]
mod qc;
#[cfg(windows)]
mod run;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod yunet;

use std::collections::HashMap;
use std::process::ExitCode;

struct Args {
    cmd: String,
    flags: HashMap<String, String>,
    files: Vec<String>,
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let cmd = it
        .next()
        .ok_or("usage: headpose models|live|pass|trial|analyse ..")?;
    let mut flags = HashMap::new();
    let mut files = Vec::new();
    let mut rest: Vec<String> = it.collect();
    rest.reverse();
    while let Some(a) = rest.pop() {
        if let Some(k) = a.strip_prefix("--") {
            if k.starts_with("no-") || k == "preview" {
                flags.insert(k.to_string(), "1".into());
            } else {
                let v = rest.pop().ok_or(format!("--{k} needs a value"))?;
                flags.insert(k.to_string(), v);
            }
        } else {
            files.push(a);
        }
    }
    Ok(Args { cmd, flags, files })
}

/// Rejects an option the command doesn't take, such as a misspelt
/// `--no-preveiw`, before anything opens.
fn check_flags(a: &Args) -> Result<(), String> {
    const COMMON: [&str; 8] = [
        "cands", "models", "ort", "device", "fps", "hfov", "log-dir", "setup",
    ];
    let own: &[&str] = match a.cmd.as_str() {
        "analyse" => &[],
        "models" => &["cands", "models", "ort"],
        "bench" => &["cands", "models", "ort", "runs"],
        "live" => &["seconds", "no-preview"],
        "pass" => &["settle-ms", "sample-ms", "postures", "preview"],
        "trial" => &["what", "dot-ms", "rounds", "preview"],
        _ => return Ok(()),
    };
    let common = matches!(a.cmd.as_str(), "live" | "pass" | "trial");
    for k in a.flags.keys() {
        if !own.contains(&k.as_str()) && !(common && COMMON.contains(&k.as_str())) {
            return Err(format!("{}: unknown option --{k}", a.cmd));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse().and_then(|a| {
        check_flags(&a)?;
        go(a)
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn go(a: Args) -> Result<(), String> {
    match a.cmd.as_str() {
        "analyse" => analyse::main(&a.files, &a.flags),
        _ => Err("only `analyse` runs off Windows".into()),
    }
}

#[cfg(windows)]
fn go(a: Args) -> Result<(), String> {
    use std::path::PathBuf;

    if a.cmd == "analyse" {
        return analyse::main(&a.files, &a.flags);
    }
    let base = std::env::var("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("hootkey-spike-n"))
        .unwrap_or_default();
    let get = |k: &str| a.flags.get(k).cloned();
    let models = get("models").map_or(base.join("models"), PathBuf::from);
    let dll = get("ort").map_or(base.join("ort").join("onnxruntime.dll"), PathBuf::from);
    // Each number is checked before the camera opens: finite, and in a range
    // the run can use.
    let num = |k: &str, d: f64| -> Result<f64, String> {
        let (lo, hi) = match k {
            "fps" => (1.0, 60.0),
            "hfov" => (20.0, 160.0),
            "seconds" => (0.1, 3600.0),
            "settle-ms" => (0.0, 60_000.0),
            // At least 1 ms, or no frame is ever sampled.
            "sample-ms" => (1.0, 60_000.0),
            // The analyser takes a trial's first 1.5 s as settling.
            "dot-ms" => (1600.0, 60_000.0),
            "rounds" => (1.0, 100.0),
            "runs" => (1.0, 100_000.0),
            _ => (f64::MIN, f64::MAX),
        };
        let v: f64 = get(k).map_or(Ok(d), |v| {
            v.parse().map_err(|_| format!("--{k}: not a number"))
        })?;
        if !v.is_finite() || v < lo || v > hi {
            return Err(format!("--{k}: {v} is outside {lo}..={hi}"));
        }
        Ok(v)
    };
    ui::dpi_aware();
    let hz = cycles::core_hz();
    onnx::init(&dll, hz)?;
    let names: Vec<String> = get("cands")
        .unwrap_or_else(|| "yunet640,yunet320,mediapipe,qualcomm".into())
        .split(',')
        .map(str::to_string)
        .collect();
    // Each candidate once: the log keys its results by name.
    for (i, n) in names.iter().enumerate() {
        if names[..i].contains(n) {
            return Err(format!("--cands: {n} is named twice"));
        }
    }
    let mut cands: Vec<Box<dyn cand::Candidate>> = Vec::new();
    let mut described = Vec::new();
    for n in &names {
        match n.as_str() {
            "yunet640" | "yunet320" => {
                let (name, k) = if n == "yunet640" {
                    ("yunet640", 1.0)
                } else {
                    ("yunet320", 0.5)
                };
                let y = yunet::YuNet::load(&models, name, k)?;
                described.push(y.describe());
                cands.push(Box::new(y));
            }
            "mediapipe" => {
                let m = mp::Mp::load(&models)?;
                described.push(m.describe());
                cands.push(Box::new(m));
            }
            "qualcomm" => {
                let q = qc::Qc::load(&models)?;
                described.push(q.describe());
                cands.push(Box::new(q));
            }
            "pair" | "pair-track" => {
                // YuNet 320 finds the face; the 3DMM fits it. "pair-track"
                // runs YuNet only every 10th frame, or when the face is lost.
                let every = if n == "pair" { 1 } else { 10 };
                let name = if n == "pair" { "pair" } else { "pair-track" };
                let p = pair::Pair::load(&models, name, every)?;
                described.push(p.describe());
                cands.push(Box::new(p));
            }
            other => return Err(format!("unknown candidate {other}")),
        }
    }
    if a.cmd == "models" {
        for d in &described {
            println!("{d}");
        }
        return parity(&models);
    }
    if a.cmd == "bench" {
        return bench(&models, num("runs", 200.0)? as usize);
    }
    let setup = match get("setup") {
        Some(s) => serde_json::from_str(&s).map_err(|e| format!("--setup: {e}"))?,
        None => serde_json::Value::Null,
    };
    let o = run::Opts {
        device: get("device").unwrap_or_else(|| "C920".into()),
        fps: num("fps", 10.0)? as u32,
        cands: names,
        models,
        preview: match a.cmd.as_str() {
            "live" => !a.flags.contains_key("no-preview"),
            _ => a.flags.contains_key("preview"),
        },
        hfov: num("hfov", 60.0)?,
        hz,
        log_dir: get("log-dir").map_or(PathBuf::from("spikes/headpose/logs"), PathBuf::from),
        setup,
    };
    let path = match a.cmd.as_str() {
        "live" => run::live(&o, cands, num("seconds", 30.0)?)?,
        "pass" => {
            let postures: Vec<usize> = get("postures")
                .unwrap_or_else(|| "sit,back,in".into())
                .split(',')
                .map(|p| {
                    run::POSTURES
                        .iter()
                        .position(|q| q.0 == p)
                        .ok_or(format!("unknown posture {p}"))
                })
                .collect::<Result<_, _>>()?;
            run::pass(
                &o,
                cands,
                num("settle-ms", 1500.0)? as u64,
                num("sample-ms", 3000.0)? as u64,
                &postures,
            )?
        }
        "trial" => {
            let what = get("what").unwrap_or_else(|| "hand".into());
            let say = match what.as_str() {
                "hand" => "Rest one hand over your mouth and chin, as if thinking.",
                "second" => {
                    "Hold the second face in view: someone beside you, or a photo of a face."
                }
                _ => return Err("--what: hand or second".into()),
            };
            run::trial(
                &o,
                cands,
                &what,
                say,
                num("dot-ms", 3000.0)? as u64,
                num("rounds", 2.0)? as usize,
            )?
        }
        other => return Err(format!("unknown command {other}")),
    };
    println!("{}", path.display());
    Ok(())
}

/// The MediaPipe pair on the pattern the TFLite check used: value
/// ((7x + 13y + 31c) mod 256) / 255, then each model's scaling.
#[cfg(windows)]
fn parity(models: &std::path::Path) -> Result<(), String> {
    let pattern = |h: usize, lo: f32, hi: f32| -> Vec<f32> {
        let mut v = Vec::with_capacity(h * h * 3);
        for y in 0..h {
            for x in 0..h {
                for c in 0..3 {
                    let p = ((x * 7 + y * 13 + c * 31) % 256) as f32 / 255.0;
                    v.push(lo + p * (hi - lo));
                }
            }
        }
        v
    };
    if !models.join("face_detector.onnx").exists() {
        return Ok(());
    }
    let mut t = Vec::new();
    for (file, h, lo, hi) in [
        ("face_detector.onnx", 128usize, -1.0f32, 1.0f32),
        ("face_landmarks_detector.onnx", 256, 0.0, 1.0),
    ] {
        let mut net = onnx::Net::load(&models.join(file), "parity")?;
        let outs = net.run(&[1, h as i64, h as i64, 3], &pattern(h, lo, hi), &mut t)?;
        for o in outs {
            let first: Vec<f32> = o
                .data
                .iter()
                .take(6)
                .map(|v| (v * 1e4).round() / 1e4)
                .collect();
            let sum: f64 = o.data.iter().map(|v| f64::from(*v)).sum();
            println!(
                "{file} {} {:?} first {first:?} sum {sum:.3}",
                o.name, o.shape
            );
        }
    }
    Ok(())
}

/// Each model's time on a synthetic frame, one thread each: `runs` runs
/// after 10 to warm up. The second stages run on a fixed face-sized box,
/// as they would with a face in view. No camera.
#[cfg(windows)]
fn bench(models: &std::path::Path, runs: usize) -> Result<(), String> {
    use crate::cand::Timing;
    use crate::img::{Pyramid, Rgb};

    let mut px = Vec::with_capacity(640 * 480 * 3);
    for y in 0..480usize {
        for x in 0..640usize {
            for c in 0..3usize {
                px.push(((x * 7 + y * 13 + c * 31) % 256) as u8);
            }
        }
    }
    let mut pyr = Pyramid {
        levels: vec![Rgb { w: 640, h: 480, px }],
    };
    pyr.build(3);
    let mut y640 = yunet::YuNet::load(models, "yunet640", 1.0)?;
    let mut y320 = yunet::YuNet::load(models, "yunet320", 0.5)?;
    let mut m = mp::Mp::load(models)?;
    let mut q = qc::Qc::load(models)?;
    let mut all: HashMap<&'static str, Vec<Timing>> = HashMap::new();
    for i in 0..runs + 10 {
        let mut t = Vec::new();
        y640.detect(&pyr, &mut t)?;
        y320.detect(&pyr, &mut t)?;
        m.detect(&pyr, &mut t)?;
        m.landmarks(&pyr, [320.0, 220.0], 300.0, 0.05, &mut t)?;
        q.detect(&pyr, &mut t)?;
        q.fm.landmarks(&pyr, [220.0, 120.0, 200.0, 220.0], &mut t)?;
        if i >= 10 {
            for x in t {
                all.entry(x.model).or_default().push(x);
            }
        }
    }
    let mut names: Vec<_> = all.keys().copied().collect();
    names.sort_unstable();
    for n in names {
        let v = &all[n];
        let q = |f: fn(&Timing) -> f64, p: f64| {
            let mut s: Vec<f64> = v.iter().map(f).collect();
            s.sort_by(f64::total_cmp);
            s[((s.len() - 1) as f64 * p).round() as usize]
        };
        println!(
            "{n:12} n {:4}  wall p50 {:6.2} p95 {:6.2} ms  cpu p50 {:6.2} p95 {:6.2} ms",
            v.len(),
            q(|t| t.ms, 0.5),
            q(|t| t.ms, 0.95),
            q(|t| t.cpu_ms, 0.5),
            q(|t| t.cpu_ms, 0.95)
        );
    }
    Ok(())
}
