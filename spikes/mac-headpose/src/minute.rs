// SPDX-License-Identifier: GPL-3.0-or-later
//! `cost`: what one setup costs over a minute, with someone in view: the
//! whole process's share of a performance core, the camera and the pose
//! included. One setup a process, since what Vision ran before changes what
//! it costs next. `run.sh cost` runs them one after the other.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use serde_json::json;

use crate::cost::{busy_hz, cycles};
use crate::live::{Source, median};
use crate::log::{ms_since, now_ns, r2};
use crate::probe::Opts;
use crate::vision::{Reader, Way};

/// Before the measured time: the models load, and the camera finds its light.
const SETTLE: Duration = Duration::from_secs(5);
/// Each part on its own shows how far the cost moves within the minute.
const PART: Duration = Duration::from_secs(10);

/// Apple's processes that work for an open camera or for Vision: these in
/// their names, and started from macOS's own folders, so that no other app's
/// name gets into the log.
const THEIRS: [&str; 5] = ["camera", "uvc", "cmio", "vdc", "aned"];

/// Their time on any core so far, seconds, by name.
fn theirs() -> Result<BTreeMap<String, f64>, String> {
    let out = std::process::Command::new("/bin/ps")
        .args(["-Axo", "cputime=,comm="])
        .output()
        .map_err(|e| format!("ps: {e}"))?;
    let mut all = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((time, path)) = line.trim().split_once(' ') else {
            continue;
        };
        let path = path.trim();
        let own = path.starts_with("/System/")
            || (path.starts_with("/usr/") && !path.starts_with("/usr/local/"));
        if !own {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        let low = name.to_lowercase();
        if THEIRS.iter().any(|t| low.contains(t)) {
            // Hours, minutes and seconds, as far as there are any.
            let secs = time
                .split(':')
                .try_fold(0.0, |s, v| Some(s * 60.0 + v.parse::<f64>().ok()?));
            *all.entry(name.to_string()).or_insert(0.0) += secs.unwrap_or(0.0);
        }
    }
    Ok(all)
}

/// The setups by `--name`: what reads the frames, if anything does.
fn way(name: &str) -> Result<Option<Way>, String> {
    Ok(match name {
        "camera" => None,
        "vision" => Some(Way::SEARCH),
        "vision-pnp" => Some(Way::PLAIN),
        "follow-found" => Some(Way::FOUND),
        "follow-2" => Some(Way::SECOND),
        _ => return Err(format!("no setup is called {name}")),
    })
}

pub fn cost(o: &Opts) -> Result<(), String> {
    let name = o.name.as_deref().ok_or("--name SETUP is missing")?;
    let way = way(name)?;
    let hz = busy_hz();
    let mut log = o.log()?;
    let mut src = Source::start(o, &mut log)?;
    let mut reader = way.map(|w| Reader::new(hz, w)).transpose()?;
    let (mut ages, mut walls) = (Vec::new(), Vec::new());
    let (mut frames, mut with_pose) = (0u32, 0u32);
    let mut run = |time: Duration, count: bool| -> Result<f64, String> {
        let (began, before) = (Instant::now(), cycles());
        while let Some(left) = time.checked_sub(began.elapsed()) {
            let Some(shot) = autoreleasepool(|_| src.next(left))? else {
                continue;
            };
            let t = now_ns();
            let read = reader.as_mut().map(|r| r.read(&shot.buf)).transpose()?;
            if count {
                frames += 1;
                ages.push(t.saturating_sub(shot.taken) as f64 / 1e6);
                walls.push(ms_since(t));
                let posed = read.is_some_and(|r| match &r.points {
                    Some(p) => p.pose.is_some(),
                    None => r.face.is_some_and(|f| f.angles().is_some()),
                });
                with_pose += u32::from(posed);
            }
        }
        Ok((cycles() - before) as f64 / hz / began.elapsed().as_secs_f64() * 100.0)
    };
    run(SETTLE, false)?;
    let (began, apples) = (Instant::now(), theirs()?);
    let parts = (0..o.secs.div_ceil(PART.as_secs()))
        .map(|_| run(PART, true).map(r2))
        .collect::<Result<Vec<_>, _>>()?;
    let secs = began.elapsed().as_secs_f64();
    let apples: BTreeMap<_, _> = theirs()?
        .into_iter()
        .map(|(k, v)| {
            let share = (v - apples.get(&k).unwrap_or(&0.0)) / secs * 100.0;
            (k, r2(share))
        })
        .filter(|(_, v)| *v >= 0.1)
        .collect();
    let what = src.close(&mut log)?;

    // The parts are equally long.
    let core = parts.iter().sum::<f64>() / parts.len().max(1) as f64;
    let most = ages.iter().copied().fold(0.0, f64::max);
    let (age, wall) = (median(ages), median(walls));
    println!(
        "{name} at {} fps: {core:.2}% of a core, 10 s parts {parts:?}",
        o.want.fps
    );
    println!(
        "    {frames} frames, {with_pose} with a pose, {age:.0} ms old when read (most {most:.0}), {wall:.1} ms to read; camera {what}"
    );
    println!("    Apple's processes, % of any core's time: {apples:?}");
    log.put(
        "cost",
        json!({
            "name": name, "fps": o.want.fps, "camera_fps": o.want.camera_fps, "what": what,
            "core_pct": r2(core), "parts": parts, "secs": r2(secs), "hz": hz, "frames": frames,
            "with_pose": with_pose, "age_ms": r2(age), "age_most_ms": r2(most),
            "read_ms": r2(wall), "theirs_pct": apples, "drawn": o.camera == "drawn",
        }),
    )
}
