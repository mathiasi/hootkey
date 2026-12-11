// SPDX-License-Identifier: GPL-3.0-or-later
//! The analysis of the passes' and trials' logs, printed as Markdown
//! tables. Platform-free: it reads numbers only.
//!
//! - **Sources:** each candidate's pose from our PnP, and Qualcomm's 3DMM's
//!   own angles as one more ("qualcomm-3dmm").
//! - **Features:** yaw and pitch; yaw, pitch and the head's x and y; or
//!   where the nose's line meets the camera's plane ("hit").
//! - **Frames used:** a dot's sample window, after its settle time. A
//!   frame counts as a face when the candidate found one, the landmarks
//!   passed the plausibility check, and the pose solved.
//! - **Calibration** uses the centre and both side edges of each monitor,
//!   as M4's calibration will. The test uses all five points.
//! - **Runs:** only complete runs (an end line saying so) are compared or
//!   calibrated on; others are reported for diagnosis. Runs are compared
//!   only when Windows gave the same monitors in the same places.
//! - **Delay:** frames at 10 fps, or every other one for 5 fps (a replay of
//!   the 10 fps run, not a capture at 5 fps), through a One Euro filter and
//!   the classifier with hysteresis. The estimate is settled when it is the
//!   dot's monitor and stays so until the dot moves. It is timed from the
//!   dot's logged time, and from the head starting to turn: the first frame
//!   at 10 fps whose raw yaw is 5° or more from where it was before the dot
//!   moved. The dot's time is when it was sent to its window in the spike's
//!   runs, and when DwmFlush returned after its paint in later logs; neither
//!   is when the panel lit, which wasn't measured.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::classify::{Model, Sticky};
use crate::euro::{OneEuro, Params};

#[derive(Clone, Debug)]
struct Pose {
    yaw: f64,
    pitch: f64,
    t: [f64; 3],
    hit: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Default)]
struct Cand {
    ok: bool,
    pl: bool,
    /// Faces the detector found; None on a frame where it didn't run.
    nf: Option<u32>,
    pose: Option<Pose>,
    dp: Option<[f64; 3]>,
    /// (model, wall ms, cpu ms)
    tm: Vec<(String, f64, f64)>,
    /// PnP's wall time, ms.
    pnp_ms: f64,
    /// PnP's thread cycles, ms; None in logs from before they were logged.
    pnp_cpu: Option<f64>,
    /// The box followed the last frame's landmarks.
    tr: bool,
    /// On a detector frame after following: the followed box's overlap
    /// with the detector's.
    ti: Option<f64>,
    /// The eyes' spacing across, over the box's width; and up and down,
    /// over the spacing across: what the plausibility check reads.
    eyes: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
struct Frame {
    t: i64,
    seq: u64,
    /// The frame's conversion to RGB and the pyramid, ms.
    conv_ms: f64,
    c: HashMap<String, Cand>,
}

#[derive(Clone, Debug)]
struct Step {
    t: i64,
    posture: String,
    mon: usize,
    pt: String,
    /// When its window ends: the settle and sample time after `t`, or
    /// earlier if the run moved on or stopped first.
    end: i64,
    /// Whether the window ran its full length.
    full: bool,
}

struct Log {
    name: String,
    kind: String,
    n_mon: usize,
    /// Each monitor's name and rectangle, as Windows gave them.
    mons: Vec<(String, [i64; 4])>,
    /// From the end line; None if there is none.
    complete: Option<bool>,
    /// Whether the preview was on; None in logs from before it was logged.
    preview: Option<bool>,
    /// The frame rate the camera agreed to.
    cam_fps: Option<f64>,
    setup_run: Option<String>,
    /// Times the run stopped showing dots: posture ends and the end line.
    bounds: Vec<i64>,
    settle_us: i64,
    sample_us: i64,
    steps: Vec<Step>,
    frames: Vec<Frame>,
    cands: Vec<String>,
    /// Each candidate's image-left and image-right eye in its points.
    eyes: HashMap<String, (usize, usize)>,
    fps: f64,
    /// From the end line: the whole process's share of a core, and seconds.
    core_pct: Option<f64>,
    secs: f64,
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn load(path: &str) -> Result<Log, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut log = Log {
        name: path.to_string(),
        kind: String::new(),
        n_mon: 0,
        mons: Vec::new(),
        complete: None,
        preview: None,
        cam_fps: None,
        setup_run: None,
        bounds: Vec::new(),
        settle_us: 0,
        sample_us: 3_000_000,
        steps: Vec::new(),
        frames: Vec::new(),
        cands: Vec::new(),
        eyes: HashMap::new(),
        fps: 0.0,
        core_pct: None,
        secs: 0.0,
    };
    for line in text.lines() {
        let v: Value = serde_json::from_str(line).map_err(|e| format!("{path}: {e}"))?;
        match v["k"].as_str() {
            Some("head") => {
                log.kind = v["kind"].as_str().unwrap_or("").to_string();
                log.n_mon = v["monitors"].as_array().map_or(0, Vec::len);
                log.mons = v["monitors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|m| {
                        let r = |i: usize| m["rect"][i].as_i64().unwrap_or(0);
                        (
                            m["name"].as_str().unwrap_or("").to_string(),
                            [r(0), r(1), r(2), r(3)],
                        )
                    })
                    .collect();
                log.preview = v["preview"].as_bool();
                log.setup_run = v["setup"]["run"].as_str().map(str::to_string);
                log.cands = v["cands"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| c["n"].as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                log.fps = f(&v["fps"]);
                for c in v["cands"].as_array().into_iter().flatten() {
                    if let (Some(n), Some(a), Some(b)) = (
                        c["n"].as_str(),
                        c["eyes"][0].as_u64(),
                        c["eyes"][1].as_u64(),
                    ) {
                        log.eyes.insert(n.to_string(), (a as usize, b as usize));
                    }
                }
                let x = &v["extra"];
                if let Some(s) = x["settle_ms"].as_i64() {
                    log.settle_us = s * 1000;
                }
                if let Some(s) = x["sample_ms"].as_i64() {
                    log.sample_us = s * 1000;
                }
                if let Some(s) = x["dot_ms"].as_i64() {
                    // Trials: the first 1.5 s settle, the rest is sampled.
                    log.settle_us = 1_500_000;
                    log.sample_us = s * 1000 - 1_500_000;
                }
            }
            Some("step") => log.steps.push(Step {
                t: v["t"].as_i64().unwrap_or(0),
                posture: v["posture"].as_str().unwrap_or("").to_string(),
                mon: v["mon"].as_u64().unwrap_or(0) as usize,
                pt: v["pt"].as_str().unwrap_or("").to_string(),
                end: 0,
                full: false,
            }),
            Some("camera") => {
                let fm = &v["format"];
                if let (Some(n), Some(d)) = (fm["fps_num"].as_f64(), fm["fps_den"].as_f64()) {
                    log.cam_fps = (d > 0.0).then_some(n / d);
                }
            }
            Some("posture-end") | Some("dots-end") => {
                log.bounds.push(v["t"].as_i64().unwrap_or(0));
            }
            Some("end") => {
                log.bounds.push(v["t"].as_i64().unwrap_or(0));
                log.complete = v["complete"].as_bool();
                log.core_pct = v["summary"]["process_core_pct"].as_f64();
                log.secs = f(&v["summary"]["secs"]);
            }
            Some("f") => {
                let mut c = HashMap::new();
                for x in v["c"].as_array().into_iter().flatten() {
                    let name = x["n"].as_str().unwrap_or("");
                    let eyes = log.eyes.get(name).and_then(|&(a, b)| {
                        let l = x["l"].as_array()?;
                        let (p, q) = (l.get(a)?, l.get(b)?);
                        let dx = f(&q[0]) - f(&p[0]);
                        let dy = (f(&q[1]) - f(&p[1])).abs();
                        Some((dx, dy / dx.max(1e-6)))
                    });
                    let pose = x.get("pose").map(|p| Pose {
                        yaw: f(&p["yaw"]),
                        pitch: f(&p["pitch"]),
                        t: [f(&p["t"][0]), f(&p["t"][1]), f(&p["t"][2])],
                        hit: p["hit"].as_array().map(|h| [f(&h[0]), f(&h[1])]),
                    });
                    c.insert(
                        x["n"].as_str().unwrap_or("").to_string(),
                        Cand {
                            ok: x["ok"].as_bool().unwrap_or(false),
                            pl: x["pl"].as_bool().unwrap_or(false),
                            // The detector's count of faces. Unmeasured on a
                            // frame that failed, and on a followed frame with
                            // only the landmark model's time, which ran no
                            // detector (older logs say 1 there). A frame
                            // with no face doesn't log it: 0.
                            nf: if x.get("err").is_some()
                                || (x["tr"].as_bool() == Some(true)
                                    && x["tm"].as_array().is_some_and(|a| a.len() < 2))
                            {
                                None
                            } else {
                                Some(x["nf"].as_u64().unwrap_or(0) as u32)
                            },
                            pose,
                            dp: x["dp"].as_array().map(|d| [f(&d[0]), f(&d[1]), f(&d[2])]),
                            tm: x["tm"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|t| {
                                    (t[0].as_str().unwrap_or("").to_string(), f(&t[1]), f(&t[2]))
                                })
                                .collect(),
                            pnp_ms: x["pnp_ms"].as_f64().unwrap_or(0.0),
                            pnp_cpu: x["pnp_cpu"].as_f64(),
                            tr: x["tr"].as_bool().unwrap_or(false),
                            ti: x["ti"].as_f64(),
                            eyes,
                        },
                    );
                }
                log.frames.push(Frame {
                    t: v["t"].as_i64().unwrap_or(0),
                    seq: v["seq"].as_u64().unwrap_or(0),
                    conv_ms: v["rgb_ms"].as_f64().unwrap_or(0.0)
                        + v["pyr_ms"].as_f64().unwrap_or(0.0),
                    c,
                });
            }
            _ => {}
        }
    }
    // Each dot's window ends at its full length, or when the next dot, a
    // posture's end or the run's end came first.
    let nominal = log.settle_us + log.sample_us;
    let starts: Vec<i64> = log.steps.iter().map(|s| s.t).collect();
    for (i, s) in log.steps.iter_mut().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(i64::MAX);
        let bound = log
            .bounds
            .iter()
            .copied()
            .filter(|&b| b > s.t)
            .min()
            .unwrap_or(i64::MAX);
        let cut = next.min(bound);
        s.end = (s.t + nominal).min(cut);
        s.full = cut >= s.t + nominal;
    }
    Ok(log)
}

impl Log {
    fn complete(&self) -> bool {
        self.complete == Some(true)
    }

    /// Whether `other`'s monitor numbers mean the same monitors as this log's.
    fn same_monitors(&self, other: &Log) -> bool {
        self.mons == other.mons
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Feat {
    Angles,
    AnglesPos,
    Hit,
}

impl Feat {
    const ALL: [Feat; 3] = [Feat::Angles, Feat::AnglesPos, Feat::Hit];

    fn name(self) -> &'static str {
        match self {
            Feat::Angles => "yaw, pitch",
            Feat::AnglesPos => "yaw, pitch, x, y",
            Feat::Hit => "hit",
        }
    }

    /// The floors, as standard deviations: GazeSwitch's 1° and 5° for the
    /// angles, 10 mm for position, and for the hit the angles' floors at
    /// 650 mm: 11 mm and 57 mm.
    fn floors(self) -> &'static [f64] {
        match self {
            Feat::Angles => &[1.0, 5.0],
            Feat::AnglesPos => &[1.0, 5.0, 10.0, 10.0],
            Feat::Hit => &[11.0, 57.0],
        }
    }

    /// The One Euro filter's beta per feature: per degree, or per mm.
    fn betas(self) -> &'static [f64] {
        match self {
            Feat::Angles => &[0.3, 0.3],
            Feat::AnglesPos => &[0.3, 0.3, 0.03, 0.03],
            Feat::Hit => &[0.03, 0.03],
        }
    }
}

/// A pose source's features for a frame, if it has a usable face and every
/// value is a number (a `null` in the log reads as NaN).
fn features(src: &str, fr: &Frame, feat: Feat) -> Option<Vec<f64>> {
    raw_features(src, fr, feat).filter(|v| v.iter().all(|x| x.is_finite()))
}

fn raw_features(src: &str, fr: &Frame, feat: Feat) -> Option<Vec<f64>> {
    let (cand, direct) = match src.strip_suffix("-3dmm") {
        Some(c) => (c, true),
        None => (src, false),
    };
    let c = fr.c.get(cand)?;
    if !(c.ok && c.pl) {
        return None;
    }
    if direct {
        let d = c.dp?;
        return match feat {
            Feat::Angles => Some(vec![d[1], d[0]]),
            _ => None,
        };
    }
    let p = c.pose.as_ref()?;
    match feat {
        Feat::Angles => Some(vec![p.yaw, p.pitch]),
        Feat::AnglesPos => Some(vec![p.yaw, p.pitch, p.t[0], p.t[1]]),
        Feat::Hit => p.hit.map(|h| vec![h[0], h[1]]),
    }
}

/// The candidates whose landmark model gives its own angles too.
const DIRECT: [&str; 3] = ["qualcomm", "pair", "pair-track"];

fn sources(log: &Log) -> Vec<String> {
    let mut v = log.cands.clone();
    for c in &log.cands {
        if DIRECT.contains(&c.as_str()) {
            v.push(format!("{c}-3dmm"));
        }
    }
    v
}

/// The step a time falls in, and whether it is in the sample window.
fn step_at(log: &Log, t: i64) -> Option<(usize, bool)> {
    let i = log.steps.partition_point(|s| s.t <= t).checked_sub(1)?;
    let s = &log.steps[i];
    if t >= s.end {
        return None;
    }
    Some((i, t >= s.t + log.settle_us))
}

struct Sample<'a> {
    step: &'a Step,
    frame: &'a Frame,
}

fn samples(log: &Log) -> Vec<Sample<'_>> {
    log.frames
        .iter()
        .filter_map(|fr| {
            let (i, in_sample) = step_at(log, fr.t)?;
            in_sample.then(|| Sample {
                step: &log.steps[i],
                frame: fr,
            })
        })
        .collect()
}

const CALIB_POINTS: [&str; 3] = ["centre", "left", "right"];

fn pct(n: usize, d: usize) -> String {
    if d == 0 {
        "–".into()
    } else {
        format!("{:.1}", 100.0 * n as f64 / d as f64)
    }
}

fn quantile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}

/// Neighbours: monitors next to each other in Windows' arrangement, which
/// matches the desk here (left to right).
fn neighbours(n: usize) -> Vec<(u32, u32)> {
    (1..n as u32).map(|i| (i - 1, i)).collect()
}

fn fit(set: &[&Sample], src: &str, feat: Feat, postures: &[&str]) -> Option<Model> {
    let data: Vec<(u32, Vec<f64>)> = set
        .iter()
        .filter(|s| {
            postures.contains(&s.step.posture.as_str())
                && CALIB_POINTS.contains(&s.step.pt.as_str())
        })
        .filter_map(|s| Some((s.step.mon as u32, features(src, s.frame, feat)?)))
        .collect();
    Model::fit(&data, feat.floors())
}

/// Share right of the test frames that have a face, and how many.
fn score(
    model: &Model,
    set: &[&Sample],
    src: &str,
    feat: Feat,
    postures: &[&str],
) -> (usize, usize) {
    let mut right = 0;
    let mut n = 0;
    for s in set
        .iter()
        .filter(|s| postures.contains(&s.step.posture.as_str()))
    {
        if let Some(x) = features(src, s.frame, feat) {
            n += 1;
            if model.nearest(&x) == Some(s.step.mon as u32) {
                right += 1;
            }
        }
    }
    (right, n)
}

pub fn main(files: &[String], _flags: &HashMap<String, String>) -> Result<(), String> {
    let logs: Vec<Log> = files.iter().map(|p| load(p)).collect::<Result<_, _>>()?;
    let passes: Vec<&Log> = logs.iter().filter(|l| l.kind == "pass").collect();
    let trials: Vec<&Log> = logs.iter().filter(|l| l.kind == "trial").collect();
    let lives: Vec<&Log> = logs.iter().filter(|l| l.kind == "live").collect();
    for log in &passes {
        report_pass(log);
    }
    // Only complete passes are compared or used to calibrate others.
    let whole: Vec<&Log> = passes.iter().copied().filter(|l| l.complete()).collect();
    if whole.len() > 1 {
        across(&whole);
    }
    for t in &trials {
        report_trial(t, whole.first().copied());
    }
    if !lives.is_empty() {
        report_live(&lives);
    }
    Ok(())
}

fn report_pass(log: &Log) {
    let all = samples(log);
    let set: Vec<&Sample> = all.iter().collect();
    let srcs = sources(log);
    let postures: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for s in &log.steps {
            if !v.contains(&s.posture) {
                v.push(s.posture.clone());
            }
        }
        v
    };
    println!("\n# {}\n", log.name);
    incomplete_note(log);
    println!(
        "{} frames, {} steps, {} sample frames. Monitors 0 to {}, left to right.\n",
        log.frames.len(),
        log.steps.len(),
        set.len(),
        log.n_mon.saturating_sub(1)
    );

    println!("## Faces found, % of sample frames (found / plausible and posed)\n");
    let mut head = "| Candidate | Posture |".to_string();
    for m in 0..log.n_mon {
        head += &format!(" Monitor {m} |");
    }
    println!("{head}");
    println!("|{}", " --- |".repeat(2 + log.n_mon));
    for c in &log.cands {
        for p in &postures {
            let mut row = format!("| {c} | {p} |");
            for m in 0..log.n_mon {
                let fs: Vec<&&Sample> = set
                    .iter()
                    .filter(|s| &s.step.posture == p && s.step.mon == m)
                    .collect();
                let found = fs
                    .iter()
                    .filter(|s| s.frame.c.get(c).is_some_and(|x| x.ok))
                    .count();
                let good = fs
                    .iter()
                    .filter(|s| features(c, s.frame, Feat::Angles).is_some())
                    .count();
                row += &format!(
                    " {} / {} (n {}) |",
                    pct(found, fs.len()),
                    pct(good, fs.len()),
                    fs.len()
                );
            }
            println!("{row}");
        }
    }

    println!("\n## Second faces: sample frames where the detector found more than one\n");
    println!(
        "Out of the sample frames on which the detector ran, with or without a face; a followed frame ran none.\n"
    );
    for c in &log.cands {
        let ran: Vec<u32> = set
            .iter()
            .filter_map(|s| s.frame.c.get(c).and_then(|x| x.nf))
            .collect();
        let n = ran.iter().filter(|&&k| k > 1).count();
        println!(
            "- {c}: {n} of {} (of {} sample frames)",
            ran.len(),
            set.len()
        );
    }

    let pr: Vec<&str> = postures.iter().map(String::as_str).collect();
    println!("\n## Separation of neighbouring monitors, Mahalanobis, the smallest pair\n");
    println!(
        "Calibrated on centre, left and right edge points, all postures; and as you sit only.\n"
    );
    println!("| Source | Features | All postures | Sit only |");
    println!("| --- | --- | --- | --- |");
    for src in &srcs {
        for feat in Feat::ALL {
            if src.ends_with("-3dmm") && feat != Feat::Angles {
                continue;
            }
            let sep = |ps: &[&str]| {
                fit(&set, src, feat, ps).map_or("–".to_string(), |m| {
                    let v: Vec<(String, f64)> = neighbours(log.n_mon)
                        .iter()
                        .filter_map(|&(a, b)| Some((format!("{a}–{b}"), m.separation(a, b)?)))
                        .collect();
                    v.iter()
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map_or("–".into(), |(k, d)| format!("{d:.2} ({k})"))
                })
            };
            println!(
                "| {src} | {} | {} | {} |",
                feat.name(),
                sep(&pr),
                sep(&["sit"])
            );
        }
    }

    println!("\n## On the right monitor, % of test frames with a face\n");
    println!(
        "Left out: calibrated on the other two postures, tested on all five points of the one left out. Sit only: calibrated as you sit, tested on leaning back and in.\n"
    );
    let mut head = "| Source | Features |".to_string();
    for p in &postures {
        head += &format!(" {p} left out |");
    }
    head += " Mean left out | Sit only → back, in |";
    println!("{head}");
    println!("|{}", " --- |".repeat(4 + postures.len()));
    for src in &srcs {
        for feat in Feat::ALL {
            if src.ends_with("-3dmm") && feat != Feat::Angles {
                continue;
            }
            let mut row = format!("| {src} | {} |", feat.name());
            let mut shares = Vec::new();
            for p in &postures {
                let train: Vec<&str> = pr.iter().copied().filter(|q| q != p).collect();
                match fit(&set, src, feat, &train) {
                    Some(m) => {
                        let (r, n) = score(&m, &set, src, feat, &[p.as_str()]);
                        // A posture with no test frames has no share; one
                        // with frames all wrong has 0.
                        if n > 0 {
                            shares.push(100.0 * r as f64 / n as f64);
                        }
                        row += &format!(" {} (n {n}) |", pct(r, n));
                    }
                    None => row += " – |",
                }
            }
            if shares.is_empty() {
                row += " – |";
            } else {
                let mean = shares.iter().sum::<f64>() / shares.len() as f64;
                row += &format!(" {mean:.1} |");
            }
            match fit(&set, src, feat, &["sit"]) {
                Some(m) => {
                    let (r, n) = score(&m, &set, src, feat, &["back", "in"]);
                    row += &format!(" {} (n {n}) |", pct(r, n));
                }
                None => row += " – |",
            }
            println!("{row}");
        }
    }

    println!("\n## Where the misses go: sit only → back, in, yaw and pitch, by the dot's point\n");
    for src in &srcs {
        let Some(m) = fit(&set, src, Feat::Angles, &["sit"]) else {
            continue;
        };
        let mut row = format!("- {src}:");
        for pt in ["centre", "left", "right", "top", "bottom"] {
            let mut r = 0;
            let mut n = 0;
            for s in set
                .iter()
                .filter(|s| s.step.posture != "sit" && s.step.pt == pt)
            {
                if let Some(x) = features(src, s.frame, Feat::Angles) {
                    n += 1;
                    if m.nearest(&x) == Some(s.step.mon as u32) {
                        r += 1;
                    }
                }
            }
            row += &format!(" {pt} {}%,", pct(r, n));
        }
        println!("{}", row.trim_end_matches(','));
    }

    println!(
        "\n## Steadiness: the yaw's spread within one dot's sample window, degrees, median over windows\n"
    );
    for src in &srcs {
        let mut sds = Vec::new();
        for (i, _) in log.steps.iter().enumerate() {
            let ys: Vec<f64> = set
                .iter()
                .filter(|s| std::ptr::eq(s.step, &log.steps[i]))
                .filter_map(|s| features(src, s.frame, Feat::Angles).map(|x| x[0]))
                .collect();
            if ys.len() >= 5 {
                let m = ys.iter().sum::<f64>() / ys.len() as f64;
                sds.push(
                    (ys.iter().map(|y| (y - m).powi(2)).sum::<f64>() / ys.len() as f64).sqrt(),
                );
            }
        }
        println!(
            "- {src}: {:.2} (n {} windows)",
            quantile(&mut sds, 0.5),
            sds.len()
        );
    }

    println!("\n## The plausibility check's margins, frames with a face\n");
    println!(
        "It wants the eyes' spacing across over 0.2 of the box's width, and up and down under 0.7 of that spacing.\n"
    );
    println!("| Candidate | n | Failed | Across: p1 / p50 | Up and down: p50 / p99 |");
    println!("| --- | --- | --- | --- | --- |");
    for c in &log.cands {
        let xs: Vec<&Cand> = log
            .frames
            .iter()
            .filter_map(|fr| fr.c.get(c))
            .filter(|x| x.ok)
            .collect();
        let failed = xs.iter().filter(|x| !x.pl).count();
        let mut across: Vec<f64> = xs.iter().filter_map(|x| x.eyes.map(|e| e.0)).collect();
        let mut updown: Vec<f64> = xs.iter().filter_map(|x| x.eyes.map(|e| e.1)).collect();
        println!(
            "| {c} | {} | {} | {:.2} / {:.2} | {:.2} / {:.2} |",
            xs.len(),
            failed,
            quantile(&mut across, 0.01),
            quantile(&mut across, 0.5),
            quantile(&mut updown, 0.5),
            quantile(&mut updown, 0.99)
        );
    }

    println!("\n## Shared edges: mean yaw at the dots on each side, as you sit, degrees\n");
    println!("Monitor a's right edge and monitor b's left edge are a bezel apart.\n");
    println!("| Source | a–b | a's right edge | b's left edge | b's centre |");
    println!("| --- | --- | --- | --- | --- |");
    for src in &srcs {
        for (a, b) in neighbours(log.n_mon) {
            let mean_yaw = |mon: u32, pt: &str| {
                let v: Vec<f64> = set
                    .iter()
                    .filter(|s| {
                        s.step.posture == "sit" && s.step.mon as u32 == mon && s.step.pt == pt
                    })
                    .filter_map(|s| features(src, s.frame, Feat::Angles).map(|x| x[0]))
                    .collect();
                if v.is_empty() {
                    "–".to_string()
                } else {
                    format!("{:.1}", v.iter().sum::<f64>() / v.len() as f64)
                }
            };
            println!(
                "| {src} | {a}–{b} | {} | {} | {} |",
                mean_yaw(a, "right"),
                mean_yaw(b, "left"),
                mean_yaw(b, "centre")
            );
        }
    }

    println!("\n## Time per model, ms of one core's cycles, all frames\n");
    println!("| Model | n | p50 | p95 | % of a core at 10 fps (p50) |");
    println!("| --- | --- | --- | --- | --- |");
    let mut by_model: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut pnp: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for fr in &log.frames {
        for (cn, c) in &fr.c {
            for (m, _, cpu) in &c.tm {
                by_model.entry(m.clone()).or_default().push(*cpu);
            }
            if c.pose.is_some() {
                pnp.entry(cn.clone()).or_default().push(c.pnp_ms);
            }
        }
    }
    for (m, v) in &mut by_model {
        let n = v.len();
        let p50 = quantile(v, 0.5);
        let p95 = quantile(v, 0.95);
        println!(
            "| {m} | {n} | {p50:.2} | {p95:.2} | {:.1} |",
            p50 * 10.0 / 10.0
        );
    }
    for (c, v) in &mut pnp {
        println!(
            "- PnP for {c}: p50 {:.3} ms, p95 {:.3} ms (n {})",
            quantile(v, 0.5),
            quantile(v, 0.95),
            v.len()
        );
    }

    println!("\n## Time per candidate, all its models per frame, ms of one core's cycles\n");
    println!(
        "The mean counts a detector that runs only on some frames at its share. Not counted: the frame's conversion and the pyramid, which all share. PnP is counted by its thread's cycles, or by wall time in logs from before those were logged.\n"
    );
    println!("| Candidate | n | mean | p50 | p95 | % of a core at 10 fps (mean) | at 5 fps |");
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    for c in &log.cands {
        let mut v: Vec<f64> = log
            .frames
            .iter()
            .filter_map(|fr| fr.c.get(c))
            .map(cpu_ms)
            .collect();
        let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
        let n = v.len();
        println!(
            "| {c} | {n} | {mean:.2} | {:.2} | {:.2} | {:.1} | {:.1} |",
            quantile(&mut v, 0.5),
            quantile(&mut v, 0.95),
            mean,
            mean / 2.0
        );
    }
    for c in &log.cands {
        let xs: Vec<&Cand> = log
            .frames
            .iter()
            .filter_map(|fr| fr.c.get(c))
            .filter(|x| x.ok)
            .collect();
        let tracked = xs.iter().filter(|x| x.tr).count();
        let mut ti: Vec<f64> = xs.iter().filter_map(|x| x.ti).collect();
        if tracked > 0 || !ti.is_empty() {
            println!(
                "- {c}: the box followed the landmarks on {} of {} frames with a face. On the detector's frames after following, the overlap with the detector's box: p10 {:.2}, p50 {:.2} (n {}).",
                tracked,
                xs.len(),
                quantile(&mut ti, 0.1),
                quantile(&mut ti, 0.5),
                ti.len()
            );
        }
    }

    println!("\n## Delay to a settled estimate, ms, p50 / p90 (settled of moves)\n");
    println!(
        "Calibrated on the other two postures (as in \"left out\"), yaw and pitch. One Euro: 1 Hz when still, beta 0.3 per °/s. Hysteresis: 0.5. Moves whose dot was cut short are left out.\n"
    );
    // The rate the camera ran at, and the replay at half of it.
    let native = log.cam_fps.unwrap_or(log.fps);
    println!(
        "The rows at {native} fps use every frame, as captured. The rows at {} fps replay every other frame of this run. The candidate saw every frame, so a tracker's state comes from frames the replay drops: pair-track's detector ran every 10th frame of the run, so once in the time of 5 kept frames, not 10, and sometimes on a frame the replay drops. They are not a measure of a pipeline captured at that rate.\n",
        native / 2.0
    );
    println!(
        "| Source | fps | Filter | From the dot | From the head turning | Settled | Head turned 5°+ |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    for src in &srcs {
        for half in [false, true] {
            for filter in [true, false] {
                let r = delays(log, &set, src, Feat::Angles, &pr, half, filter, 0.5);
                println!(
                    "| {src} | {} | {} | {} | {} | {} of {} | {} |",
                    if half {
                        format!("{}, replayed", native / 2.0)
                    } else {
                        format!("{native}")
                    },
                    if filter { "on" } else { "off" },
                    r.dot,
                    r.head,
                    r.settled,
                    r.moves,
                    r.turned
                );
            }
        }
    }
}

struct Delays {
    dot: String,
    head: String,
    settled: usize,
    moves: usize,
    turned: usize,
}

#[allow(clippy::too_many_arguments)]
fn delays(
    log: &Log,
    set: &[&Sample],
    src: &str,
    feat: Feat,
    postures: &[&str],
    half: bool,
    filter: bool,
    margin: f64,
) -> Delays {
    let mut from_dot = Vec::new();
    let mut from_head = Vec::new();
    let (mut moves, mut settled, mut turned) = (0, 0, 0);
    for p in postures {
        let train: Vec<&str> = postures.iter().copied().filter(|q| q != p).collect();
        let Some(model) = fit(set, src, feat, &train) else {
            continue;
        };
        // Run the estimator over the posture's frames in order.
        let steps: Vec<(usize, &Step)> = log
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| &s.posture == p)
            .collect();
        let Some(first) = steps.first() else { continue };
        let last = steps.last().unwrap();
        let t0 = first.1.t;
        let t1 = last.1.end;
        let mut filters: Vec<OneEuro> = feat
            .betas()
            .iter()
            .map(|&beta| {
                OneEuro::new(Params {
                    min_cutoff: 1.0,
                    beta,
                    d_cutoff: 1.0,
                })
            })
            .collect();
        let mut sticky = Sticky::default();
        let mut last_t: Option<i64> = None;
        // (time the estimate is ready, estimate)
        let mut est: Vec<(i64, Option<u32>)> = Vec::new();
        // One worker, this source alone, frames in order: a frame's work
        // starts when it arrives or when the previous one's ends, whichever
        // is later. So no estimate is ready before the one before it.
        let mut busy_until = i64::MIN;
        for fr in log.frames.iter().filter(|f| f.t >= t0 && f.t < t1) {
            if half && fr.seq % 2 == 1 {
                continue;
            }
            let work = fr.c.get(src.trim_end_matches("-3dmm")).map_or(0.0, |c| {
                (c.tm.iter().map(|t| t.1).sum::<f64>() + c.pnp_ms) * 1000.0
            }) as i64;
            let ready = fr.t.max(busy_until) + work;
            busy_until = ready;
            let Some(x) = features(src, fr, feat) else {
                est.push((ready, None));
                continue;
            };
            if last_t.is_some_and(|lt| fr.t - lt > 500_000) {
                for fl in &mut filters {
                    fl.reset();
                }
            }
            last_t = Some(fr.t);
            let secs = fr.t as f64 / 1e6;
            let xs: Vec<f64> = if filter {
                x.iter()
                    .zip(&mut filters)
                    .map(|(v, fl)| fl.filter(secs, *v))
                    .collect()
            } else {
                x
            };
            est.push((ready, sticky.update(&model.rank(&xs), margin)));
        }
        for w in steps.windows(2) {
            let (prev, s) = (w[0].1, w[1].1);
            if prev.mon == s.mon || !s.full {
                continue;
            }
            moves += 1;
            let end = s.end;
            // The head's turn, from the raw yaw at 10 fps, counted on every
            // move, settled or not.
            let yaw = |fr: &Frame| features(src, fr, Feat::Angles).map(|x| x[0]);
            let mut before: Vec<f64> = log
                .frames
                .iter()
                .filter(|fr| fr.t >= s.t - 300_000 && fr.t < s.t)
                .filter_map(yaw)
                .collect();
            let turn = if before.is_empty() {
                None
            } else {
                let y0 = quantile(&mut before, 0.5);
                log.frames
                    .iter()
                    .filter(|fr| fr.t >= s.t && fr.t < end)
                    .find(|fr| yaw(fr).is_some_and(|y| (y - y0).abs() >= 5.0))
                    .map(|fr| fr.t)
            };
            if turn.is_some() {
                turned += 1;
            }
            let win: Vec<&(i64, Option<u32>)> =
                est.iter().filter(|e| e.0 >= s.t && e.0 < end).collect();
            let target = Some(s.mon as u32);
            let Some(lastbad) = win
                .iter()
                .rposition(|e| e.1 != target)
                .map_or(Some(None), |i| {
                    if i + 1 < win.len() {
                        Some(Some(i))
                    } else {
                        None
                    }
                })
            else {
                continue;
            };
            let at = match lastbad {
                None => win.first().map(|e| e.0),
                Some(i) => Some(win[i + 1].0),
            };
            let Some(at) = at else { continue };
            settled += 1;
            from_dot.push((at - s.t) as f64 / 1000.0);
            if let Some(tt) = turn {
                from_head.push(((at - tt) as f64 / 1000.0).max(0.0));
            }
        }
    }
    let q = |v: &mut Vec<f64>| {
        if v.is_empty() {
            "–".to_string()
        } else {
            format!("{:.0} / {:.0}", quantile(v, 0.5), quantile(v, 0.9))
        }
    };
    Delays {
        dot: q(&mut from_dot),
        head: q(&mut from_head),
        settled,
        moves,
        turned,
    }
}

/// The confidence gate tried across passes: the second nearest monitor must
/// be this much farther than the nearest, in Mahalanobis units.
const GAP: f64 = 1.0;

/// A log's file name without its folder.
fn short(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// Right and total, over the test frames that have a face, split by the
/// dot's point: all five, the inner three, and the two side edges. Also
/// the frames the gate keeps, and the right ones among them.
struct Split {
    all: (usize, usize),
    inner: (usize, usize),
    edges: (usize, usize),
    kept: (usize, usize),
}

fn split(model: &Model, set: &[&Sample], src: &str, feat: Feat) -> Split {
    let mut s = Split {
        all: (0, 0),
        inner: (0, 0),
        edges: (0, 0),
        kept: (0, 0),
    };
    for x in set {
        let Some(v) = features(src, x.frame, feat) else {
            continue;
        };
        let r = model.rank(&v);
        // No estimate counts as wrong, and isn't kept by the gate.
        let ok = r.first().is_some_and(|f| f.0 == x.step.mon as u32);
        let part = if x.step.pt == "left" || x.step.pt == "right" {
            &mut s.edges
        } else {
            &mut s.inner
        };
        for c in [&mut s.all, part] {
            c.1 += 1;
            c.0 += ok as usize;
        }
        if !r.is_empty() && (r.len() < 2 || r[1].1 - r[0].1 >= GAP) {
            s.kept.1 += 1;
            s.kept.0 += ok as usize;
        }
    }
    s
}

/// (source, features, calibration) → each ordered pair's shares.
type Summary<'a> = BTreeMap<(String, &'a str, &'a str), Vec<[Option<f64>; 3]>>;

/// One pass's calibration applied to another's frames: posture drift
/// across sessions. Calibrated on all three postures, and as M4's
/// calibration will be: as you sit, on each monitor's centre and edges.
fn across(passes: &[&Log]) {
    println!("\n# Across passes: calibrated on one pass, tested on all of another\n");
    println!(
        "Right, % of test frames with a face. Inner: the centre, top and bottom dots. Edges: the left and right dots. Gate: frames whose second nearest monitor is {GAP:.1} or more farther than the nearest; kept, and right among them.\n"
    );
    println!(
        "| Source | Features | Calibrated on | Calibration | All points | Inner | Edges | Gate: kept / right |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- |");
    let ps = ["sit", "back", "in"];
    // (source, features, calibration) → each ordered pair's shares: all,
    // inner, edges; None where the pair had no frames in that column.
    let mut sum: Summary = BTreeMap::new();
    let share = |c: (usize, usize)| (c.1 > 0).then(|| 100.0 * c.0 as f64 / c.1 as f64);
    for a in passes {
        for b in passes {
            if std::ptr::eq(*a, *b) {
                continue;
            }
            if !a.same_monitors(b) {
                println!(
                    "| {} → {}: not compared, Windows gave other monitors or places | | | | | | | |",
                    short(&a.name),
                    short(&b.name)
                );
                continue;
            }
            let sa = samples(a);
            let sb = samples(b);
            let seta: Vec<&Sample> = sa.iter().collect();
            let setb: Vec<&Sample> = sb.iter().collect();
            for src in sources(a) {
                for feat in [Feat::Angles, Feat::Hit] {
                    if src.ends_with("-3dmm") && feat != Feat::Angles {
                        continue;
                    }
                    for (calib, cps) in [("all postures", &ps[..]), ("sit", &ps[..1])] {
                        let Some(m) = fit(&seta, &src, feat, cps) else {
                            continue;
                        };
                        let s = split(&m, &setb, &src, feat);
                        if s.all.1 == 0 {
                            continue;
                        }
                        sum.entry((src.clone(), feat.name(), calib))
                            .or_default()
                            .push([share(s.all), share(s.inner), share(s.edges)]);
                        println!(
                            "| {src} | {} | {} | {calib} | {} (n {}) | {} | {} | {} / {} |",
                            feat.name(),
                            short(&a.name),
                            pct(s.all.0, s.all.1),
                            s.all.1,
                            pct(s.inner.0, s.inner.1),
                            pct(s.edges.0, s.edges.1),
                            pct(s.kept.1, s.all.1),
                            pct(s.kept.0, s.kept.1),
                        );
                    }
                }
            }
        }
    }
    println!("\n## Across passes, over every ordered pair of passes: mean (lowest)\n");
    println!("| Source | Features | Calibration | Pairs | All points | Inner | Edges |");
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    for ((src, feat, calib), v) in &sum {
        // Each column over the pairs that had frames in it; a real 0 stays.
        let col = |i: usize| {
            let xs: Vec<f64> = v.iter().filter_map(|x| x[i]).collect();
            if xs.is_empty() {
                return "–".to_string();
            }
            let mean = xs.iter().sum::<f64>() / xs.len() as f64;
            let min = xs.iter().copied().fold(f64::INFINITY, f64::min);
            format!("{mean:.1} ({min:.1})")
        };
        println!(
            "| {src} | {feat} | {calib} | {} | {} | {} | {} |",
            v.len(),
            col(0),
            col(1),
            col(2)
        );
    }
}

fn report_trial(t: &Log, calib: Option<&Log>) {
    let all = samples(t);
    let set: Vec<&Sample> = all.iter().collect();
    println!("\n# {} (trial)\n", t.name);
    incomplete_note(t);
    // Scored on a pass only when both runs are complete.
    let calib = calib.filter(|_| t.complete()).filter(|c| {
        let same = c.same_monitors(t);
        if !same {
            println!(
                "Not scored on {}: Windows gave other monitors or places.\n",
                short(&c.name)
            );
        }
        same
    });
    let phases: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for s in &t.steps {
            if !v.contains(&s.posture) {
                v.push(s.posture.clone());
            }
        }
        v
    };
    let cal = calib.map(|c| (samples(c), c));
    println!(
        "| Source | Phase | Found | Plausible and posed | More than one face | On the right monitor (pass calibration) |"
    );
    println!("| --- | --- | --- | --- | --- | --- |");
    for src in sources(t) {
        let cand = src.trim_end_matches("-3dmm").to_string();
        let model = cal.as_ref().and_then(|(s, _)| {
            let v: Vec<&Sample> = s.iter().collect();
            fit(&v, &src, Feat::Angles, &["sit", "back", "in"])
        });
        for p in &phases {
            let fs: Vec<&&Sample> = set.iter().filter(|s| &s.step.posture == p).collect();
            let found = fs
                .iter()
                .filter(|s| s.frame.c.get(&cand).is_some_and(|x| x.ok))
                .count();
            let good: Vec<(&&&Sample, Vec<f64>)> = fs
                .iter()
                .filter_map(|s| features(&src, s.frame, Feat::Angles).map(|x| (s, x)))
                .collect();
            let multi = fs
                .iter()
                .filter(|s| {
                    s.frame
                        .c
                        .get(&cand)
                        .is_some_and(|x| x.nf.is_some_and(|n| n > 1))
                })
                .count();
            let right = model.as_ref().map_or("–".to_string(), |m| {
                let r = good
                    .iter()
                    .filter(|(s, x)| m.nearest(x) == Some(s.step.mon as u32))
                    .count();
                format!("{} (n {})", pct(r, good.len()), good.len())
            });
            println!(
                "| {src} | {p} | {} | {} | {} | {right} |",
                pct(found, fs.len()),
                pct(good.len(), fs.len()),
                multi
            );
        }
    }
}

/// The live runs. Cost runs are those with one candidate and no preview, a
/// face in view; older logs don't say whether the preview was on, so their
/// setup's "run" is shown too.
fn report_live(lives: &[&Log]) {
    println!("\n# Live runs, no dots\n");
    println!(
        "A cost run has one candidate and no preview. The process's share of a core covers everything: reading the camera, the conversion, the models and writing the log. fps: asked for, then what the camera agreed to. Preview: \"not logged\" in logs from before it was.\n"
    );
    println!(
        "| Log | Setup | Complete | Candidates | Preview | fps | Frames | Seconds | Process, % of a core | Models, mean ms per frame | Conversion, mean ms per frame |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    for l in lives {
        let n = l.frames.len().max(1) as f64;
        let models: f64 = l
            .frames
            .iter()
            .flat_map(|fr| fr.c.values())
            .map(cpu_ms)
            .sum::<f64>()
            / n;
        let conv = l.frames.iter().map(|fr| fr.conv_ms).sum::<f64>() / n;
        println!(
            "| {} | {} | {} | {} | {} | {} / {} | {} | {:.1} | {} | {models:.2} | {conv:.2} |",
            short(&l.name),
            l.setup_run.as_deref().unwrap_or("–"),
            match l.complete {
                Some(true) => "yes",
                Some(false) => "no",
                None => "no end line",
            },
            l.cands.join(", "),
            match l.preview {
                Some(true) => "on",
                Some(false) => "off",
                None => "not logged",
            },
            l.fps,
            l.cam_fps.map_or("–".into(), |f| format!("{f}")),
            l.frames.len(),
            l.secs,
            l.core_pct.map_or("–".into(), |p| format!("{p:.2}")),
        );
    }
}

/// Says so when a run isn't complete: its numbers are for diagnosis only.
fn incomplete_note(log: &Log) {
    match log.complete {
        Some(true) => {}
        Some(false) => println!(
            "**Stopped early:** reported for diagnosis only, and not compared or calibrated on.\n"
        ),
        None => println!(
            "**No end line:** the run didn't finish writing. Reported for diagnosis only, and not compared or calibrated on.\n"
        ),
    }
}

/// A candidate's cost on a frame, ms of one core: its models' thread
/// cycles, and PnP's (its wall time in logs from before those were logged).
fn cpu_ms(x: &Cand) -> f64 {
    x.tm.iter().map(|t| t.2).sum::<f64>() + x.pnp_cpu.unwrap_or(x.pnp_ms)
}
