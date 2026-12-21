// SPDX-License-Identifier: GPL-3.0-or-later
//! The options, and the commands `list`, `times` and `watch`. `live` and
//! `bench` are in `live.rs`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use serde_json::{Value, json};

use crate::cam::{self, Access, Camera, Frame, Listed, Pixels, Want, code};
use crate::choose;
use crate::cmio;
use crate::live;
use crate::log::{Log, ms_since, now_ns, r2};
use crate::minute;
use crate::pass;
use crate::scroll;
use crate::share;
use crate::sizes;
use crate::source;
use crate::tap;
use crate::tilt::Curve;
use crate::ways;

const USAGE: &str = "usage: mac-headpose list
       mac-headpose times --log DIR [--rounds N] [CAMERA]
       mac-headpose watch --log DIR --commands FILE [CAMERA]
       mac-headpose live --log DIR [CAMERA]
       mac-headpose pass --log DIR [--postures sit,back,in] [--unseen yes] [CAMERA]
       mac-headpose look --log DIR
       mac-headpose cost --log DIR --name SETUP [--secs 60] [--camera-fps 30] [CAMERA]
       mac-headpose share --log DIR --commands FILE [CAMERA]
       mac-headpose sizes --log DIR [CAMERA]
       mac-headpose source --log DIR --commands FILE [CAMERA]
       mac-headpose scroll --log DIR [--secs 60] [--fps 5] [--dead 5] [--speed 2000] [--unseen yes] [CAMERA]
       mac-headpose idle --log DIR [--pixels nv12|native|nothing] [CAMERA]
       mac-headpose ways --log DIR [--rounds N] [--fps 5] [--name WAY,WAY]
       mac-headpose bench
CAMERA: [--camera NAME|built-in] [--size 640x480] [--fps 5]
        [--via coremediaio|avfoundation], for live and idle";

/// How long a first frame, or the camera's release, is waited for.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long `times` reads each time it has the camera open.
const READ: Duration = Duration::from_secs(3);
/// How often `watch` looks at the states and the commands.
const EVERY: Duration = Duration::from_millis(100);
/// How often `watch` sums up the frames.
const SUM: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct Opts {
    command: String,
    pub camera: String,
    pub want: Want,
    pub rounds: u32,
    /// For `way` and `ways`.
    pub name: Option<String>,
    /// For `pass`: some of the postures, and panels that can't be seen.
    pub postures: Option<String>,
    pub unseen: bool,
    /// For `cost`: how long it measures. For `scroll`: when it ends by itself.
    pub secs: u64,
    /// For `scroll`: how a tilt becomes a speed.
    pub curve: Curve,
    pub log: Option<PathBuf>,
    pub commands: Option<PathBuf>,
}

impl Opts {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let (command, rest) = args.split_first().ok_or(USAGE)?;
        let mut o = Self {
            command: command.clone(),
            // The user's camera for this spike (M4, open question 8).
            camera: "StreamCam".into(),
            want: Want {
                size: (640, 480),
                fps: 5.0,
                camera_fps: None,
                keep: false,
                pixels: Pixels::Nv12,
                direct: true,
            },
            rounds: 5,
            name: None,
            postures: None,
            unseen: false,
            secs: 60,
            curve: Curve::default(),
            log: None,
            commands: None,
        };
        let (pairs, odd) = rest.as_chunks::<2>();
        if !odd.is_empty() {
            return Err(USAGE.into());
        }
        for [key, v] in pairs {
            let bad = || format!("{key} {v}: not understood\n{USAGE}");
            match key.as_str() {
                "--camera" => o.camera.clone_from(v),
                "--size" => {
                    let (w, h) = v.split_once('x').ok_or_else(bad)?;
                    o.want.size = (w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?);
                }
                "--fps" => {
                    o.want.fps = v
                        .parse()
                        .ok()
                        .filter(|f| (0.5..=60.0).contains(f))
                        .ok_or_else(bad)?;
                }
                "--pixels" => {
                    o.want.pixels = match v.as_str() {
                        "nv12" => Pixels::Nv12,
                        "native" => Pixels::Native,
                        "nothing" => Pixels::Nothing,
                        _ => return Err(bad()),
                    }
                }
                "--via" => {
                    o.want.direct = match v.as_str() {
                        "avfoundation" => false,
                        "coremediaio" => true,
                        _ => return Err(bad()),
                    }
                }
                "--rounds" => o.rounds = v.parse().map_err(|_| bad())?,
                "--postures" => o.postures = Some(v.clone()),
                "--secs" => {
                    o.secs = v
                        .parse()
                        .ok()
                        .filter(|s| (1..=600).contains(s))
                        .ok_or_else(bad)?;
                }
                "--camera-fps" => {
                    o.want.camera_fps = Some(
                        v.parse()
                            .ok()
                            .filter(|f| (0.5..=60.0).contains(f))
                            .ok_or_else(bad)?,
                    );
                }
                "--dead" => {
                    o.curve.dead = v
                        .parse()
                        .ok()
                        .filter(|d| (0.0..o.curve.full).contains(d))
                        .ok_or_else(bad)?;
                }
                "--speed" => {
                    o.curve.most = v
                        .parse()
                        .ok()
                        .filter(|s| (100.0..=20_000.0).contains(s))
                        .ok_or_else(bad)?;
                }
                "--unseen" => o.unseen = v == "yes",
                "--name" => o.name = Some(v.clone()),
                "--log" => o.log = Some(v.into()),
                "--commands" => o.commands = Some(v.into()),
                _ => return Err(bad()),
            }
        }
        Ok(o)
    }

    pub fn log(&self) -> Result<Log, String> {
        let dir = self.log.as_deref().ok_or("--log DIR is missing")?;
        Log::open(dir, &self.command)
    }

    pub fn find(&self) -> Result<Listed, String> {
        let mut all = cam::list()?;
        let names: Vec<_> = all.iter().map(|c| (c.kind, c.name.as_str())).collect();
        let i = choose::camera(&names, &self.camera)
            .ok_or_else(|| format!("no camera matches {:?}", self.camera))?;
        Ok(all.swap_remove(i))
    }
}

pub fn run(o: &Opts) -> Result<(), String> {
    match o.command.as_str() {
        "list" => list(),
        "times" => times(o),
        "watch" => watch(o),
        "live" => live::live(o),
        "idle" => live::idle(o),
        "pass" => pass::pass(o),
        "look" => pass::look(o),
        "cost" => minute::cost(o),
        "share" => share::share(o),
        "sizes" => sizes::sizes(o),
        "source" => source::source(o),
        "scroll" => scroll::scroll(o),
        "bench" => live::bench(),
        "ways" => ways::ways(o),
        "way" => ways::way(o),
        _ => Err(USAGE.into()),
    }
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn list() -> Result<(), String> {
    println!("Camera permission: {}", cam::access()?.name());
    println!(
        "Info.plist says why it wants the camera: {}",
        yes(cam::says_why())
    );
    println!("May control the whole Mac: {}", yes(tap::allowed()));
    for c in cam::list()? {
        // SAFETY: a plain getter.
        let other = unsafe { c.device.isInUseByAnotherApplication() };
        let running = c.cmio().and_then(cmio::running);
        println!(
            "\n{} ({}): in use by another app: {}; running anywhere: {}",
            c.shown(),
            c.kind.name(),
            yes(other),
            running.map_or("not known", yes)
        );
        for (f, effects) in c.formats.iter().zip(c.reactions()) {
            let rates: Vec<String> = f
                .rates
                .iter()
                .map(|&(low, high)| {
                    if high - low < 0.01 {
                        format!("{high:.2}")
                    } else {
                        format!("{low:.2}-{high:.2}")
                    }
                })
                .collect();
            println!(
                "  {}x{} {}  {} fps{}",
                f.width,
                f.height,
                code(f.pixels),
                rates.join(", "),
                if effects {
                    "; macOS may add reactions"
                } else {
                    ""
                }
            );
        }
    }
    Ok(())
}

/// The camera's line in the log: what was asked for and how opening went.
pub fn opened(name: &str, want: Want, c: &Camera) -> Value {
    let steps: serde_json::Map<_, _> = c
        .steps
        .iter()
        .map(|&(k, ms)| (k.to_string(), json!(r2(ms))))
        .collect();
    json!({
        "name": name,
        "want": [want.size.0, want.size.1, want.fps],
        "format": {
            "width": c.format.width, "height": c.format.height,
            "pixels": code(c.format.pixels), "fps": r2(c.picked.fps),
            // As Spike N's analysis reads it.
            "fps_num": c.picked.fps, "fps_den": 1,
        },
        "open_ms": steps,
    })
}

/// Frames seen so far: their spacing by the camera's own stamps, and how old
/// each was when it got here.
#[derive(Default)]
struct Seen {
    n: u64,
    last: Option<u64>,
    gaps: Vec<f64>,
    ages: Vec<f64>,
}

impl Seen {
    fn add(&mut self, f: &Frame) {
        self.n += 1;
        if let Some(last) = self.last.replace(f.taken) {
            self.gaps.push(f.taken.saturating_sub(last) as f64 / 1e6);
        }
        self.ages.push((f.got as f64 - f.taken as f64) / 1e6);
    }

    fn fps(&self) -> Option<f64> {
        let mean = self.gaps.iter().sum::<f64>() / self.gaps.len() as f64;
        (mean > 0.0).then(|| r2(1000.0 / mean))
    }

    fn json(&self) -> Value {
        json!({
            "n": self.n, "fps": self.fps(),
            "gap_ms": middle_and_most(&self.gaps), "age_ms": middle_and_most(&self.ages),
        })
    }
}

/// The median and the largest.
fn middle_and_most(v: &[f64]) -> Option<[f64; 2]> {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    Some([r2(*s.get(s.len() / 2)?), r2(*s.last()?)])
}

fn looked(f: &Frame) -> Value {
    f.look().map_or(Value::Null, |l| {
        json!({"width": l.width, "height": l.height, "pixels": code(l.pixels), "black": l.black})
    })
}

fn times(o: &Opts) -> Result<(), String> {
    if cam::access()? != Access::Allowed {
        return Err("the camera isn't allowed yet: run.sh permission comes first".into());
    }
    let c = o.find()?;
    let id = c.cmio().ok_or("CoreMediaIO doesn't list this camera")?;
    let mut log = o.log()?;
    let (events, heard) = mpsc::channel();
    for round in 1..=o.rounds {
        // Read by another app, its release can't be seen, and its first frame
        // would come from a camera that already runs.
        if cmio::running(id) != Some(false) {
            return Err("another app reads the camera, or CoreMediaIO can't tell".into());
        }
        let t0 = now_ns();
        let camera = Camera::open(&c, o.want, &events)?;
        let first = camera.frame(PATIENCE).ok_or("no frame in 10 s")?;
        let first_ms = ms_since(t0);
        let look = looked(&first);
        let mut seen = Seen::default();
        seen.add(&first);
        drop(first);
        let until = Instant::now() + READ;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if let Some(f) = camera.frame(left) {
                seen.add(&f);
            }
        }
        let counts = camera.counts();
        let mut v = opened(c.shown(), o.want, &camera);
        let t1 = now_ns();
        let stop_ms = camera.close();
        let off_ms = released(id, t1)?;
        v["round"] = round.into();
        v["first_ms"] = json!(r2(first_ms));
        v["first"] = look;
        v["frames"] = seen.json();
        v["late"] = counts.late.into();
        v["stop_ms"] = json!(r2(stop_ms));
        v["off_ms"] = json!(r2(off_ms));
        let what = format!(
            "round {round}: first frame {first_ms:.0} ms; {} fps; stopped in {stop_ms:.0} ms, \
             off after {off_ms:.0} ms",
            seen.fps().map_or("?".into(), |f| format!("{f:.1}"))
        );
        log.say("times", &what, v)?;
        while let Ok(e) = heard.try_recv() {
            log.put("event", json!({"what": e}))?;
        }
        thread::sleep(Duration::from_secs(1));
    }
    println!("{}", log.path.display());
    Ok(())
}

/// The ms from `since` until no app reads the camera.
fn released(id: u32, since: u64) -> Result<f64, String> {
    while cmio::running(id) != Some(false) {
        if ms_since(since) > PATIENCE.as_secs_f64() * 1000.0 {
            return Err("the camera still runs 10 s after it was closed".into());
        }
        thread::sleep(Duration::from_millis(2));
    }
    Ok(ms_since(since))
}

/// What `watch` looks at, logged when it changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    access: Access,
    /// Another app uses the camera, by AVFoundation.
    other: bool,
    /// Any app does, by CoreMediaIO.
    anywhere: Option<bool>,
    /// Our session says it runs; None when it isn't open.
    ours: Option<bool>,
}

impl State {
    fn now(c: &Listed, id: Option<u32>, open: Option<&Camera>) -> Result<Self, String> {
        Ok(Self {
            access: cam::access()?,
            // SAFETY: a plain getter.
            other: unsafe { c.device.isInUseByAnotherApplication() },
            anywhere: id.and_then(cmio::running),
            ours: open.map(Camera::running),
        })
    }

    fn text(&self) -> String {
        format!(
            "permission {}; another app uses it: {}; running anywhere: {}; our session: {}",
            self.access.name(),
            yes(self.other),
            self.anywhere.map_or("not known", yes),
            self.ours
                .map_or("closed", |r| if r { "runs" } else { "stopped" })
        )
    }

    fn json(&self) -> Value {
        json!({
            "access": self.access.name(), "other": self.other,
            "anywhere": self.anywhere, "ours": self.ours,
        })
    }
}

struct Watch<'a> {
    o: &'a Opts,
    camera: Listed,
    id: Option<u32>,
    log: Log,
    events: Sender<String>,
    open: Option<Camera>,
    seen: Seen,
    look: Value,
    asked: Option<Receiver<bool>>,
}

fn watch(o: &Opts) -> Result<(), String> {
    let commands = o.commands.as_deref().ok_or("--commands FILE is missing")?;
    let camera = o.find()?;
    let (events, heard) = mpsc::channel();
    let mut w = Watch {
        o,
        id: camera.cmio(),
        camera,
        log: o.log()?,
        events,
        open: None,
        seen: Seen::default(),
        look: Value::Null,
        asked: None,
    };
    let start = json!({"name": w.camera.shown(), "says_why": cam::says_why()});
    w.log
        .say("start", &format!("watching {}", w.camera.shown()), start)?;
    let (mut state, mut done, mut summed) = (None, 0, Instant::now());
    // Each turn has a pool of its own, or what the frameworks autorelease
    // would stay until the thread ends.
    while autoreleasepool(|_| -> Result<bool, String> {
        for c in lines(commands, &mut done) {
            w.log
                .say("command", &format!("== {c}"), json!({ "what": c }))?;
            if c == "quit" {
                w.close()?;
                return Ok(false);
            }
            w.command(&c)?;
        }
        if let Some(yes) = w.asked.as_ref().and_then(|r| r.try_recv().ok()) {
            w.asked = None;
            let what = format!("the answer to macOS's question: {yes}");
            w.log.say("answer", &what, json!({ "yes": yes }))?;
        }
        while let Ok(e) = heard.try_recv() {
            w.log.say("event", &e, json!({ "what": e }))?;
        }
        let now = State::now(&w.camera, w.id, w.open.as_ref())?;
        if state.replace(now) != Some(now) {
            w.log.say("state", &now.text(), now.json())?;
        }
        if summed.elapsed() >= SUM {
            summed = Instant::now();
            w.sum_up()?;
        }
        w.read_for(EVERY);
        Ok(true)
    })? {}
    Ok(())
}

/// The whole lines of `file` after the first `done`. Once the file is gone, so
/// is whoever gave the commands, and the app must not wait for more.
pub fn lines(file: &Path, done: &mut usize) -> Vec<String> {
    let text = match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return vec!["quit".into()],
        text => text.unwrap_or_default(),
    };
    // A line still being written has no end yet.
    let whole = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
    let new: Vec<String> = whole.lines().skip(*done).map(String::from).collect();
    *done += new.len();
    new
}

impl Watch<'_> {
    fn command(&mut self, c: &str) -> Result<(), String> {
        match c {
            "ask" => match cam::ask() {
                Ok(r) => self.asked = Some(r),
                Err(e) => self.failed("ask", &e)?,
            },
            "open" => {
                self.close()?;
                match Camera::open(&self.camera, self.o.want, &self.events) {
                    Ok(open) => {
                        let v = opened(self.camera.shown(), self.o.want, &open);
                        let ms: f64 = open.steps.iter().map(|s| s.1).sum();
                        self.log.say("open", &format!("opened in {ms:.0} ms"), v)?;
                        self.seen = Seen::default();
                        self.look = Value::Null;
                        self.open = Some(open);
                    }
                    Err(e) => self.failed("open", &e)?,
                }
            }
            "close" => self.close()?,
            _ => self.failed(c, "not a command")?,
        }
        Ok(())
    }

    fn failed(&mut self, step: &str, why: &str) -> Result<(), String> {
        self.log.say(
            "failed",
            &format!("{step} failed: {why}"),
            json!({"step": step, "why": why}),
        )
    }

    fn close(&mut self) -> Result<(), String> {
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        let ms = open.close();
        self.log.say(
            "close",
            &format!("closed in {ms:.0} ms"),
            json!({ "stop_ms": r2(ms) }),
        )
    }

    /// Reads frames for `time`, or waits as long with no camera open.
    fn read_for(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match &self.open {
                Some(open) => {
                    if let Some(f) = open.frame(left) {
                        self.seen.add(&f);
                        self.look = looked(&f);
                    }
                }
                None => thread::sleep(left),
            }
        }
    }

    fn sum_up(&mut self) -> Result<(), String> {
        let Some(open) = &self.open else {
            return Ok(());
        };
        let c = open.counts();
        let seen = std::mem::take(&mut self.seen);
        let look = std::mem::take(&mut self.look);
        let what = format!(
            "{} frames in 2 s, {} fps, newest {look}",
            seen.n,
            seen.fps().map_or("?".into(), |f| format!("{f:.1}")),
        );
        let mut v = seen.json();
        v["newest"] = look;
        v["total"] =
            json!({"came": c.came, "late": c.late, "kept": c.kept, "replaced": c.replaced});
        self.log.say("frames", &what, v)
    }
}
