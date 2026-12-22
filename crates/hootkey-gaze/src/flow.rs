// SPDX-License-Identifier: GPL-3.0-or-later
//! The calibration's flow (M4, "Calibration"): per monitor, from the left,
//! a dot at its centre, then at its left and right edges. Each dot gives
//! [`FlowTiming::settle`] to settle, then [`FlowTiming::sample`] of
//! samples, with a sound at the start and end of the samples. While the
//! face is lost, the caption says so. At the end come the calibration and
//! its report.
//!
//! Time comes in from outside, the frames', the overlay's and the clock's,
//! so the flow is tested without a camera, a screen or a wait. The app
//! feeds it the gaze thread's [`CalibrationEvent`]s, draws what
//! [`Flow::tick`] says on its overlays and tells it when the dot is drawn
//! ([`Flow::drawn`]), plays its sounds, and saves what [`Flow::finish`]
//! makes.
//!
//! Each dot's time starts when the overlay has drawn it; the first's not
//! before the camera's first frame either, as the camera takes about a
//! second to give one (D-068). Until then the first dot is up, captioned
//! "Starting" and the camera's name. A frame is a sample of the dot that was on screen
//! when it was read, if that was in the dot's samples' time. So frames read
//! while the next dot is being drawn, or while a late tick keeps the last
//! one up, go to no dot.

#![forbid(unsafe_code)]

use std::time::Duration;

use hootkey_core::{Monitor, MonitorId, Point, Timestamp};
use thiserror::Error;

use crate::calibration::{
    CalibratedMonitor, Calibration, CalibrationPoint, FacePoints, HeadSample, PointKind, Report,
    Verdict, calibrated_monitor,
};
use crate::classify::FitError;
use crate::pose::Pose;

/// What the gaze thread tells a calibration, on its channel.
#[derive(Clone, Debug, PartialEq)]
pub enum CalibrationEvent {
    /// The camera is open: its device ID, which the file keeps, its name,
    /// and whose points on the face the poses come from, which the file keeps
    /// too.
    Opened {
        camera: String,
        name: String,
        face_points: FacePoints,
    },
    /// A frame was read at `at`: the head's pose, or None without a face.
    Frame { at: Timestamp, pose: Option<Pose> },
    /// The camera can't be read, and why. The thread tries again later,
    /// unless it panicked.
    Lost(String),
}

/// The flow's times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowTiming {
    /// After a dot appears, before its samples count.
    pub settle: Duration,
    /// Its samples.
    pub sample: Duration,
    /// How long the camera may take to give its first frame. The gaze
    /// thread tries a busy camera again after 2 s, then 4 s (D-068).
    pub start: Duration,
    /// How long the overlay may take to draw a dot.
    pub draw: Duration,
    /// Without a frame for this long, the camera has stopped (D-068).
    pub stall: Duration,
    /// After the last dot, how long its last frames may take to come in.
    pub grace: Duration,
    /// Without a face for this long, the caption says so.
    pub face_lost: Duration,
}

impl FlowTiming {
    /// M4's: 1.5 s to settle and 1.5 s of samples a dot, about 30 s for
    /// three monitors.
    pub const DEFAULT: Self = Self {
        settle: Duration::from_millis(1500),
        sample: Duration::from_millis(1500),
        start: Duration::from_secs(10),
        draw: Duration::from_secs(3),
        stall: Duration::from_secs(3),
        grace: Duration::from_millis(300),
        face_lost: Duration::from_millis(500),
    };

    /// One dot's time.
    fn dot(&self) -> Duration {
        self.settle + self.sample
    }
}

/// A sound for the app to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    /// A dot's samples start.
    Start,
    /// They end: on to the next dot.
    End,
}

/// What the overlays show now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// A dot on `monitor`, at `at` in its pixels, with a caption.
    Dot {
        monitor: MonitorId,
        at: Point,
        caption: String,
    },
    /// Every dot is done: [`Flow::finish`] makes the calibration.
    Done,
    /// It can't go on, and why, in words that follow "Calibration
    /// stopped: ".
    Failed(String),
}

/// One tick of the flow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tick {
    pub view: View,
    /// The newest sound due since the last tick, if any. Sounds missed
    /// while the app was busy aren't played late.
    pub sound: Option<Sound>,
}

/// What Hootkey calls a monitor in what it shows: "display" on the Mac, as
/// Apple does, and "monitor" on Windows (M4's step 12).
pub const MONITOR: &str = if cfg!(target_os = "macos") {
    "display"
} else {
    "monitor"
};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FlowError {
    #[error("gaze needs 2 or more {MONITOR}s to choose between; there is {0}")]
    TooFewMonitors(usize),
}

/// A calibration in progress.
#[derive(Debug)]
pub struct Flow {
    /// Left to right.
    monitors: Vec<Monitor>,
    calibrated: Vec<CalibratedMonitor>,
    names: Vec<String>,
    timing: FlowTiming,
    created: Timestamp,
    camera: Option<String>,
    /// The camera's name, for the first captions: a pick the user doesn't
    /// want shows before the dots are looked at.
    camera_name: Option<String>,
    face_points: FacePoints,
    /// The first frame's time: the samples' times count from here.
    first: Option<Timestamp>,
    /// When each dot before the one up now went up.
    shown: Vec<Timestamp>,
    /// When the dot up now was asked for: at the start for the first, at
    /// the tick that moved on for the others.
    asked: Timestamp,
    /// When the overlay drew it, once it says so.
    drawn: Option<Timestamp>,
    last_frame: Option<Timestamp>,
    last_face: Option<Timestamp>,
    /// Why the camera can't be read, while the thread tries again.
    lost: Option<String>,
    failed: Option<String>,
    /// One per dot, in the order they are shown.
    points: Vec<CalibrationPoint>,
    /// How many sounds' times have passed: two a dot.
    cued: usize,
}

impl Flow {
    /// A flow over `monitors`, each with its stable device ID (D-068),
    /// started at `now`.
    pub fn new(
        monitors: &[(Monitor, String)],
        now: Timestamp,
        timing: FlowTiming,
    ) -> Result<Self, FlowError> {
        if monitors.len() < 2 {
            return Err(FlowError::TooFewMonitors(monitors.len()));
        }
        let mut sorted: Vec<&(Monitor, String)> = monitors.iter().collect();
        sorted.sort_by(|a, b| left_to_right(&a.0, &b.0));
        let calibrated = sorted
            .iter()
            .map(|(m, device)| calibrated_monitor(device.clone(), m))
            .collect();
        let monitors: Vec<Monitor> = sorted.into_iter().map(|(m, _)| m.clone()).collect();
        let points = (0..monitors.len())
            .flat_map(|monitor| {
                PointKind::ALL.into_iter().map(move |at| CalibrationPoint {
                    monitor,
                    at,
                    frames: 0,
                    samples: Vec::new(),
                })
            })
            .collect();
        Ok(Self {
            names: names(&monitors),
            monitors,
            calibrated,
            timing,
            created: now,
            camera: None,
            camera_name: None,
            face_points: FacePoints::default(),
            first: None,
            shown: Vec::new(),
            asked: now,
            drawn: None,
            last_frame: None,
            last_face: None,
            lost: None,
            failed: None,
            points,
            cued: 0,
        })
    }

    /// The monitors, left to right, as the calibration lists them.
    pub fn monitors(&self) -> &[Monitor] {
        &self.monitors
    }

    /// How many dots: three a monitor.
    pub fn dots(&self) -> usize {
        self.points.len()
    }

    /// The dot the last tick showed has been on screen since `at`, as the
    /// overlay says. A time from before it was asked for is an earlier
    /// dot's, and changes nothing. Nor does one past
    /// [`FlowTiming::draw`]: the dot came too late, however soon the app
    /// asked, and the next tick fails.
    pub fn drawn(&mut self, at: Timestamp) {
        if self.drawn.is_none()
            && at >= self.asked
            && at.duration_since(self.asked) <= self.timing.draw
        {
            self.drawn = Some(at);
        }
    }

    /// The dot up now, from 0: the next one once [`Flow::tick`] moves on,
    /// even before it is drawn.
    fn current(&self) -> usize {
        self.shown.len()
    }

    /// When the dot up now went up: once drawn, and for the first, once the
    /// camera has given a frame.
    fn start(&self) -> Option<Timestamp> {
        let drawn = self.drawn?;
        if self.shown.is_empty() {
            Some(drawn.max(self.first?))
        } else {
            Some(drawn)
        }
    }

    pub fn event(&mut self, e: CalibrationEvent) {
        match e {
            CalibrationEvent::Opened {
                camera,
                name,
                face_points,
            } => {
                // Another camera once frames have come, after a pause the
                // flow didn't end: its samples and the first's can't be
                // saved under one ID. Before the first frame, the camera
                // opened last is the one.
                if self.first.is_some() && self.camera.as_ref().is_some_and(|c| *c != camera) {
                    if self.failed.is_none() {
                        self.failed = Some("the camera changed during it".to_owned());
                    }
                    return;
                }
                self.camera = Some(camera);
                self.camera_name = Some(name).filter(|n| !n.trim().is_empty());
                self.face_points = face_points;
                self.lost = None;
            }
            CalibrationEvent::Frame { at, pose } => self.frame(at, pose),
            CalibrationEvent::Lost(why) => {
                if self.first.is_some() && self.failed.is_none() {
                    self.failed = Some(format!("the camera stopped: {why}"));
                }
                self.lost = Some(why);
            }
        }
    }

    fn frame(&mut self, at: Timestamp, pose: Option<Pose>) {
        if self.failed.is_some() {
            return;
        }
        // Frames go by when they were read, not by when the app reads
        // them: a first frame read after the camera's time to start comes
        // too late, and the tick fails;
        if self.first.is_none() && at.duration_since(self.created) > self.timing.start {
            return;
        }
        // and a gap longer than a stall is one, though the frame after it
        // came in before a tick could see the gap.
        if self
            .last_frame
            .is_some_and(|l| at.duration_since(l) > self.timing.stall)
        {
            self.failed = Some("the camera stopped giving frames".to_owned());
            return;
        }
        let first = *self.first.get_or_insert(at);
        self.last_frame = Some(self.last_frame.map_or(at, |l| l.max(at)));
        if pose.is_some() {
            self.last_face = Some(self.last_face.map_or(at, |l| l.max(at)));
        }
        // The dot on screen when it was read, and whether that was in its
        // samples' time: not while settling, nor after, before the next was
        // drawn.
        let up = self
            .start()
            .filter(|&s| s <= at)
            .map(|s| (self.current(), s))
            .or_else(|| {
                let i = self.shown.iter().rposition(|&s| s <= at)?;
                Some((i, self.shown[i]))
            });
        let Some((i, start)) = up else {
            return;
        };
        let since = at.duration_since(start);
        if since < self.timing.settle || since >= self.timing.dot() {
            return;
        }
        let Some(point) = self.points.get_mut(i) else {
            return;
        };
        point.frames += 1;
        if let Some(pose) = pose {
            let t_ms = u32::try_from(at.duration_since(first).as_millis()).unwrap_or(u32::MAX);
            point.samples.push(HeadSample::new(t_ms, &pose));
        }
    }

    /// What to show at `now`, and the sound due.
    pub fn tick(&mut self, now: Timestamp) -> Tick {
        let view = self.view(now);
        let sound = match view {
            View::Failed(_) => None,
            _ => self.sound(now),
        };
        Tick { view, sound }
    }

    fn view(&mut self, now: Timestamp) -> View {
        if let Some(why) = &self.failed {
            return View::Failed(why.clone());
        }
        if self.drawn.is_none() && now.duration_since(self.asked) > self.timing.draw {
            return self.fail(format!(
                "the dot wasn't drawn in {} s",
                self.timing.draw.as_secs()
            ));
        }
        let Some(first) = self.first else {
            if now.duration_since(self.created) > self.timing.start {
                let why = match &self.lost {
                    Some(why) => format!("the camera didn't start: {why}"),
                    None => format!(
                        "{} gave no frame in {} s",
                        self.camera_name.as_deref().unwrap_or("the camera"),
                        self.timing.start.as_secs()
                    ),
                };
                return self.fail(why);
            }
            let caption = match (&self.lost, &self.camera_name) {
                (Some(why), _) => format!("Waiting for the camera: {why}\nEsc cancels"),
                (None, Some(name)) => format!("Starting {name}\nEsc cancels"),
                (None, None) => "Starting the camera\nEsc cancels".to_owned(),
            };
            return self.dot_view(0, caption);
        };
        // Before done: a tick that comes late, after the camera stopped,
        // mustn't end it as done.
        if self
            .last_frame
            .is_some_and(|l| now.duration_since(l) > self.timing.stall)
        {
            return self.fail("the camera stopped giving frames".to_owned());
        }
        let mut i = self.current();
        // Until drawn, a dot's time hasn't started.
        if let Some(start) = self.start() {
            let up = now.duration_since(start);
            if up >= self.timing.dot() {
                if i + 1 < self.dots() {
                    // The next dot: asked for now, and its time starts when
                    // it is drawn.
                    self.shown.push(start);
                    (self.asked, self.drawn) = (now, None);
                    i += 1;
                } else if up >= self.timing.dot() + self.timing.grace {
                    return View::Done;
                }
            }
        }
        // The benefit of the doubt for the first frames.
        let seen = self.last_face.unwrap_or(first);
        let first_line = if now.duration_since(seen) > self.timing.face_lost {
            "Face not found: face the camera"
        } else if i == 0 {
            "Look at each dot until it moves"
        } else {
            "Look at the dot"
        };
        // The camera's name stays through the first dot: it takes only about
        // a second to start.
        let camera = match &self.camera_name {
            Some(name) if i == 0 => format!(" · {name}"),
            _ => String::new(),
        };
        let caption = format!(
            "{first_line}\n{} of {}{camera} · Esc cancels",
            i + 1,
            self.dots()
        );
        self.dot_view(i, caption)
    }

    fn fail(&mut self, why: String) -> View {
        self.failed = Some(why.clone());
        View::Failed(why)
    }

    fn dot_view(&self, i: usize, caption: String) -> View {
        let p = &self.points[i];
        let m = &self.monitors[p.monitor];
        let (fx, fy) = p.at.fraction();
        let (w, h) = (f64::from(m.size_px.0), f64::from(m.size_px.1));
        View::Dot {
            monitor: m.id,
            at: Point::new((fx * w).round() as i32, (fy * h).round() as i32),
            caption,
        }
    }

    /// The newest sound whose time has passed since the last call: the
    /// dot up now's samples' start, and their end, once it is drawn.
    fn sound(&mut self, now: Timestamp) -> Option<Sound> {
        let i = self.current();
        let passed = 2 * i
            + self.start().map_or(0, |start| {
                let up = now.duration_since(start);
                usize::from(up >= self.timing.settle) + usize::from(up >= self.timing.dot())
            });
        if passed <= self.cued {
            return None;
        }
        self.cued = passed;
        Some(if passed % 2 == 1 {
            Sound::Start
        } else {
            Sound::End
        })
    }

    /// The calibration, made at `made_unix_ms`, and its report. Err if no
    /// camera was ever opened, or if the flow failed: a loss read only
    /// after the last dot still keeps the old file.
    pub fn finish(self, made_unix_ms: u64) -> Result<Finished, String> {
        if let Some(why) = self.failed {
            return Err(why);
        }
        let camera = self
            .camera
            .ok_or_else(|| "the camera was never opened".to_owned())?;
        let calibration = Calibration {
            made_unix_ms,
            camera,
            face_points: self.face_points,
            monitors: self.calibrated,
            points: self.points,
        };
        let report = calibration.fit().map(|c| calibration.report(&c));
        Ok(Finished {
            calibration,
            report,
            names: self.names,
        })
    }
}

/// A calibration at its end.
#[derive(Debug, PartialEq)]
pub struct Finished {
    pub calibration: Calibration,
    /// The report, or why the samples can't be fitted. Only a calibration
    /// that fits is saved.
    pub report: Result<Report, FitError>,
    /// Each monitor's name, in the calibration's order, such as "the left
    /// monitor".
    pub names: Vec<String>,
}

impl Finished {
    /// The report in words, a line each, for the screen and the log.
    pub fn lines(&self) -> Vec<String> {
        let name = |i: usize| self.names.get(i).map_or("?", String::as_str);
        let report = match &self.report {
            Ok(r) => r,
            Err(FitError::NoSamples(i)) => {
                // On the Mac a pose has no hit when the face turns too far
                // from the camera, so a monitor can have poses and nothing
                // to fit on.
                let posed = (self.calibration.points.iter())
                    .any(|p| p.monitor == *i && !p.samples.is_empty());
                let line = if posed {
                    format!(
                        "The faces at {}'s dots were turned too far from the camera.",
                        name(*i)
                    )
                } else {
                    format!("No face was found at {}'s dots.", name(*i))
                };
                return vec![line];
            }
            Err(e) => return vec![format!("Its samples can't be used: {e}.")],
        };
        let mut lines = Vec::new();
        if let Some(s) = report.closest {
            let words = match s.verdict() {
                Verdict::Plenty => "plenty",
                Verdict::Enough => "enough",
                Verdict::Unreliable => "it may be unreliable",
            };
            lines.push(format!(
                "Separation {:.1} between {} and {}, the closest two: {words} \
                 (3 or more is plenty, 2 or more is enough).",
                s.distance,
                name(s.a),
                name(s.b)
            ));
        }
        lines.push(format!("Each dot's samples put on its own {MONITOR}:"));
        for m in 0..self.calibration.monitors.len() {
            let shares: Vec<String> = report
                .points
                .iter()
                .filter(|p| p.monitor == m)
                .map(|p| {
                    let share = p
                        .right_share()
                        .map_or_else(|| "no face".to_owned(), |s| format!("{:.0}%", s * 100.0));
                    format!("{} {share}", place(p.at))
                })
                .collect();
            lines.push(format!("{}: {}", capitalised(name(m)), shares.join(", ")));
        }
        let weak: Vec<String> = report
            .points
            .iter()
            .filter(|p| p.weak())
            .map(|p| {
                format!(
                    "{}'s {} ({} of {} frames)",
                    name(p.monitor),
                    place(p.at),
                    p.found,
                    p.frames
                )
            })
            .collect();
        if !weak.is_empty() {
            lines.push(format!(
                "The face was found in under 4 of 10 frames at {}.",
                weak.join("; ")
            ));
        }
        lines
    }
}

fn place(at: PointKind) -> &'static str {
    match at {
        PointKind::Centre => "centre",
        PointKind::Left => "left edge",
        PointKind::Right => "right edge",
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn left_to_right(a: &Monitor, b: &Monitor) -> std::cmp::Ordering {
    let key = |m: &Monitor| (m.origin.x, m.origin.y);
    key(a)
        .partial_cmp(&key(b))
        .unwrap_or(std::cmp::Ordering::Equal)
}

/// Each monitor's name as calibration's report has it, such as "the middle
/// monitor" or "display 6", for the tray (M4's step 7), with "display" for
/// "monitor" on the Mac ([`MONITOR`]). In any order.
pub fn monitor_names(monitors: &[Monitor]) -> Vec<(MonitorId, String)> {
    let mut sorted = monitors.to_vec();
    sorted.sort_by(left_to_right);
    let ids = sorted.iter().map(|m| m.id);
    ids.zip(names(&sorted)).collect()
}

/// Each monitor's name, left to right: by its place, for 2 or 3 side by
/// side; else by the system's display number.
fn names(monitors: &[Monitor]) -> Vec<String> {
    let side_by_side = monitors
        .windows(2)
        .all(|w| w[1].origin.x >= right_edge(&w[0]) - 1.0);
    let places: &[&str] = match (monitors.len(), side_by_side) {
        (2, true) => &["left", "right"],
        (3, true) => &["left", "middle", "right"],
        _ => &[],
    };
    if places.is_empty() {
        monitors
            .iter()
            .map(|m| format!("display {}", m.id.0))
            .collect()
    } else {
        places
            .iter()
            .map(|p| format!("the {p} {MONITOR}"))
            .collect()
    }
}

/// Where a monitor's right edge is in global units: pixels on Windows,
/// and points on the Mac, where a Retina display has two pixels to one.
fn right_edge(m: &Monitor) -> f64 {
    let width = i32::try_from(m.size_px.0).unwrap_or(i32::MAX);
    m.to_global(Point::new(width, 0)).x
}

#[cfg(test)]
mod tests {
    use hootkey_core::GlobalPoint;

    use super::*;
    use crate::pose::Angles;

    /// The monitor at `place`, in this system's word.
    fn the(place: &str) -> String {
        format!("the {place} {MONITOR}")
    }

    const MS: u64 = 1_000_000;

    fn monitor(id: u32, x: f64, w: u32) -> Monitor {
        Monitor {
            id: MonitorId(id),
            name: format!(r"\\.\DISPLAY{id}"),
            size_px: (w, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary: x == 0.0,
        }
    }

    /// The desk, out of order: the middle monitor, the right, the laptop.
    fn desk() -> Vec<(Monitor, String)> {
        vec![
            (monitor(6, 0.0, 2560), "dev-6".into()),
            (monitor(5, 2560.0, 2560), "dev-5".into()),
            (monitor(1, -2000.0, 2000), "dev-1".into()),
        ]
    }

    fn pose(yaw: f64) -> Pose {
        Pose::new(
            Angles {
                yaw,
                pitch: 0.0,
                roll: 0.0,
            },
            [0.0, 0.0, 650.0],
        )
    }

    fn t(ms: u64) -> Timestamp {
        Timestamp(1_000 * MS + ms * MS)
    }

    fn opened() -> CalibrationEvent {
        opened_on(FacePoints::Facemap)
    }

    fn opened_on(face_points: FacePoints) -> CalibrationEvent {
        CalibrationEvent::Opened {
            camera: "cam".into(),
            name: "C920".into(),
            face_points,
        }
    }

    fn frame(ms: u64, yaw: Option<f64>) -> CalibrationEvent {
        CalibrationEvent::Frame {
            at: t(ms),
            pose: yaw.map(pose),
        }
    }

    /// A flow over the desk, its first dot drawn at once.
    fn flow() -> Flow {
        let mut f = Flow::new(&desk(), t(0), FlowTiming::DEFAULT).unwrap();
        f.drawn(t(0));
        f
    }

    /// A tick at `ms`, and the overlay draws what it shows at once.
    fn tick(f: &mut Flow, ms: u64) -> Tick {
        let tick = f.tick(t(ms));
        f.drawn(t(ms));
        tick
    }

    /// A frame at `ms`, then a tick then, as the app does: it reads the
    /// frames that came, then ticks.
    fn step(f: &mut Flow, ms: u64, yaw: Option<f64>) -> Tick {
        f.event(frame(ms, yaw));
        tick(f, ms)
    }

    /// A frame every 200 ms, the head at `yaw`, from `from` ms to `to`,
    /// with no tick: the app is busy.
    fn feed(f: &mut Flow, from: u64, to: u64, yaw: f64) {
        for ms in (from..=to).step_by(200) {
            f.event(frame(ms, Some(yaw)));
        }
    }

    fn dot(v: &View) -> (MonitorId, Point) {
        match v {
            View::Dot { monitor, at, .. } => (*monitor, *at),
            v => panic!("not a dot: {v:?}"),
        }
    }

    fn caption(v: &View) -> &str {
        match v {
            View::Dot { caption, .. } => caption,
            v => panic!("not a dot: {v:?}"),
        }
    }

    /// The head at each monitor's yaw, a frame and a tick every 200 ms from
    /// `from` ms: the laptop at 25°, the middle at 0°, the right at −30°,
    /// the edges 6° to the sides.
    fn run(f: &mut Flow, from: u64) {
        let yaws = [25.0, 0.0, -30.0];
        let mut ms = from;
        while ms < from + 27_000 {
            let i = ((ms - from) / 3000) as usize;
            let edge = [0.0, 6.0, -6.0][i % 3];
            step(f, ms, Some(yaws[i / 3] + edge));
            ms += 200;
        }
    }

    #[test]
    fn the_dots_go_left_to_right_centre_then_edges() {
        let mut f = flow();
        assert_eq!(f.dots(), 9);
        let ids: Vec<u32> = f.monitors().iter().map(|m| m.id.0).collect();
        assert_eq!(ids, [1, 6, 5]);
        f.event(opened());
        let mut seen = Vec::new();
        for k in 0..9 {
            let at = 1000 + 3000 * k + 100;
            feed(&mut f, at - 100, at, 0.0);
            seen.push(dot(&tick(&mut f, at).view));
        }
        let at = |id, x, y| (MonitorId(id), Point::new(x, y));
        assert_eq!(seen[0], at(1, 1000, 720));
        assert_eq!(seen[1], at(1, 120, 720));
        assert_eq!(seen[2], at(1, 1880, 720));
        assert_eq!(seen[3], at(6, 1280, 720));
        assert_eq!(seen[5], at(6, 2406, 720));
        assert_eq!(seen[8], at(5, 2406, 720));
    }

    #[test]
    fn the_first_dot_waits_for_the_camera() {
        let mut f = flow();
        let v = tick(&mut f, 500);
        assert!(caption(&v.view).starts_with("Starting the camera"));
        assert_eq!(v.sound, None);
        f.event(CalibrationEvent::Lost(
            "another app is using the camera".into(),
        ));
        let v = tick(&mut f, 2500).view;
        assert!(
            caption(&v).starts_with("Waiting for the camera: another app"),
            "{v:?}"
        );
        assert_eq!(dot(&v).0, MonitorId(1), "the first dot meanwhile");
        // The camera opens at last, and is named until the second dot; the
        // dots' times start at its first frame.
        f.event(opened());
        let v = tick(&mut f, 3500).view;
        assert_eq!(caption(&v), "Starting C920\nEsc cancels");
        f.event(frame(4000, Some(25.0)));
        let v = tick(&mut f, 4100).view;
        assert_eq!(
            caption(&v),
            "Look at each dot until it moves\n1 of 9 · C920 · Esc cancels"
        );
        feed(&mut f, 4200, 7000, 25.0);
        assert_eq!(
            caption(&tick(&mut f, 7100).view),
            "Look at the dot\n2 of 9 · Esc cancels"
        );
    }

    #[test]
    fn a_camera_without_a_name_is_the_camera() {
        let mut f = flow();
        f.event(CalibrationEvent::Opened {
            camera: "cam".into(),
            name: " ".into(),
            face_points: FacePoints::default(),
        });
        let v = tick(&mut f, 500).view;
        assert_eq!(caption(&v), "Starting the camera\nEsc cancels");
        f.event(frame(600, Some(25.0)));
        assert!(caption(&tick(&mut f, 700).view).ends_with("1 of 9 · Esc cancels"));
    }

    #[test]
    fn a_camera_that_never_starts_fails() {
        let mut f = flow();
        assert!(matches!(tick(&mut f, 9_000).view, View::Dot { .. }));
        assert_eq!(
            tick(&mut f, 10_001).view,
            View::Failed("the camera gave no frame in 10 s".into())
        );
        let mut f = flow();
        f.event(CalibrationEvent::Lost("no camera matches \"C920\"".into()));
        assert_eq!(
            tick(&mut f, 10_001).view,
            View::Failed("the camera didn't start: no camera matches \"C920\"".into())
        );
    }

    #[test]
    fn a_first_frame_goes_by_when_it_was_read() {
        let late = View::Failed("C920 gave no frame in 10 s".into());
        let mut f = flow();
        f.event(opened());
        f.event(frame(10_001, Some(25.0)));
        assert_eq!(tick(&mut f, 10_050).view, late);
        // Read in time, though the app reads it late.
        let mut f = flow();
        f.event(opened());
        f.event(frame(10_000, Some(25.0)));
        assert!(matches!(tick(&mut f, 10_050).view, View::Dot { .. }));
    }

    #[test]
    fn a_gap_in_the_frames_is_a_stall_though_a_frame_ends_it() {
        let mut f = flow();
        f.event(opened());
        step(&mut f, 1000, Some(25.0));
        // The app's tick is late: the frame after a 3.2 s gap is in first.
        f.event(frame(4200, Some(25.0)));
        assert_eq!(
            tick(&mut f, 4250).view,
            View::Failed("the camera stopped giving frames".into())
        );
    }

    #[test]
    fn a_camera_that_stops_fails() {
        let mut f = flow();
        f.event(opened());
        f.event(frame(1000, Some(25.0)));
        f.event(frame(1200, Some(25.0)));
        assert!(matches!(tick(&mut f, 4200).view, View::Dot { .. }));
        let v = tick(&mut f, 4201);
        assert_eq!(
            v.view,
            View::Failed("the camera stopped giving frames".into())
        );
        assert_eq!(v.sound, None);

        let mut f = flow();
        f.event(opened());
        f.event(frame(1000, Some(25.0)));
        f.event(CalibrationEvent::Lost("read failed".into()));
        // Frames after it change nothing.
        f.event(frame(1200, Some(25.0)));
        assert_eq!(
            tick(&mut f, 1300).view,
            View::Failed("the camera stopped: read failed".into())
        );
    }

    #[test]
    fn the_caption_says_when_the_face_is_lost() {
        let mut f = flow();
        f.event(opened());
        f.event(frame(1000, None));
        // The benefit of the doubt for the first half second.
        assert!(caption(&tick(&mut f, 1400).view).starts_with("Look at"));
        f.event(frame(1200, None));
        f.event(frame(1400, None));
        assert!(caption(&tick(&mut f, 1600).view).starts_with("Face not found"));
        f.event(frame(1600, Some(25.0)));
        assert!(caption(&tick(&mut f, 1650).view).starts_with("Look at"));
        f.event(frame(1800, None));
        assert!(
            caption(&tick(&mut f, 1900).view).starts_with("Look at"),
            "one miss"
        );
        assert!(caption(&tick(&mut f, 2101).view).starts_with("Face not found"));
    }

    #[test]
    fn samples_count_only_after_the_settle() {
        let mut f = flow();
        f.event(opened());
        // The first frame at 0 ms of the dots' time; settling until 1500.
        for ms in [0, 200, 1400, 1500, 1700, 2900, 3000] {
            f.event(frame(1000 + ms, Some(25.0)));
        }
        f.event(frame(1000 + 2950, None));
        let done = f.finish(1).unwrap();
        let p = &done.calibration.points;
        // 1500, 1700, 2900 and the faceless 2950 belong to the first dot.
        assert_eq!((p[0].frames, p[0].samples.len()), (4, 3));
        assert_eq!(p[0].samples[0].t_ms, 1500);
        // 3000 is past its time, and no tick has shown the second.
        assert_eq!(p[1].frames, 0);
    }

    #[test]
    fn sounds_mark_each_dots_samples() {
        let mut f = flow();
        f.event(opened());
        f.event(frame(1000, Some(25.0)));
        let mut heard = Vec::new();
        let mut ms = 1000;
        while ms < 1000 + 27_400 {
            f.event(frame(ms, Some(25.0)));
            if let Some(s) = tick(&mut f, ms).sound {
                heard.push((ms - 1000, s));
            }
            ms += 50;
        }
        assert_eq!(heard.len(), 18);
        assert_eq!(heard[0], (1500, Sound::Start));
        assert_eq!(heard[1], (3000, Sound::End));
        assert_eq!(heard[17], (27_000, Sound::End));
        // A tick that comes late plays only the newest.
        let mut f = flow();
        feed(&mut f, 1000, 7000, 25.0);
        assert_eq!(tick(&mut f, 1000 + 6100).sound, Some(Sound::End));
        assert_eq!(tick(&mut f, 1000 + 6200).sound, None);
    }

    #[test]
    fn the_calibration_keeps_where_the_face_points_came_from() {
        for face_points in [FacePoints::Facemap, FacePoints::Vision] {
            let mut f = flow();
            f.event(opened_on(face_points));
            run(&mut f, 1000);
            tick(&mut f, 1000 + 27_300);
            let done = f.finish(1).unwrap();
            assert_eq!(done.calibration.face_points, face_points);
            // Each display is told apart by its own feature.
            let report = done.report.unwrap();
            assert!(report.points.iter().all(|p| p.right_share() == Some(1.0)));
        }
    }

    #[test]
    fn a_whole_run_makes_a_calibration_and_its_report() {
        let mut f = flow();
        f.event(opened());
        run(&mut f, 1000);
        assert!(matches!(tick(&mut f, 1000 + 27_100).view, View::Dot { .. }));
        assert_eq!(tick(&mut f, 1000 + 27_300).view, View::Done);
        let done = f.finish(1_797_000_000_000).unwrap();
        let c = &done.calibration;
        assert_eq!(c.camera, "cam");
        assert_eq!(c.made_unix_ms, 1_797_000_000_000);
        let devices: Vec<&str> = c.monitors.iter().map(|m| m.device.as_str()).collect();
        assert_eq!(devices, ["dev-1", "dev-6", "dev-5"]);
        assert_eq!(c.monitors[0].x, -2000);
        assert_eq!(c.points.len(), 9);
        // 7 frames at 5 fps in each 1.5 s of samples.
        assert!(
            c.points
                .iter()
                .all(|p| p.frames == 7 && p.samples.len() == 7)
        );
        // It saves and reads back.
        assert_eq!(
            Calibration::from_json(&c.to_json().unwrap())
                .unwrap()
                .points
                .len(),
            9
        );
        let report = done.report.as_ref().unwrap();
        assert!(report.points.iter().all(|p| p.right_share() == Some(1.0)));
        let lines = done.lines();
        assert!(
            lines[0].contains(&format!("between {} and {}", the("left"), the("middle"))),
            "{lines:?}"
        );
        assert!(lines[0].contains(": plenty"), "{lines:?}");
        assert_eq!(
            lines[2],
            format!("The left {MONITOR}: centre 100%, left edge 100%, right edge 100%")
        );
        assert_eq!(lines.len(), 5, "no weak dots: {lines:?}");
    }

    #[test]
    fn a_late_tick_delays_the_next_dot_and_its_frames_go_nowhere() {
        let mut f = flow();
        f.event(opened());
        for ms in (1000..4000).step_by(200) {
            step(&mut f, ms, Some(25.0));
        }
        // The first dot's samples end at 4000, but the app is busy for a
        // second: the frames wait, read with the first dot still up.
        feed(&mut f, 4000, 4800, 25.0);
        // The next tick shows the second dot, from then.
        let v = step(&mut f, 5000, Some(25.0));
        assert!(caption(&v.view).contains("2 of 9"), "{v:?}");
        assert_eq!(v.sound, Some(Sound::End));
        for ms in (5200..8000).step_by(200) {
            step(&mut f, ms, Some(19.0));
        }
        let p = f.finish(1).unwrap().calibration.points;
        assert_eq!((p[0].frames, p[0].samples.len()), (7, 7));
        // 1.5 s after it was shown: 6600 to 7800, none of the waiting ones.
        assert_eq!(p[1].frames, 7);
        assert!(
            p[1].samples
                .iter()
                .all(|s| s.t_ms >= 5500 && (s.yaw - 19.0).abs() < 0.5),
            "{:?}",
            p[1].samples
        );
    }

    #[test]
    fn a_dots_time_starts_when_the_overlay_draws_it() {
        let mut f = flow();
        f.event(opened());
        for ms in (1000..4000).step_by(200) {
            step(&mut f, ms, Some(25.0));
        }
        // The tick at 4000 asks for the second dot; the overlay is slow.
        f.event(frame(4000, Some(25.0)));
        assert!(caption(&f.tick(t(4000)).view).contains("2 of 9"));
        // A time from before it was asked for is the first dot's.
        f.drawn(t(3900));
        for ms in (4200..6000).step_by(200) {
            f.event(frame(ms, Some(25.0)));
            let v = f.tick(t(ms));
            assert!(caption(&v.view).contains("2 of 9"));
            assert_eq!(v.sound, None, "no sound before it is drawn");
        }
        // Drawn at 6000, 2 s late: its samples start 1.5 s after that.
        f.drawn(t(6000));
        for ms in (6000..9000).step_by(200) {
            step(&mut f, ms, Some(19.0));
        }
        let p = f.finish(1).unwrap().calibration.points;
        assert_eq!(p[1].frames, 7);
        assert!(
            p[1].samples
                .iter()
                .all(|s| s.t_ms >= 6500 && (s.yaw - 19.0).abs() < 0.5),
            "{:?}",
            p[1].samples
        );
    }

    #[test]
    fn the_first_dot_drawn_after_the_first_frame_starts_then() {
        let mut f = Flow::new(&desk(), t(0), FlowTiming::DEFAULT).unwrap();
        f.event(opened());
        f.event(frame(1000, Some(25.0)));
        assert!(caption(&f.tick(t(1000)).view).contains("1 of 9"));
        f.drawn(t(2000));
        for ms in (1200..5000).step_by(200) {
            step(&mut f, ms, Some(25.0));
        }
        let p = f.finish(1).unwrap().calibration.points;
        // 3600 to 4800 from the click: 2600 to 3800 from the first frame.
        assert_eq!(p[0].frames, 7);
        assert_eq!(p[0].samples[0].t_ms, 2600);
    }

    #[test]
    fn a_dot_not_drawn_in_3_s_fails() {
        let failed = View::Failed("the dot wasn't drawn in 3 s".into());
        let mut f = Flow::new(&desk(), t(0), FlowTiming::DEFAULT).unwrap();
        assert!(matches!(f.tick(t(3000)).view, View::Dot { .. }));
        assert_eq!(f.tick(t(3001)).view, failed);
        // Drawn too late, though the app hears of it before its tick.
        let mut f = Flow::new(&desk(), t(0), FlowTiming::DEFAULT).unwrap();
        f.drawn(t(3001));
        assert_eq!(f.tick(t(3050)).view, failed);
        // Drawn in time, though the app hears of it late.
        let mut f = Flow::new(&desk(), t(0), FlowTiming::DEFAULT).unwrap();
        f.drawn(t(3000));
        assert!(matches!(f.tick(t(3050)).view, View::Dot { .. }));
    }

    #[test]
    fn a_late_tick_after_the_camera_stopped_fails_rather_than_finishes() {
        let mut f = flow();
        f.event(opened());
        run(&mut f, 1000);
        // The last frame came at 27 800; the app ticks again 3.2 s later.
        assert_eq!(
            tick(&mut f, 31_000).view,
            View::Failed("the camera stopped giving frames".into())
        );
    }

    #[test]
    fn a_loss_read_after_the_last_dot_means_no_calibration() {
        let mut f = flow();
        f.event(opened());
        run(&mut f, 1000);
        assert_eq!(tick(&mut f, 1000 + 27_300).view, View::Done);
        // Sent before the app ended the calibration, read after.
        f.event(CalibrationEvent::Lost("read failed".into()));
        assert_eq!(f.finish(1).unwrap_err(), "the camera stopped: read failed");
    }

    #[test]
    fn another_camera_after_the_first_frame_means_no_calibration() {
        let other = || CalibrationEvent::Opened {
            camera: "other".into(),
            name: "C920".into(),
            face_points: FacePoints::Facemap,
        };
        // Before the first frame, the camera opened last is the one.
        let mut f = flow();
        f.event(opened());
        f.event(other());
        run(&mut f, 1000);
        assert_eq!(tick(&mut f, 1000 + 27_300).view, View::Done);
        assert_eq!(f.finish(1).unwrap().calibration.camera, "other");
        // After it, the same camera opened again goes on.
        let mut f = flow();
        f.event(opened());
        step(&mut f, 1000, Some(0.0));
        f.event(opened());
        assert!(matches!(
            step(&mut f, 1200, Some(0.0)).view,
            View::Dot { .. }
        ));
        // Another's frames can't join the first's.
        f.event(other());
        let why = "the camera changed during it".to_owned();
        assert_eq!(
            step(&mut f, 1400, Some(0.0)).view,
            View::Failed(why.clone())
        );
        assert_eq!(f.finish(1).unwrap_err(), why);
    }

    #[test]
    fn a_monitor_with_no_face_isnt_fitted() {
        let mut f = flow();
        f.event(opened());
        let mut ms = 1000;
        while ms < 1000 + 27_000 {
            // No face at the right monitor's dots.
            let face = (ms - 1000) < 18_000;
            step(&mut f, ms, face.then_some(0.0));
            ms += 200;
        }
        let done = f.finish(1).unwrap();
        assert_eq!(done.report, Err(FitError::NoSamples(2)));
        assert_eq!(
            done.lines(),
            [format!("No face was found at {}'s dots.", the("right"))]
        );
    }

    #[test]
    fn faces_that_give_nothing_to_fit_on_arent_called_missing() {
        let mut f = flow();
        f.event(opened_on(FacePoints::Vision));
        run(&mut f, 1000);
        tick(&mut f, 1000 + 27_300);
        let mut done = f.finish(1).unwrap();
        // As if none of the right monitor's poses had a hit.
        done.report = Err(FitError::NoSamples(2));
        assert_eq!(
            done.lines(),
            [format!(
                "The faces at {}'s dots were turned too far from the camera.",
                the("right")
            )]
        );
    }

    #[test]
    fn dots_with_few_faces_are_named() {
        let mut f = flow();
        f.event(opened());
        let yaws = [25.0, 0.0, -30.0];
        let mut ms = 1000;
        let mut k = 0;
        while ms < 1000 + 27_000 {
            let i = ((ms - 1000) / 3000) as usize;
            // The right monitor's right edge finds the face 1 time in 4.
            let face = i != 8 || k % 4 == 0;
            step(&mut f, ms, face.then_some(yaws[i / 3]));
            ms += 200;
            k += 1;
        }
        let lines = f.finish(1).unwrap().lines();
        let last = lines.last().unwrap();
        assert!(
            last.starts_with(&format!(
                "The face was found in under 4 of 10 frames at {}'s right edge (",
                the("right")
            )),
            "{lines:?}"
        );
    }

    #[test]
    fn one_monitor_is_too_few() {
        assert_eq!(
            Flow::new(&desk()[..1], t(0), FlowTiming::DEFAULT).unwrap_err(),
            FlowError::TooFewMonitors(1)
        );
    }

    #[test]
    fn finishing_without_a_camera_is_an_error() {
        let f = Flow::new(&desk(), t(0), FlowTiming::DEFAULT).unwrap();
        assert!(f.finish(1).is_err());
    }

    #[test]
    fn monitors_not_side_by_side_go_by_their_numbers() {
        let mut stacked = desk();
        stacked[1].0.origin = GlobalPoint::new(0.0, -1440.0);
        let f = Flow::new(&stacked, t(0), FlowTiming::DEFAULT).unwrap();
        assert_eq!(f.names, ["display 1", "display 5", "display 6"]);
        let f = Flow::new(&desk()[..2], t(0), FlowTiming::DEFAULT).unwrap();
        assert_eq!(f.names, [the("left"), the("right")]);
    }

    #[test]
    fn retina_displays_side_by_side_go_by_their_place() {
        // The Mac's desk: a 4K display at 2 pixels a point, with the
        // MacBook's to its right, in points.
        let retina = |id: u32, x: f64, w: u32| Monitor {
            scale: 2.0,
            px_per_global: 2.0,
            ..monitor(id, x, w)
        };
        let ms = [retina(1, 0.0, 3840), retina(2, 1920.0, 2560)];
        let f = Flow::new(
            &ms.map(|m| (m, "uuid".to_owned())),
            t(0),
            FlowTiming::DEFAULT,
        )
        .unwrap();
        assert_eq!(f.names, [the("left"), the("right")]);
        // A MacBook left of a display at one pixel a point.
        let ms = [retina(1, 0.0, 2560), monitor(2, 1280.0, 1920)];
        let names = monitor_names(&ms);
        assert_eq!(names[0].1, the("left"));
        assert_eq!(names[1].1, the("right"));
        // Overlapping by more than a point, they aren't side by side.
        let ms = [retina(1, 0.0, 3840), retina(2, 1900.0, 2560)];
        let names = monitor_names(&ms);
        assert_eq!(names[0].1, "display 1");
    }

    #[test]
    fn the_trays_names_are_the_reports_in_any_order() {
        let ms: Vec<Monitor> = desk().into_iter().map(|(m, _)| m).collect();
        let names = monitor_names(&ms);
        let name = |id: u32| {
            names
                .iter()
                .find(|(m, _)| *m == MonitorId(id))
                .map(|(_, n)| n.as_str())
        };
        assert_eq!(name(1), Some(the("left").as_str()));
        assert_eq!(name(6), Some(the("middle").as_str()));
        assert_eq!(name(5), Some(the("right").as_str()));
        assert_eq!(names.len(), 3);
    }
}
