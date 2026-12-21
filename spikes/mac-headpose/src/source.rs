// SPDX-License-Identifier: GPL-3.0-or-later
//! `source`: Hootkey's own gaze source, as step 10 of M4's Part B built it
//! (`hootkey_gaze::mac`), and not this spike's copy of it. `source.py` says
//! what to do when, through a file, a line each:
//!
//! - `phase NAME`
//! - `sample I` and `sampled`: the head is on display I, until it isn't
//! - `save`: the calibration from those samples, as a file, then gaze on
//! - `on`, `off`, `pause`, `resume`
//! - `look I` and `looked`: someone looks at display I, so a read is right
//!   when it says so
//! - `quit`
//!
//! Each second it logs what `GazeSource::read` gave, what the process cost,
//! and how the camera is set. Hootkey's own log lines go to a second file.
//! Numbers, states and the camera's name only.

use std::fs::File;
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hootkey_core::{Monitor, Timestamp};
use hootkey_gaze::{
    Calibration, CalibrationEvent, CalibrationPoint, Check, FacePoints, Gaze, GazeConfig,
    GazeControl, GazeSource, GazeStatus, HeadSample, PointKind, calibrated_monitors, mac,
    status_name,
};
use serde_json::{Value, json};

use crate::cmio;
use crate::cost::{busy_hz, cycles};
use crate::direct;
use crate::log::{Log, now_ns, r2};
use crate::probe::{Opts, lines};

const SECOND: Duration = Duration::from_secs(1);
/// Gaze is read this often: far more than anyone presses a hotkey.
const LOOK: Duration = Duration::from_millis(50);
/// The head is there this long after it was asked to turn.
const SETTLED: Duration = Duration::from_millis(1500);

/// The reads since the last line in the log.
#[derive(Default)]
struct Tally {
    reads: u32,
    usable: u32,
    /// Of those after the head had settled on a display: all, with an
    /// estimate to use, and with the right one.
    asked: u32,
    sure: u32,
    right: u32,
    ages: Vec<f64>,
}

/// A calibration being made.
struct Making {
    heard: Receiver<CalibrationEvent>,
    camera: Option<String>,
    /// The gaze thread's clock, which a frame's `at` is on.
    began: Timestamp,
    /// The display looked at, and since when.
    now: Option<(usize, Timestamp)>,
    points: Vec<CalibrationPoint>,
}

impl Making {
    fn listen(&mut self, log: &mut Log) -> Result<(), String> {
        while let Ok(e) = self.heard.try_recv() {
            match e {
                CalibrationEvent::Opened { camera, .. } => self.camera = Some(camera),
                CalibrationEvent::Lost(why) => log.put("lost", json!({ "why": why }))?,
                CalibrationEvent::Frame { at, pose } => {
                    let Some((_, since)) = self.now else { continue };
                    let Some(point) = self.points.last_mut() else {
                        continue;
                    };
                    // By when it was read, not when it came here.
                    if at.duration_since(since) >= SETTLED {
                        point.frames += 1;
                        let t = at.duration_since(self.began).as_millis() as u32;
                        point.samples.extend(pose.map(|p| HeadSample::new(t, &p)));
                    }
                }
            }
        }
        Ok(())
    }
}

struct Try {
    gaze: Gaze,
    control: GazeControl,
    config: GazeConfig,
    monitors: Vec<Monitor>,
    making: Option<Making>,
    looking: Option<(usize, Instant)>,
}

impl Try {
    /// Saves the calibration, has it checked as the app would, and goes on
    /// with it.
    fn save(&mut self, log: &mut Log) -> Result<(), String> {
        let m = self.making.take().ok_or("nothing was sampled")?;
        let monitors = calibrated_monitors(&self.monitors, |m| mac::monitor_device(m.id))
            .ok_or("a display has no UUID")?;
        let counts: Vec<_> = m
            .points
            .iter()
            .map(|p| (p.frames, p.samples.len()))
            .collect();
        let made = SystemTime::now().duration_since(UNIX_EPOCH);
        let calibration = Calibration {
            made_unix_ms: made.map_or(0, |d| d.as_millis() as u64),
            camera: m.camera.ok_or("the camera never opened")?,
            face_points: FacePoints::Vision,
            monitors,
            points: m.points,
        };
        calibration
            .save(&self.config.calibration)
            .map_err(|e| e.to_string())?;
        let check = mac::check(&self.config, &self.monitors);
        log.say(
            "calibrated",
            &format!("calibrated: {counts:?} frames and poses; the check says {check:?}"),
            json!({"points": counts, "check": format!("{check:?}")}),
        )?;
        if check != Check::Fits {
            return Err("the calibration just made doesn't fit".into());
        }
        self.control.reload_calibration();
        self.control.set_on(true);
        self.control.end_calibration();
        Ok(())
    }

    fn obey(&mut self, c: &str, log: &mut Log) -> Result<(), String> {
        let display = |n: &str| {
            n.parse::<usize>()
                .ok()
                .filter(|i| *i < self.monitors.len())
                .ok_or_else(|| format!("no display {n}"))
        };
        match c.split_once(' ').unwrap_or((c, "")) {
            ("sample", n) => {
                let monitor = display(n)?;
                let m = self.making.get_or_insert_with(|| {
                    let (send, heard) = mpsc::channel();
                    self.control.calibrate(send);
                    Making {
                        heard,
                        camera: None,
                        began: Timestamp::now(),
                        now: None,
                        points: Vec::new(),
                    }
                });
                m.now = Some((monitor, Timestamp::now()));
                m.points.push(CalibrationPoint {
                    monitor,
                    at: PointKind::Centre,
                    frames: 0,
                    samples: Vec::new(),
                });
            }
            ("sampled", _) => {
                if let Some(m) = &mut self.making {
                    m.now = None;
                }
            }
            ("save", _) => self.save(log)?,
            ("on", _) => {
                // Without the calibration, if one was being made.
                if self.making.take().is_some() {
                    self.control.end_calibration();
                }
                self.control.set_on(true);
            }
            ("off", _) => self.control.set_on(false),
            ("pause", _) => self.control.set_paused(true),
            ("resume", _) => self.control.set_paused(false),
            ("look", n) => self.looking = Some((display(n)?, Instant::now())),
            ("looked", _) => self.looking = None,
            _ => return Err(format!("{c}: not understood")),
        }
        Ok(())
    }

    fn read(&self, t: &mut Tally) -> GazeStatus {
        let r = self.gaze.read();
        t.reads += 1;
        let sure = r.estimate();
        t.usable += u32::from(sure.is_some());
        t.ages.extend(r.age().map(|a| a.as_secs_f64() * 1000.0));
        if let Some((i, since)) = self.looking
            && since.elapsed() >= SETTLED
        {
            t.asked += 1;
            t.sure += u32::from(sure.is_some());
            t.right += u32::from(sure.is_some_and(|e| e.monitor == self.monitors[i].id));
        }
        r.status
    }
}

/// The camera, as any app would find it.
fn camera(id: Option<u32>) -> Value {
    let Some(id) = id else { return Value::Null };
    let (what, rate) = direct::now(id);
    json!({"format": what, "rate": rate.map(r2), "running": cmio::running(id)})
}

pub fn source(o: &Opts) -> Result<(), String> {
    let commands = o.commands.as_deref().ok_or("--commands FILE is missing")?;
    let dir = o.log.as_deref().ok_or("--log DIR is missing")?;
    let id = o.find().ok().and_then(|c| c.cmio());
    let hz = busy_hz();
    let mut log = o.log()?;
    let own = File::create(dir.join(format!("hootkey-{}.jsonl", now_ns() / 1_000_000)))
        .map_err(|e| format!("Hootkey's own log: {e}"))?;
    tracing_subscriber::fmt()
        .json()
        .with_writer(Mutex::new(own))
        .init();

    let monitors = dispatch2::run_on_main(hootkey_overlay::mac::monitors);
    let config = GazeConfig {
        camera: o.camera.clone(),
        ..GazeConfig::new(dir.join("gaze.json"))
    };
    let missing = mac::check(&config, &monitors);
    let gaze = mac::start(config.clone()).map_err(|e| format!("the gaze thread: {e}"))?;
    let control = gaze.control();
    control.set_monitors(monitors.clone());
    let sizes: Vec<_> = monitors.iter().map(|m| (m.size_px, m.primary)).collect();
    log.put(
        "ready",
        json!({"displays": sizes, "check": format!("{missing:?}"), "hz": hz, "camera": camera(id)}),
    )?;
    let mut t = Try {
        gaze,
        control,
        config,
        monitors,
        making: None,
        looking: None,
    };
    let (mut said, mut phase, mut done) = (Value::Null, String::new(), 0);
    let (mut tally, mut began, mut before) = (Tally::default(), Instant::now(), cycles());
    let mut last = None;
    loop {
        let now = camera(id);
        if now != said {
            log.put("camera", json!({ "camera": now }))?;
            said = now;
        }
        if let Some(m) = &mut t.making {
            m.listen(&mut log)?;
        }
        let status = t.read(&mut tally);
        if last != Some(status) {
            log.put("status", json!({ "status": status_name(status) }))?;
            last = Some(status);
        }
        let new = lines(commands, &mut done);
        if !new.is_empty() || began.elapsed() >= SECOND {
            let secs = began.elapsed().as_secs_f64();
            let c = cycles();
            let Tally {
                reads,
                usable,
                asked,
                sure,
                right,
                ages,
            } = std::mem::take(&mut tally);
            let oldest = ages.iter().copied().fold(0.0, f64::max);
            log.put(
                "second",
                json!({
                    "phase": phase, "secs": r2(secs), "reads": reads, "usable": usable,
                    "asked": asked, "sure": sure, "right": right, "oldest_ms": r2(oldest),
                    "mcycles": r2((c - before) as f64 / 1e6), "status": status_name(status),
                }),
            )?;
            (began, before) = (Instant::now(), c);
        }
        for c in new {
            log.put("command", json!({ "what": c }))?;
            if c == "quit" {
                // Closes the camera, and puts its settings back.
                drop(t);
                log.put("closed", json!({ "camera": camera(id) }))?;
                return Ok(());
            }
            match c.strip_prefix("phase ") {
                Some(name) => phase = name.to_string(),
                None => t.obey(&c, &mut log)?,
            }
        }
        std::thread::sleep(LOOK);
    }
}
