// SPDX-License-Identifier: GPL-3.0-or-later
//! `ways`: what Vision costs run in different ways, at the pace of the real
//! thing (M4: at most 3% of a core at 5 fps), on the same drawn heads and
//! with no camera. A way counts only if its angles still follow the
//! heads', which are known here. Frames read one right after the other cost less than half as much
//! each as the same frames 200 ms apart, so `bench` can't tell this.
//!
//! Each way runs in a process of its own (`way`): Vision keeps its models for
//! the whole process, and after a request that ran on the CPU the next ones
//! ran there too, at ten times the instructions, whatever they asked for.

use std::time::{Duration, Instant};

use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use serde_json::{Value, json};

use crate::cost::{Qos, busy_hz, set_qos, used};
use crate::draw::drawing;
use crate::live::median;
use crate::log::{Log, r2};
use crate::probe::Opts;
use crate::vision::{Give, Read, Reader, Way, devices};

/// Frames before the measured ones: the models load on the first.
const WARM_UP: usize = 5;
/// Measured frames: the head turns away and back once.
const FRAMES: usize = 40;

struct Try {
    name: &'static str,
    way: Way,
    qos: Qos,
    /// The frames are this many times smaller.
    smaller: usize,
}

fn tries() -> Vec<Try> {
    let p = Way::PLAIN;
    let t = |name, way| Try {
        name,
        way,
        qos: Qos::Default,
        smaller: 1,
    };
    vec![
        t("plain", p),
        t(
            "cpu",
            Way {
                on: Some("CPU"),
                ..p
            },
        ),
        t(
            "gpu",
            Way {
                on: Some("GPU"),
                ..p
            },
        ),
        t(
            "neural-engine",
            Way {
                on: Some("NeuralEngine"),
                ..p
            },
        ),
        t(
            "background",
            Way {
                background: true,
                ..p
            },
        ),
        t("one-handler", Way { kept: true, ..p }),
        t("points-alone", Way { alone: true, ..p }),
        t(
            "around-the-face",
            Way {
                around: true,
                every: 10,
                ..p
            },
        ),
        t("follow-10", Way { every: 10, ..p }),
        t(
            "follow-as-found",
            Way {
                every: 10,
                give: Give::AsFound,
                ..p
            },
        ),
        t("follow-found", Way::FOUND),
        t(
            "follow-result",
            Way {
                every: 10,
                give: Give::Result,
                ..p
            },
        ),
        t("search-2", Way { revision: 2, ..p }),
        t("follow-search-2", Way::SECOND),
        Try {
            smaller: 2,
            ..t("half-size", p)
        },
        Try {
            qos: Qos::Utility,
            ..t("utility", p)
        },
    ]
}

/// The yaw and pitch of drawn head `i`: it turns from the camera to the left
/// and back, nodding as it goes. Vision doesn't find the drawing turned to
/// the right.
fn drawn(i: usize) -> [f64; 2] {
    let t = i as f64 / FRAMES as f64 * std::f64::consts::TAU;
    [-10.0 * (1.0 - t.cos()), 6.0 * (2.0 * t).sin()]
}

pub fn heads(smaller: usize) -> Result<Vec<CFRetained<CVPixelBuffer>>, String> {
    (0..FRAMES)
        .map(|i| {
            let [yaw, pitch] = drawn(i);
            drawing(Some((yaw, pitch)), smaller)
        })
        .collect()
}

/// `way`: runs one way, and prints what it cost and read as a line of JSON.
pub fn way(o: &Opts) -> Result<(), String> {
    let name = o.name.as_deref().ok_or("--name WAY is missing")?;
    let t = tries()
        .into_iter()
        .find(|t| t.name == name)
        .ok_or_else(|| format!("no way is called {name}"))?;
    let heads = heads(t.smaller)?;
    let hz = busy_hz();
    set_qos(t.qos);
    let mut reader = Reader::new(hz, t.way)?;
    let gap = Duration::from_secs_f64(1.0 / o.want.fps);
    let (mut next, mut began, mut used0) = (Instant::now(), Instant::now(), used());
    let mut reads = Vec::with_capacity(FRAMES);
    for i in 0..WARM_UP + FRAMES {
        if i == WARM_UP {
            (began, used0) = (Instant::now(), used());
        }
        let read = reader.read(&heads[i % heads.len()])?;
        if i >= WARM_UP {
            reads.push(read);
        }
        next += gap;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    let (secs, u) = (began.elapsed().as_secs_f64(), used());
    let n = reads.len() as f64;
    let mean = |f: fn(&Read) -> f64| r2(reads.iter().map(f).sum::<f64>() / n);
    let whole = (u.0 - used0.0) as f64 / hz * 1000.0;
    println!(
        "{}",
        json!({
            "name": name, "fps": o.want.fps, "hz": hz,
            "core_pct": r2(whole / 10.0 / secs), "frame_ms": r2(whole / n),
            "face_ms": mean(|r| r.rects.cpu_ms), "points_ms": mean(|r| r.marks.cpu_ms),
            "face_wall": median(reads.iter().map(|r| r.rects.ms).collect()),
            "points_wall": median(reads.iter().map(|r| r.marks.ms).collect()),
            "minstr": r2((u.1 - used0.1) as f64 / n / 1e6),
            "followed": reads.iter().filter(|r| r.followed).count(),
            "drawn": (WARM_UP..WARM_UP + FRAMES).map(|i| drawn(i % FRAMES)).collect::<Vec<_>>(),
            "own": reads.iter().map(own).collect::<Vec<_>>(),
            "ours": reads.iter().map(ours).collect::<Vec<_>>(),
        })
    );
    Ok(())
}

fn own(r: &Read) -> Option<[f64; 2]> {
    let a = r.face.as_ref()?.angles()?;
    Some([r2(a.yaw), r2(a.pitch)])
}

fn ours(r: &Read) -> Option<[f64; 2]> {
    let a = r.points.as_ref()?.pose?.angles();
    Some([r2(a.yaw), r2(a.pitch)])
}

/// How a way's yaw (0) or pitch (1) follows the drawn one: the slope, 1 for
/// exactly, and the error left round that line, rms and most, degrees.
fn follows(run: &Value, which: &str, axis: usize) -> String {
    let none = Vec::new();
    let list = |k: &str| run[k].as_array().unwrap_or(&none);
    let d: Vec<(f64, f64)> = list("drawn")
        .iter()
        .zip(list(which))
        .filter(|(_, r)| r.is_array())
        .map(|(d, r)| (num(&d[axis]), num(&r[axis])))
        .collect();
    // A few frames, as those with a search, say nothing.
    if d.len() < 10 {
        return "-".into();
    }
    let n = d.len() as f64;
    let (mx, my) = (
        d.iter().map(|p| p.0).sum::<f64>() / n,
        d.iter().map(|p| p.1).sum::<f64>() / n,
    );
    let slope = d.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>()
        / d.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>();
    let off: Vec<f64> = d
        .iter()
        .map(|p| (p.1 - my - slope * (p.0 - mx)).abs())
        .collect();
    let rms = (off.iter().map(|e| e * e).sum::<f64>() / n).sqrt();
    let most = off.into_iter().fold(0.0, f64::max);
    format!("{slope:.2} {rms:.1} ({most:.1})")
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

/// Runs `way` in a process of its own.
fn apart_from_us(name: &str, fps: f64) -> Result<Value, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = std::process::Command::new(me)
        .args(["way", "--name", name, "--fps", &fps.to_string()])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let last = text.lines().next_back().unwrap_or_default();
    serde_json::from_str(last).map_err(|e| format!("{e}: {last}"))
}

pub fn ways(o: &Opts) -> Result<(), String> {
    let mut log: Log = o.log()?;
    for (what, request) in Reader::new(1.0, Way::PLAIN)?.requests() {
        println!("{what} can run on {:?}", devices(request)?);
    }
    let mut names: Vec<_> = tries().iter().map(|t| t.name).collect();
    if let Some(only) = &o.name {
        names.retain(|n| *n == "plain" || only.split(',').any(|o| o == *n));
    }
    for round in 1..=o.rounds {
        println!(
            "\nround {round}, {} fps; ms of a core and M instructions are a frame's\n{:16} {:>6} {:>6} {:>6} {:>6} {:>7} {:>5}  follows the drawn yaw, pitch: slope error (most): ours; Vision's",
            o.want.fps, "way", "core %", "face", "points", "all", "M instr", "poses"
        );
        for name in &names {
            let mut r = match apart_from_us(name, o.want.fps) {
                Ok(r) => r,
                Err(e) => {
                    println!("{name:16} {e}");
                    log.put("way", json!({"round": round, "name": name, "error": e}))?;
                    continue;
                }
            };
            let poses = r["ours"]
                .as_array()
                .map_or(0, |a| a.iter().filter(|v| v.is_array()).count());
            println!(
                "{name:16} {:6.2} {:6.2} {:6.2} {:6.2} {:7.1} {poses:5}  {}, {}; {}, {}",
                num(&r["core_pct"]),
                num(&r["face_ms"]),
                num(&r["points_ms"]),
                num(&r["frame_ms"]),
                num(&r["minstr"]),
                follows(&r, "ours", 0),
                follows(&r, "ours", 1),
                follows(&r, "own", 0),
                follows(&r, "own", 1),
            );
            r["round"] = round.into();
            log.put("way", r)?;
        }
        // The order turns round, so a drift doesn't favour one way.
        names.reverse();
    }
    println!("{}", log.path.display());
    Ok(())
}
