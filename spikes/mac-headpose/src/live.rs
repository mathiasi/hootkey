// SPDX-License-Identifier: GPL-3.0-or-later
//! Both candidates on the camera's frames (`live`), and on a drawn face with
//! no camera (`bench`). The log has Spike N's lines, so `headpose analyse`
//! reads it.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use hootkey_gaze::Angles;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth};
use serde_json::{Value, json};

use crate::cam::{self, Access, Camera, Listed, Want};
use crate::cost::{Cost, busy_hz, cycles, times, used};
use crate::direct::Direct;
use crate::draw::drawing;
use crate::log::{Log, now_ns, r2};
use crate::points::{P, hit};
use crate::probe::{Opts, opened};
use crate::vision::{HFOV_DEG, Read, Reader, Way};
use crate::ways::heads;

/// What the trial asks for, in turn, as run.sh's dialog says it.
const PHASES: [&str; 4] = [
    "main display",
    "other display",
    "main's top",
    "main's bottom",
];
const PHASE: Duration = Duration::from_secs(5);
/// The start of a phase, when the head still turns.
const SETTLE: Duration = Duration::from_millis(1500);

/// The ways under trial, by the names of their candidates in the log.
const WAYS: [(&str, Way); 3] = [
    ("vision-pnp", Way::PLAIN),
    ("follow-found", Way::FOUND),
    ("follow-2", Way::SECOND),
];
/// Vision's own angles come first, from the plain way's search.
const NAMES: [&str; 4] = ["vision", WAYS[0].0, WAYS[1].0, WAYS[2].0];
/// How long each way's cost is measured, after a start for its models.
const COST: Duration = Duration::from_secs(8);
const SETTLE_IN: Duration = Duration::from_secs(2);

fn r4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

/// The log's first line. The candidates' eyes are the first two points of `l`.
pub fn head(kind: &str, fps: f64, hz: f64, monitors: Value, extra: Value) -> Value {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    json!({
        "kind": kind, "version": 1, "unix": unix, "monitors": monitors, "fps": fps,
        "hfov": HFOV_DEG, "hz": hz, "preview": false, "extra": extra,
        "cands": NAMES.map(|n| json!({"n": n, "eyes": [0, 1]})),
    })
}

fn timed(model: &str, c: Cost) -> Value {
    json!([model, r4(c.ms), r4(c.cpu_ms)])
}

fn pose(a: Angles, rest: Option<([f64; 3], f64)>) -> Value {
    let mut v = json!({"yaw": r2(a.yaw), "pitch": r2(a.pitch), "roll": r2(a.roll), "t": null});
    if let Some((at, rms)) = rest {
        v["t"] = json!(at.map(r2));
        v["hit"] = json!(hit(a.yaw, a.pitch, at).map(|h| h.map(r2)));
        v["rms"] = json!(r2(rms));
    }
    v
}

/// What a way's reader made of a frame: our pose, as Spike N logs a candidate.
pub fn ours(name: &str, read: &Read) -> Value {
    let mut tm = Vec::new();
    if !read.followed {
        tm.push(timed("rects", read.rects));
    }
    let mut v = json!({"n": name, "ok": false, "nf": read.faces, "tr": read.followed});
    if let (Some(f), Some(p)) = (&read.face, &read.points) {
        let [x, y, w, h] = f.at;
        let share = |p: &P| [r4((p[0] - x) / w.max(1.0)), r4((p[1] - y) / h.max(1.0))];
        let picked = p.picked.iter().flat_map(|k| k.eyes.iter().chain(&k.points));
        tm.push(timed("landmarks", read.marks));
        v["ok"] = p.picked.is_some().into();
        v["s"] = json!(r4(f.score));
        v["b"] = json!(f.at.map(r2));
        // Our pose's own check; one that passes it and fits nothing is rare.
        v["pl"] = p.pose.is_some().into();
        v["l"] = picked.map(share).collect();
        v["all"] = p.all.iter().map(share).collect();
        v["pnp_ms"] = json!(r4(read.pnp.ms));
        v["pnp_cpu"] = json!(r4(read.pnp.cpu_ms));
        if let Some(q) = p.pose {
            v["pose"] = pose(q.angles(), Some((q.position, q.rms_px)));
        }
    }
    v["tm"] = json!(tm);
    v
}

/// Vision's own angles, which only a search gives.
pub fn own(name: &str, read: &Read) -> Value {
    let mut v =
        json!({"n": name, "ok": false, "nf": read.faces, "tm": [timed("rects", read.rects)]});
    if let Some(f) = &read.face {
        v["ok"] = true.into();
        v["s"] = json!(r4(f.score));
        v["b"] = json!(f.at.map(r2));
        v["pl"] = f.angles().is_some().into();
        v["raw"] = json!(f.raw.map(|v| v.map(r2)));
        v["pose"] = json!(f.angles().map(|a| pose(a, None)));
    }
    v
}

pub fn beep(sound: &str) {
    let sound = format!("/System/Library/Sounds/{sound}.aiff");
    if let Err(e) = std::process::Command::new("/usr/bin/afplay")
        .arg(sound)
        .spawn()
    {
        eprintln!("no sound: {e}");
    }
}

pub fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

/// A frame and when it was taken and got here, from the camera or drawn.
pub struct Shot {
    pub buf: CFRetained<CVPixelBuffer>,
    pub taken: u64,
    got: u64,
}

/// Where the frames come from: the camera, or with `--camera drawn` the drawn
/// heads at the same pace, to try the trial itself with no one there.
pub enum Source {
    Camera(Box<Camera>, Box<Listed>),
    Direct(Box<Direct>),
    Drawn {
        heads: Vec<CFRetained<CVPixelBuffer>>,
        gap: Duration,
        next: Instant,
        n: usize,
    },
}

impl Source {
    /// The camera that's asked for, or the drawn heads.
    pub fn start(o: &Opts, log: &mut Log) -> Result<Self, String> {
        if o.camera == "drawn" {
            return Ok(Self::Drawn {
                heads: heads(1)?,
                gap: Duration::from_secs_f64(1.0 / o.want.fps),
                next: Instant::now(),
                n: 0,
            });
        }
        if cam::access()? != Access::Allowed {
            return Err("the camera isn't allowed yet: run.sh permission comes first".into());
        }
        Self::open(o.find()?, o.want, log)
    }

    /// Turns the drawn head, if it's one, with a little unrest round the angles.
    pub fn turn(&mut self, yaw: f64, pitch: f64) -> Result<(), String> {
        if let Self::Drawn { heads, .. } = self {
            *heads = [
                (0.0, 0.0),
                (0.8, -0.5),
                (-0.6, 0.7),
                (0.3, 0.4),
                (-0.7, -0.6),
            ]
            .iter()
            .map(|(y, p)| drawing(Some((yaw + y, pitch + p)), 1))
            .collect::<Result<_, _>>()?;
        }
        Ok(())
    }

    /// Opens a camera the way that's wanted.
    fn open(c: Listed, want: Want, log: &mut Log) -> Result<Self, String> {
        if want.direct {
            let d = Direct::open(&c, want)?;
            log.put(
                "camera",
                json!({"name": c.shown(), "direct": d.what,
                "format": {"fps_num": want.fps, "fps_den": 1}}),
            )?;
            return Ok(Self::Direct(Box::new(d)));
        }
        let (events, _) = mpsc::channel();
        let camera = Camera::open(&c, want, &events)?;
        log.put("camera", opened(c.shown(), want, &camera))?;
        Ok(Self::Camera(Box::new(camera), Box::new(c)))
    }

    /// Closes it, and says what it really ran with.
    pub fn close(self, log: &mut Log) -> Result<Value, String> {
        Ok(match self {
            Self::Camera(camera, c) => {
                let (n, really) = (camera.counts(), camera.really(&c.device));
                camera.close();
                log.put(
                    "counts",
                    json!({"came": n.came, "late": n.late, "replaced": n.replaced}),
                )?;
                really
            }
            Self::Direct(d) => {
                log.put("counts", json!({"came": d.came()}))?;
                json!(d.what)
            }
            Self::Drawn { .. } => Value::Null,
        })
    }

    /// The next frame, or None once `left` has passed.
    pub fn next(&mut self, left: Duration) -> Result<Option<Shot>, String> {
        let frame = match self {
            Self::Camera(c, _) => c.frame(left),
            Self::Direct(d) => d.frame(left),
            Self::Drawn { .. } => None,
        };
        match self {
            Self::Camera(..) | Self::Direct(_) => {
                let Some(f) = frame else {
                    return Ok(None);
                };
                let buf = f.buffer().ok_or("a frame without pixels")?;
                Ok(Some(Shot {
                    buf,
                    taken: f.taken,
                    got: f.got,
                }))
            }
            Self::Drawn {
                heads,
                gap,
                next,
                n,
            } => {
                let wait = next.saturating_duration_since(Instant::now());
                std::thread::sleep(wait.min(left));
                if wait > left {
                    return Ok(None);
                }
                *next += *gap;
                *n += 1;
                let now = now_ns();
                Ok(Some(Shot {
                    buf: heads[*n % heads.len()].clone(),
                    taken: now,
                    got: now,
                }))
            }
        }
    }
}

/// What a stretch of frames cost this process once its models were loaded.
struct Stretch {
    /// % of a performance core.
    core: f64,
    frames: usize,
    with_pose: usize,
}

/// Reads frames for a while with one way, or only takes them.
fn stretch(src: &mut Source, hz: f64, way: Option<Way>) -> Result<Stretch, String> {
    let mut reader = way.map(|w| Reader::new(hz, w)).transpose()?;
    let began = Instant::now();
    let (mut from, mut frames, mut with_pose) = (None, 0, 0);
    while let Some(left) = (SETTLE_IN + COST).checked_sub(began.elapsed()) {
        if from.is_none() && began.elapsed() >= SETTLE_IN {
            from = Some((Instant::now(), cycles()));
        }
        let Some(shot) = autoreleasepool(|_| src.next(left))? else {
            continue;
        };
        let read = reader.as_mut().map(|r| r.read(&shot.buf)).transpose()?;
        if from.is_some() {
            frames += 1;
            with_pose +=
                usize::from(read.is_some_and(|r| r.points.is_some_and(|p| p.pose.is_some())));
        }
    }
    let (t, c) = from.ok_or("no time to measure")?;
    Ok(Stretch {
        core: (cycles() - c) as f64 / hz / t.elapsed().as_secs_f64() * 100.0,
        frames,
        with_pose,
    })
}

/// A frame's yaw and pitch by each candidate, in [`NAMES`]' order.
pub type Reads = [Option<[f64; 2]>; NAMES.len()];

/// Every way under trial, for the same frames.
pub struct Crew(Vec<Reader>);

impl Crew {
    pub fn new(hz: f64) -> Result<Self, String> {
        let readers = WAYS.iter().map(|(_, w)| Reader::new(hz, *w));
        Ok(Self(readers.collect::<Result<_, _>>()?))
    }

    /// Reads a frame with each way: its line in the log, and the angles.
    pub fn read(&mut self, shot: &Shot, seq: u64) -> Result<(Value, Reads), String> {
        let t = now_ns();
        let reads = self
            .0
            .iter_mut()
            .map(|r| r.read(&shot.buf))
            .collect::<Result<Vec<_>, _>>()?;
        let mut cands = vec![own(NAMES[0], &reads[0])];
        cands.extend(WAYS.iter().zip(&reads).map(|((n, _), r)| ours(n, r)));
        let line = json!({
            "seq": seq, "t": shot.got / 1000, "rgb_ms": 0, "pyr_ms": 0,
            "age_ms": r2((shot.got as f64 - shot.taken as f64) / 1e6),
            "wait_ms": r2(t.saturating_sub(shot.got) as f64 / 1e6), "c": cands,
        });
        let two = |a: Angles| [a.yaw, a.pitch];
        let mut out = [None; NAMES.len()];
        out[0] = reads[0].face.as_ref().and_then(|f| f.angles()).map(two);
        for (r, out) in reads.iter().zip(&mut out[1..]) {
            let pose = r.points.as_ref().and_then(|p| p.pose);
            *out = pose.map(|p| two(p.angles()));
        }
        Ok((line, out))
    }
}

/// A frame's yaw and pitch by each candidate, and the phase it's a sample of.
struct Sample {
    phase: Option<usize>,
    read: Reads,
}

/// First what each way costs on its own, then four places to look at, with
/// every way on the same frames.
pub fn live(o: &Opts) -> Result<(), String> {
    let drawn = o.camera == "drawn";
    let hz = busy_hz();
    let mut log = o.log()?;
    let extra = json!({"phases": PHASES, "phase_ms": PHASE.as_millis() as u64});
    log.put("head", head("live", o.want.fps, hz, json!([]), extra))?;
    let mut src = Source::start(o, &mut log)?;
    let began = now_ns();

    println!("\n% of a core at {} fps", o.want.fps);
    let mut alone = None;
    for (name, way) in [("camera", None)]
        .into_iter()
        .chain(WAYS.map(|(n, w)| (n, Some(w))))
    {
        let s = stretch(&mut src, hz, way)?;
        let base = *alone.get_or_insert(s.core);
        println!(
            "  {name:14} {:5.2}, {:5.2} over the camera alone; {} frames, {} with a pose",
            s.core,
            s.core - base,
            s.frames,
            s.with_pose
        );
        log.put(
            "cost",
            json!({"name": name, "core_pct": r2(s.core), "over_camera": r2(s.core - base),
                   "frames": s.frames, "with_pose": s.with_pose}),
        )?;
    }

    let mut crew = Crew::new(hz)?;
    let mut all: Vec<Sample> = Vec::new();
    for (i, name) in PHASES.iter().enumerate() {
        if !drawn {
            beep("Tink");
        }
        log.say("phase", name, json!({ "what": name }))?;
        let start = Instant::now();
        while let Some(left) = PHASE.checked_sub(start.elapsed()) {
            let Some(shot) = autoreleasepool(|_| src.next(left))? else {
                continue;
            };
            let (line, read) = crew.read(&shot, all.len() as u64)?;
            log.put("f", line)?;
            all.push(Sample {
                phase: (start.elapsed() > SETTLE).then_some(i),
                read,
            });
        }
    }
    src.close(&mut log)?;
    if !drawn {
        beep("Glass");
    }
    let secs = (now_ns() - began) as f64 / 1e9;
    let summary = json!({"secs": r2(secs), "processed": all.len()});
    log.put("end", json!({"complete": true, "summary": summary}))?;
    report(&all);
    println!("{}", log.path.display());
    Ok(())
}

/// The mean and the spread.
fn mean_sd(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    (
        m,
        (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n).sqrt(),
    )
}

fn report(all: &[Sample]) {
    println!("\nyaw and pitch, mean ± spread, on {} frames", all.len());
    for (c, name) in NAMES.iter().enumerate() {
        let with = all.iter().filter(|s| s.read[c].is_some()).count();
        println!("  {name}: an answer on {with}");
        for (i, phase) in PHASES.iter().enumerate() {
            let here: Vec<[f64; 2]> = all
                .iter()
                .filter(|s| s.phase == Some(i))
                .filter_map(|s| s.read[c])
                .collect();
            let axis = |k: usize| mean_sd(&here.iter().map(|r| r[k]).collect::<Vec<_>>());
            let ((y, ys), (p, ps)) = (axis(0), axis(1));
            println!(
                "    {phase:14} {y:6.1} ± {ys:.1}  {p:6.1} ± {ps:.1}  (n {})",
                here.len()
            );
        }
    }
}

/// `idle`: what the open camera costs this process, with its frames only
/// taken and let go. One setup a run, so that none changes the next.
pub fn idle(o: &Opts) -> Result<(), String> {
    if cam::access()? != Access::Allowed {
        return Err("the camera isn't allowed yet: run.sh permission comes first".into());
    }
    let hz = busy_hz();
    let mut log = o.log()?;
    let mut src = Source::start(o, &mut log)?;
    let mut take = |time: Duration| -> Result<_, String> {
        let until = Instant::now() + time;
        let (mut n, mut size) = (0, None);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            autoreleasepool(|_| -> Result<(), String> {
                if let Some(shot) = src.next(left)? {
                    n += 1;
                    size = Some((
                        CVPixelBufferGetWidth(&shot.buf),
                        CVPixelBufferGetHeight(&shot.buf),
                    ));
                }
                Ok(())
            })?;
        }
        Ok((n, size))
    };
    take(SETTLE_IN)?;
    // run.sh waits for this line before it looks inside.
    println!("measuring");
    let (t, u, ms) = (Instant::now(), used(), times());
    let (mut frames, mut size, mut seconds) = (0, None, Vec::new());
    // Each second on its own, which shows a cost that is only at the start.
    for _ in 0..5 {
        let (t, c) = (Instant::now(), cycles());
        let (n, s) = take(Duration::from_secs(1))?;
        frames += n;
        size = s.or(size);
        seconds.push(r2(
            (cycles() - c) as f64 / hz / t.elapsed().as_secs_f64() * 100.0
        ));
    }
    let (secs, u1, ms1) = (t.elapsed().as_secs_f64(), used(), times());
    let core = (u1.0 - u.0) as f64 / hz / secs * 100.0;
    let share = |k: usize| (ms1[k] - ms[k]) / secs / 10.0;
    let what = src.close(&mut log)?;
    println!(
        "{core:5.2}% of a core, second by second {seconds:?}; time in our code {:.2}%, in the kernel {:.2}%; {:.0} M instructions/s; {:.1} fps of {size:?}",
        share(0),
        share(1),
        (u1.1 - u.1) as f64 / secs / 1e6,
        f64::from(frames) / secs,
    );
    println!("       {what}");
    log.put(
        "idle",
        json!({"core_pct": r2(core), "seconds": seconds, "own_pct": r2(share(0)),
               "kernel_pct": r2(share(1)), "frames": frames, "secs": r2(secs), "what": what,
               "direct": o.want.direct, "hz": hz}),
    )
}

/// Vision on drawings: no camera, and no permission.
pub fn bench() -> Result<(), String> {
    let hz = busy_hz();
    println!("a busy core: {:.2} GHz", hz / 1e9);
    let mut reader = Reader::new(hz, Way::default())?;
    for (what, head) in [("an empty wall", None), ("a drawn face", Some((0.0, 0.0)))] {
        let buf = drawing(head, 1)?;
        let first = reader.read(&buf)?;
        println!(
            "\n{what}: {} faces; first frame {:.0} ms",
            first.faces, first.rects.ms
        );
        let mut read = Read::default();
        let mut costs: [Vec<Cost>; 3] = Default::default();
        for _ in 0..100 {
            read = reader.read(&buf)?;
            costs[0].push(read.rects);
            costs[1].push(read.marks);
            costs[2].push(read.pnp);
        }
        for (name, v) in ["faces", "points", "pose"].iter().zip(&costs) {
            println!(
                "  {name}: {:.2} ms, {:.2} ms of a core (medians of 100, one after the other)",
                median(v.iter().map(|c| c.ms).collect()),
                median(v.iter().map(|c| c.cpu_ms).collect())
            );
        }
        if read.face.is_none() && head.is_some() {
            println!("  no face found, so its points are read in a given box");
            let [x, y, w, h] = [244.0, 140.0, 152.0, 196.0];
            read = reader.points_in(&buf, [x, y, w, h])?;
        }
        tell(&read);
    }
    println!("\nthe drawn head turned, with our signs: yaw, pitch");
    for head in [
        (0.0, 0.0),
        (20.0, 0.0),
        (-20.0, 0.0),
        (0.0, 15.0),
        (0.0, -15.0),
    ] {
        let read = Reader::new(hz, Way::default())?.read(&*drawing(Some(head), 1)?)?;
        let shown = |a: Option<Angles>| {
            a.map_or("nothing".into(), |a| {
                format!("{:.0}, {:.0}", a.yaw, a.pitch)
            })
        };
        println!(
            "  drawn {:.0}, {:.0}: Vision {}; ours {}",
            head.0,
            head.1,
            shown(read.face.as_ref().and_then(|f| f.angles())),
            shown(read.points.and_then(|p| p.pose).map(|p| p.angles())),
        );
    }
    Ok(())
}

/// The face, and which of Vision's points each region is.
fn tell(read: &Read) {
    let Some(f) = &read.face else { return };
    println!("  box {:?}, score {:.2}", f.at.map(f64::round), f.score);
    println!(
        "  Vision's yaw, pitch, roll as given: {:?}",
        f.raw.map(|v| v.map(r2))
    );
    let Some(p) = &read.points else { return };
    let r = &p.regions;
    println!("  {} points", p.all.len());
    for (name, v) in [
        ("leftEye", &r.eyes[0]),
        ("rightEye", &r.eyes[1]),
        ("noseCrest", &r.crest),
        ("nose", &r.nose),
        ("outerLips", &r.lips),
        ("faceContour", &r.contour),
    ] {
        let at: Vec<String> = v
            .iter()
            .map(|p| format!("{:.0},{:.0}", p[0], p[1]))
            .collect();
        println!("  {name} ({}): {}", v.len(), at.join(" "));
    }
    if let Some(k) = &p.picked {
        let names = [
            "left eye outer",
            "left eye inner",
            "right eye inner",
            "right eye outer",
            "nose tip",
            "mouth left",
            "mouth right",
            "chin",
            "nose root",
            "nose base",
        ];
        for (n, p) in names.iter().zip(k.points) {
            println!("  {n}: {:.0},{:.0}", p[0], p[1]);
        }
    }
    match p.pose {
        Some(q) => println!("  our pose: {:?}, misfit {:.1} px", q.angles(), q.rms_px),
        None => println!("  no pose of ours"),
    }
}
