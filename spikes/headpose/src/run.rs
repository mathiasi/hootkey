// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs the camera and the candidates, and the passes.
//!
//! - The reader thread opens the C920 as D-063 says (Media Foundation,
//!   exclusive, 640×480 YUY2 at 10 fps), turns each frame into RGB and
//!   hands it on. If the model thread is still busy, the frame is dropped
//!   and counted.
//! - The model thread runs every candidate on the frame, each model on one
//!   thread, solves the pose, and writes one line of numbers. Then it
//!   hands the buffer back. With the preview on, it also draws the frame
//!   with the landmarks for the preview window.
//! - Frames never leave memory. The log holds numbers only: per frame and
//!   candidate, whether a face was found, its box, the landmarks in
//!   face-box coordinates, the pose, and the times.

use std::fs::OpenOptions;
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cam::{self, Cam, Config, Marks, Read};
use crate::cand::{self, Candidate, Timing};
use crate::convert::{self, to_rgb};
use crate::cycles::{ms_between, now_us, own_cycles, thread_cycles};
use crate::img::{Pyramid, Rgb};
use crate::pnp::{self, Camera, Pose};
use crate::ui::{self, Cmd, MonitorInfo, Ui};

pub struct Opts {
    pub device: String,
    pub fps: u32,
    pub cands: Vec<String>,
    pub models: PathBuf,
    pub preview: bool,
    /// The camera's horizontal field of view at 640×480, degrees: an
    /// assumption, not a calibration.
    pub hfov: f64,
    pub hz: f64,
    pub log_dir: PathBuf,
    pub setup: Value,
}

/// Lines to the log file, from any thread.
#[derive(Clone)]
pub struct Log {
    tx: Sender<Value>,
    /// Set by the writer at its first failed write: the run should stop.
    broken: Arc<AtomicBool>,
}

/// The log's writer thread: its result says whether every line was written.
pub type Writer = JoinHandle<Result<(), String>>;

impl Log {
    /// A new file per run: `kind-unixsecs.jsonl`, or with `-1`, `-2` … if a
    /// run in the same second already has that name. Never overwrites one.
    pub fn open(dir: &Path, kind: &str) -> Result<(Log, PathBuf, Writer), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut found = None;
        for i in 0..100 {
            let name = if i == 0 {
                format!("{kind}-{secs}.jsonl")
            } else {
                format!("{kind}-{secs}-{i}.jsonl")
            };
            let path = dir.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => {
                    found = Some((f, path));
                    break;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        let (f, path) = found.ok_or_else(|| format!("{}: no free log name", dir.display()))?;
        let (tx, rx) = channel::<Value>();
        let broken = Arc::new(AtomicBool::new(false));
        let br = broken.clone();
        let h = std::thread::spawn(move || {
            let mut w = BufWriter::new(f);
            let mut err = None;
            for v in rx {
                if err.is_none() {
                    let r = serde_json::to_writer(&mut w, &v)
                        .map_err(|e| e.to_string())
                        .and_then(|()| w.write_all(b"\n").map_err(|e| e.to_string()));
                    err = r.err();
                    if err.is_some() {
                        br.store(true, Ordering::SeqCst);
                    }
                }
                // The end line is the last: a thread still holding the log
                // (a camera read that never returned) can't keep it open.
                if v["k"] == "end" {
                    break;
                }
            }
            match err {
                Some(e) => Err(e),
                None => w.flush().map_err(|e| e.to_string()),
            }
        });
        Ok((Log { tx, broken }, path, h))
    }

    pub fn put(&self, v: Value) {
        let _ = self.tx.send(v);
    }

    /// Whether a write has failed; nothing after it is recorded.
    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::SeqCst)
    }
}

struct RgbFrame {
    seq: u64,
    /// QPC µs when the read returned the frame.
    t: i64,
    rgb_ms: f64,
    buf: Vec<u8>,
}

pub struct Counters {
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    /// Buffers the camera returned that weren't a whole frame.
    pub rejected: AtomicU64,
    pub errors: AtomicU64,
    pub processed: AtomicU64,
}

/// Why a run failed, as opposed to Esc stopping it: the first fault wins.
type Fault = Arc<Mutex<Option<String>>>;

fn set_fault(f: &Fault, why: String) {
    if let Ok(mut g) = f.lock() {
        g.get_or_insert(why);
    }
}

fn reader(
    cfg: Config,
    tx: SyncSender<RgbFrame>,
    pool: Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    fault: Fault,
    c: Arc<Counters>,
    log: Log,
) {
    // Dropped last, after the camera is closed or failed to open.
    let _com = match cam::init_thread() {
        Ok(g) => g,
        Err(e) => {
            log.put(json!({"k": "camera-error", "t": now_us(), "err": e}));
            set_fault(&fault, format!("COM didn't start: {e}"));
            stop.store(true, Ordering::SeqCst);
            return;
        }
    };
    let (ntx, nrx) = channel();
    let mut marks = Marks::start();
    let mut cam: Box<dyn Cam> = match crate::mf::Mf::open(&cfg, ntx, &mut marks) {
        Ok(m) => Box::new(m),
        Err(e) => {
            log.put(json!({"k": "camera-error", "t": now_us(), "err": e}));
            eprintln!("camera: {e}");
            set_fault(&fault, format!("camera didn't open: {e}"));
            stop.store(true, Ordering::SeqCst);
            return;
        }
    };
    log.put(json!({"k": "camera", "t": now_us(), "format": cam.format(), "open_ms": marks.steps}));
    let mut seq = 0u64;
    while !stop.load(Ordering::SeqCst) {
        let mut out: Option<RgbFrame> = None;
        let mut bad: Option<String> = None;
        let r = cam.read(&mut |f| {
            if let Err(e) = f.check() {
                bad = Some(e);
                return;
            }
            let t = now_us();
            let mut buf = pool.try_recv().unwrap_or_default();
            to_rgb(f, &mut buf);
            out = Some(RgbFrame {
                seq,
                t,
                rgb_ms: ms_between(t, now_us()),
                buf,
            });
        });
        // Not a whole frame: counted and logged, and the next may be fine.
        if let Some(e) = bad {
            c.rejected.fetch_add(1, Ordering::Relaxed);
            log.put(json!({"k": "frame-rejected", "t": now_us(), "err": e}));
        }
        match r {
            Ok(Read::Frame) => {
                if let Some(fr) = out {
                    seq += 1;
                    c.frames.fetch_add(1, Ordering::Relaxed);
                    match tx.try_send(fr) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => {
                            c.dropped.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                }
            }
            Ok(Read::Nothing) => {}
            Err(e) => {
                c.errors.fetch_add(1, Ordering::Relaxed);
                log.put(json!({"k": "read-error", "t": now_us(), "err": e}));
                if e.terminal() {
                    // The reader may not be called again after these.
                    set_fault(&fault, format!("camera stopped: {e}"));
                    stop.store(true, Ordering::SeqCst);
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        while let Ok(n) = nrx.try_recv() {
            log.put(json!({"k": "note", "t": n.at_us, "what": n.what}));
        }
    }
    while let Ok(n) = nrx.try_recv() {
        log.put(json!({"k": "note", "t": n.at_us, "what": n.what}));
    }
    let mut marks = Marks::start();
    match cam.close(&mut marks) {
        Ok(()) => log.put(json!({"k": "camera-closed", "t": now_us(), "close_ms": marks.steps})),
        Err(e) => {
            log.put(json!({"k": "camera-close-error", "t": now_us(), "err": e, "close_ms": marks.steps}));
            set_fault(&fault, format!("camera didn't close cleanly: {e}"));
        }
    }
}

fn r4(v: f32) -> f64 {
    (f64::from(v) * 10_000.0).round() / 10_000.0
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Colours for the preview's marks, BGR, one per candidate.
const COLOURS: [[u8; 3]; 5] = [
    [0, 255, 255],
    [255, 128, 0],
    [0, 255, 0],
    [255, 0, 255],
    [0, 128, 255],
];

fn mark(bgr: &mut [u8], w: usize, h: usize, x: f32, y: f32, c: [u8; 3]) {
    // Mirrored, as a mirror shows you.
    let xm = w as f32 - 1.0 - x;
    // Only a mark that can touch the frame; NaN fails too. Checked before
    // the casts, which saturate on far-off points.
    if !(xm > -2.0 && xm < w as f32 + 1.0 && y > -2.0 && y < h as f32 + 1.0) {
        return;
    }
    for dy in -1i32..=1 {
        for dx in -1i32..=1 {
            let (px, py) = (xm as i32 + dx, y as i32 + dy);
            if px >= 0 && py >= 0 && (px as usize) < w && (py as usize) < h {
                let i = (py as usize * w + px as usize) * 3;
                bgr[i..i + 3].copy_from_slice(&c);
            }
        }
    }
}

fn preview(
    rgb: &Rgb,
    outs: &[(String, Option<cand::Face>, Option<Pose>, Vec<Timing>)],
) -> ui::Preview {
    let (w, h) = (rgb.w, rgb.h);
    let mut bgr = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let s = (y * w + (w - 1 - x)) * 3;
            let d = (y * w + x) * 3;
            bgr[d] = rgb.px[s + 2];
            bgr[d + 1] = rgb.px[s + 1];
            bgr[d + 2] = rgb.px[s];
        }
    }
    let mut lines = Vec::new();
    for (i, (name, face, pose, tm)) in outs.iter().enumerate() {
        let c = COLOURS[i % COLOURS.len()];
        let ms: f64 = tm.iter().map(|t| t.cpu_ms).sum();
        match (face, pose) {
            (Some(f), p) => {
                for q in &f.pts {
                    mark(&mut bgr, w, h, q[0], q[1], c);
                }
                let a = p.map(|p| pnp::angles(&p.r));
                lines.push(match a {
                    Some(a) => format!(
                        "{name}: yaw {:+.1} pitch {:+.1} roll {:+.1}  {ms:.1} ms",
                        a.yaw, a.pitch, a.roll
                    ),
                    None => format!("{name}: face, no pose  {ms:.1} ms"),
                });
            }
            (None, _) => lines.push(format!("{name}: no face  {ms:.1} ms")),
        }
    }
    ui::Preview { w, h, bgr, lines }
}

#[allow(clippy::too_many_arguments)]
fn worker(
    rx: Receiver<RgbFrame>,
    pool: Sender<Vec<u8>>,
    mut cands: Vec<Box<dyn Candidate>>,
    cam_model: Camera,
    ui: Option<Arc<Ui>>,
    c: Arc<Counters>,
    log: Log,
    hz: f64,
) {
    let mut pyr = Pyramid {
        levels: vec![Rgb::default()],
    };
    let mut prev: Vec<Option<Pose>> = vec![None; cands.len()];
    for fr in rx {
        pyr.levels[0] = Rgb {
            w: 640,
            h: 480,
            px: fr.buf,
        };
        let t0 = now_us();
        pyr.build(3);
        let pyr_ms = ms_between(t0, now_us());
        let mut outs = Vec::with_capacity(cands.len());
        let mut rec = Vec::with_capacity(cands.len());
        for (k, cd) in cands.iter_mut().enumerate() {
            let mut tm = Vec::new();
            let res = cd.run(&pyr, &mut tm);
            let mut v = json!({"n": cd.name()});
            let mut pose_out = None;
            let mut face_out = None;
            match res {
                Err(e) => {
                    v["err"] = json!(e);
                    prev[k] = None;
                }
                Ok(None) => {
                    v["ok"] = json!(false);
                    prev[k] = None;
                }
                Ok(Some(f)) => {
                    let plaus = cand::plausible(&f, cd.eyes());
                    let t1 = now_us();
                    let c1 = thread_cycles();
                    // A face that fails the check gives no pose, and doesn't
                    // seed the next frame's solve.
                    let p = if plaus {
                        cand::pose(cd.as_ref(), &f, &cam_model, prev[k].as_ref())
                    } else {
                        None
                    };
                    let pnp_ms = ms_between(t1, now_us());
                    let pnp_cpu = (thread_cycles() - c1) as f64 / hz * 1000.0;
                    let (bx, by, bw, bh) =
                        (f.bbox[0], f.bbox[1], f.bbox[2].max(1.0), f.bbox[3].max(1.0));
                    v["ok"] = json!(true);
                    v["s"] = json!(r4(f.score));
                    if let Some(pr) = f.presence {
                        v["pr"] = json!(r4(pr));
                    }
                    if let Some(n) = f.n_faces {
                        v["nf"] = json!(n);
                    }
                    v["b"] = json!([
                        r2(f64::from(bx)),
                        r2(f64::from(by)),
                        r2(f64::from(bw)),
                        r2(f64::from(bh))
                    ]);
                    v["l"] = json!(
                        f.pts
                            .iter()
                            .map(|q| [r4((q[0] - bx) / bw), r4((q[1] - by) / bh)])
                            .collect::<Vec<_>>()
                    );
                    v["pl"] = json!(plaus);
                    if !f.det_kps.is_empty() {
                        v["dk"] = json!(
                            f.det_kps
                                .iter()
                                .map(|q| [r4((q[0] - bx) / bw), r4((q[1] - by) / bh)])
                                .collect::<Vec<_>>()
                        );
                    }
                    if let Some(d) = f.direct {
                        v["dp"] = json!(d.map(|x| r2(f64::from(x))));
                    }
                    if f.tracked {
                        v["tr"] = json!(true);
                    }
                    if let Some(iou) = f.track_iou {
                        v["ti"] = json!(r4(iou));
                    }
                    v["pnp_ms"] = json!(r2(pnp_ms * 100.0) / 100.0);
                    v["pnp_cpu"] = json!(r2(pnp_cpu * 100.0) / 100.0);
                    if let Some(p) = p {
                        let a = pnp::angles(&p.r);
                        v["pose"] = json!({
                            "yaw": r2(a.yaw), "pitch": r2(a.pitch), "roll": r2(a.roll),
                            "t": p.t.map(r2), "hit": pnp::hit(&p).map(|h| h.map(r2)),
                            "rms": r2(p.rms), "it": p.iters,
                        });
                        pose_out = Some(p);
                    }
                    prev[k] = pose_out;
                    face_out = Some(f);
                }
            }
            v["tm"] = json!(
                tm.iter()
                    .map(|t| json!([
                        t.model,
                        r2(t.ms * 100.0) / 100.0,
                        r2(t.cpu_ms * 100.0) / 100.0
                    ]))
                    .collect::<Vec<_>>()
            );
            rec.push(v);
            outs.push((cd.name().to_string(), face_out, pose_out, tm));
        }
        log.put(json!({
            "k": "f", "seq": fr.seq, "t": fr.t, "rgb_ms": r2(fr.rgb_ms * 100.0) / 100.0,
            "pyr_ms": r2(pyr_ms * 100.0) / 100.0,
            "wait_ms": r2(ms_between(fr.t, t0)), "c": rec,
        }));
        c.processed.fetch_add(1, Ordering::Relaxed);
        if let Some(ui) = &ui {
            ui.preview(preview(pyr.base(), &outs));
        }
        let buf = std::mem::take(&mut pyr.levels[0].px);
        let _ = pool.send(buf);
    }
}

pub struct Pipeline {
    stop: Arc<AtomicBool>,
    fault: Fault,
    reader: Option<JoinHandle<()>>,
    worker: Option<JoinHandle<()>>,
    pub counters: Arc<Counters>,
    log: Log,
    started: Instant,
    cycles0: u64,
    hz: f64,
}

impl Pipeline {
    pub fn start(
        o: &Opts,
        cands: Vec<Box<dyn Candidate>>,
        ui: Option<Arc<Ui>>,
        log: Log,
    ) -> Pipeline {
        let stop = Arc::new(AtomicBool::new(false));
        let fault: Fault = Arc::new(Mutex::new(None));
        let counters = Arc::new(Counters {
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            processed: AtomicU64::new(0),
        });
        let (ftx, frx) = sync_channel::<RgbFrame>(1);
        let (ptx, prx) = channel::<Vec<u8>>();
        let cfg = Config {
            device: o.device.clone(),
            width: 640,
            height: 480,
            fps: o.fps,
        };
        let cam_model = Camera::from_hfov(640.0, 480.0, o.hfov);
        let r = {
            let (stop, fault, c, log) =
                (stop.clone(), fault.clone(), counters.clone(), log.clone());
            std::thread::spawn(move || reader(cfg, ftx, prx, stop, fault, c, log))
        };
        let wk = {
            let (c, log, hz) = (counters.clone(), log.clone(), o.hz);
            std::thread::spawn(move || worker(frx, ptx, cands, cam_model, ui, c, log, hz))
        };
        Pipeline {
            stop,
            fault,
            reader: Some(r),
            worker: Some(wk),
            counters,
            log,
            started: Instant::now(),
            cycles0: own_cycles(),
            hz: o.hz,
        }
    }

    /// The camera failed, or the log can't be written: the run should stop.
    pub fn failed(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.log.broken()
    }

    /// Stops reading, closes the camera, and gives the process's share of a
    /// core over the run, and the fault if the run failed.
    ///
    /// The camera's read is synchronous, and Spike M saw one never return
    /// when a shared reader opened beside it. So the threads get
    /// `STOP_WAIT` to finish; one that hasn't is left behind as a fault, the
    /// camera unclosed, and the run ends anyway. The process's exit releases
    /// the camera.
    pub fn stop(mut self) -> (Value, Option<String>) {
        const STOP_WAIT: Duration = Duration::from_secs(5);
        let secs = self.started.elapsed().as_secs_f64();
        let cyc = own_cycles() - self.cycles0;
        self.stop.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + STOP_WAIT;
        for (h, what) in [
            (self.reader.take(), "camera"),
            (self.worker.take(), "model"),
        ] {
            let Some(h) = h else { continue };
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !h.is_finished() {
                set_fault(
                    &self.fault,
                    format!(
                        "the {what} thread didn't stop within {} s",
                        STOP_WAIT.as_secs()
                    ),
                );
            } else if h.join().is_err() {
                set_fault(&self.fault, format!("the {what} thread panicked"));
            }
        }
        // A run that reached the models with no frame measured nothing.
        if self.counters.processed.load(Ordering::Relaxed) == 0 {
            set_fault(&self.fault, "no frame reached the models".into());
        }
        let fault = self.fault.lock().ok().and_then(|g| g.clone());
        let c = &self.counters;
        let summary = json!({
            "secs": r2(secs),
            "frames": c.frames.load(Ordering::Relaxed),
            "dropped": c.dropped.load(Ordering::Relaxed),
            "rejected": c.rejected.load(Ordering::Relaxed),
            "processed": c.processed.load(Ordering::Relaxed),
            "read_errors": c.errors.load(Ordering::Relaxed),
            "process_core_pct": r2(cyc as f64 / self.hz / secs * 100.0),
            "fault": fault,
        });
        (summary, fault)
    }
}

/// Ends a run: the log's last line, then whether it all went as asked.
/// Esc gives "stopped early"; a camera or thread fault says what failed;
/// a log that couldn't be written fails too.
fn finish(
    log: Log,
    writer: Writer,
    path: PathBuf,
    ok: bool,
    summary: Value,
    fault: Option<String>,
) -> Result<PathBuf, String> {
    let complete = ok && fault.is_none();
    log.put(json!({"k": "end", "t": now_us(), "complete": complete, "summary": summary}));
    drop(log);
    let written = match writer.join() {
        Ok(r) => r,
        Err(_) => Err("the log's writer panicked".into()),
    };
    eprintln!("{summary}");
    if let Err(e) = written {
        return Err(format!(
            "{}: not all of the log was written: {e}",
            path.display()
        ));
    }
    if let Some(f) = fault {
        return Err(format!("{f}; what was recorded is in {}", path.display()));
    }
    if !ok {
        return Err(format!(
            "stopped early; what was recorded is in {}",
            path.display()
        ));
    }
    Ok(path)
}

/// Waits, and returns false if Esc was pressed or the camera failed.
fn wait(ms: u64, p: &Pipeline) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        if ui::esc_down() || p.failed() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    true
}

/// Small xorshift, so a pass's order can be logged and replayed by its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

pub const POINTS: [(&str, f64, f64); 5] = [
    ("centre", 0.5, 0.5),
    ("left", 0.06, 0.5),
    ("right", 0.94, 0.5),
    ("top", 0.5, 0.08),
    ("bottom", 0.5, 0.92),
];

pub const POSTURES: [(&str, &str); 3] = [
    ("sit", "Sit as you usually do."),
    ("back", "Lean back in your chair."),
    ("in", "Lean in towards the screens."),
];

/// The dots of one posture: every monitor's five points, shuffled so that
/// the dot always moves to another monitor.
fn order(rng: &mut Rng, n_mon: usize) -> Vec<(usize, usize)> {
    let mut v: Vec<(usize, usize)> = (0..n_mon)
        .flat_map(|m| (0..POINTS.len()).map(move |p| (m, p)))
        .collect();
    if n_mon < 2 {
        rng.shuffle(&mut v);
        return v;
    }
    loop {
        rng.shuffle(&mut v);
        if v.windows(2).all(|w| w[0].0 != w[1].0) {
            return v;
        }
    }
}

fn point(m: &MonitorInfo, p: usize) -> (i32, i32) {
    let (_, fx, fy) = POINTS[p];
    let [l, t, r, b] = m.rect;
    (
        l + ((r - l) as f64 * fx).round() as i32,
        t + ((b - t) as f64 * fy).round() as i32,
    )
}

pub fn header(
    kind: &str,
    o: &Opts,
    mons: &[MonitorInfo],
    cands: &[Box<dyn Candidate>],
    extra: Value,
) -> Value {
    let when = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    json!({
        "k": "head", "kind": kind, "version": 1, "unix": when, "t": now_us(),
        "monitors": mons, "setup": o.setup, "fps": o.fps, "hfov": o.hfov, "hz": o.hz,
        "preview": o.preview,
        "cands": cands.iter().map(|c| json!({
            "n": c.name(), "pnp_idx": c.pnp_idx(), "eyes": [c.eyes().0, c.eyes().1],
            "model3d": c.model3d(),
        })).collect::<Vec<_>>(),
        "extra": extra,
    })
}

/// A pass: in each posture, a dot on every monitor's centre and four
/// edges. Each dot stays `settle_ms + sample_ms`.
pub fn pass(
    o: &Opts,
    cands: Vec<Box<dyn Candidate>>,
    settle_ms: u64,
    sample_ms: u64,
    postures: &[usize],
) -> Result<PathBuf, String> {
    let mons = ui::monitors();
    if mons.is_empty() {
        return Err("no monitors".into());
    }
    let seed = (now_us() as u64) | 1;
    let ui = Arc::new(Ui::start(o.preview)?);
    let (log, path, writer) = Log::open(&o.log_dir, "pass")?;
    log.put(header(
        "pass",
        o,
        &mons,
        &cands,
        json!({"settle_ms": settle_ms, "sample_ms": sample_ms, "seed": seed,
               "points": POINTS.map(|p| json!([p.0, p.1, p.2])),
               "postures": postures.iter().map(|&i| POSTURES[i].0).collect::<Vec<_>>()}),
    ));
    let p = Pipeline::start(o, cands, o.preview.then(|| ui.clone()), log.clone());
    let primary = mons.iter().find(|m| m.primary).unwrap_or(&mons[0]).clone();
    let mut rng = Rng(seed);
    let mut ui_fault = None;
    let mut ok = wait(1500, &p);
    'postures: for (k, &pi) in postures.iter().enumerate() {
        if !ok {
            break;
        }
        let (pname, say) = POSTURES[pi];
        for s in (1..=8).rev() {
            ui.send(Cmd::Banner {
                rect: primary.rect,
                lines: vec![
                    format!("Posture {} of {}: {say}", k + 1, postures.len()),
                    "Look at each red dot as you naturally would, until it moves.".into(),
                    format!("Starts in {s} s. Esc stops."),
                ],
            });
            if !wait(1000, &p) {
                ok = false;
                break 'postures;
            }
        }
        ui.send(Cmd::HideBanner);
        ui::beep(880, 120);
        for (m, pt) in order(&mut rng, mons.len()) {
            let (x, y) = point(&mons[m], pt);
            let Some(left) = show(
                &ui,
                &log,
                &mut ui_fault,
                &mons,
                x,
                y,
                settle_ms + sample_ms,
                || json!({"posture": pname, "mon": m, "pt": POINTS[pt].0}),
            ) else {
                ok = false;
                break 'postures;
            };
            if !wait(left, &p) {
                ok = false;
                break 'postures;
            }
        }
        ui.send(Cmd::HideDot);
        log.put(json!({"k": "posture-end", "t": now_us(), "posture": pname}));
    }
    // A change during the last dot came after its check.
    if ok && !layout_kept(&log, &mut ui_fault, &mons) {
        ok = false;
    }
    ui.send(Cmd::HideDot);
    ui.send(Cmd::HideBanner);
    // No dot from here: frames the camera still returns belong to none.
    log.put(json!({"k": "dots-end", "t": now_us()}));
    let (summary, fault) = p.stop();
    ui::beep(660, 200);
    finish(log, writer, path, ok, summary, ui_fault.or(fault))
}

/// The run's monitor numbers are the start's layout: if Windows has moved
/// the monitors since, a dot could land on another one. True if they are
/// where they were and no display change came; if not, logs the layout and
/// sets the fault.
fn layout_kept(log: &Log, fault: &mut Option<String>, mons: &[MonitorInfo]) -> bool {
    let now = ui::monitors();
    if now == mons && !ui::display_changed() {
        return true;
    }
    log.put(json!({"k": "monitors-changed", "t": now_us(), "monitors": now}));
    fault.get_or_insert_with(|| "the monitors changed during the run".into());
    false
}

/// Shows a dot and logs its step at the time DwmFlush returned, and gives
/// the ms left of `ms` from then. None, with the fault set and logged, if
/// the dot wasn't shown or the monitors changed.
#[allow(clippy::too_many_arguments)]
fn show(
    ui: &Ui,
    log: &Log,
    fault: &mut Option<String>,
    mons: &[MonitorInfo],
    x: i32,
    y: i32,
    ms: u64,
    step: impl Fn() -> Value,
) -> Option<u64> {
    if !layout_kept(log, fault, mons) {
        return None;
    }
    let queued = now_us();
    match ui.show_dot(x, y, Duration::from_secs(2)) {
        // When DwmFlush returned, not when the panel lit: that wasn't
        // measured. Logged as the step's `t`, as in the earlier logs.
        Ok(flushed) => {
            let mut v = step();
            v["k"] = json!("step");
            v["t"] = json!(flushed);
            v["queued"] = json!(queued);
            v["x"] = json!(x);
            v["y"] = json!(y);
            log.put(v);
            let gone = (now_us() - flushed).max(0) as u64 / 1000;
            Some(ms.saturating_sub(gone))
        }
        Err(e) => {
            log.put(json!({"k": "dot-error", "t": now_us(), "err": e}));
            *fault = Some(e);
            None
        }
    }
}

/// The trials: a dot on each monitor's centre in turn, `rounds` times,
/// with the banner's words, then the same without (the control).
pub fn trial(
    o: &Opts,
    cands: Vec<Box<dyn Candidate>>,
    what: &str,
    say: &str,
    dot_ms: u64,
    rounds: usize,
) -> Result<PathBuf, String> {
    let mons = ui::monitors();
    if mons.is_empty() {
        return Err("no monitors".into());
    }
    let ui = Arc::new(Ui::start(o.preview)?);
    let (log, path, writer) = Log::open(&o.log_dir, &format!("trial-{what}"))?;
    log.put(header(
        "trial",
        o,
        &mons,
        &cands,
        json!({"what": what, "dot_ms": dot_ms, "rounds": rounds}),
    ));
    let p = Pipeline::start(o, cands, o.preview.then(|| ui.clone()), log.clone());
    let primary = mons.iter().find(|m| m.primary).unwrap_or(&mons[0]).clone();
    let mut ui_fault = None;
    let mut ok = wait(1500, &p);
    for (phase, words) in [
        (what, say),
        ("control", "Now as usual: nothing in the way."),
    ] {
        if !ok {
            break;
        }
        for s in (1..=6).rev() {
            ui.send(Cmd::Banner {
                rect: primary.rect,
                lines: vec![
                    words.to_string(),
                    "Then look at each red dot.".into(),
                    format!("Starts in {s} s. Esc stops."),
                ],
            });
            if !wait(1000, &p) {
                ok = false;
                break;
            }
        }
        ui.send(Cmd::HideBanner);
        ui::beep(880, 120);
        for _ in 0..rounds {
            for (m, mon) in mons.iter().enumerate() {
                if !ok {
                    break;
                }
                let (x, y) = point(mon, 0);
                ok = match show(
                    &ui,
                    &log,
                    &mut ui_fault,
                    &mons,
                    x,
                    y,
                    dot_ms,
                    || json!({"posture": phase, "mon": m, "pt": "centre"}),
                ) {
                    Some(left) => wait(left, &p),
                    None => false,
                };
            }
        }
        ui.send(Cmd::HideDot);
    }
    // A change during the last dot came after its check.
    if ok && !layout_kept(&log, &mut ui_fault, &mons) {
        ok = false;
    }
    ui.send(Cmd::HideDot);
    ui.send(Cmd::HideBanner);
    // No dot from here: frames the camera still returns belong to none.
    log.put(json!({"k": "dots-end", "t": now_us()}));
    let (summary, fault) = p.stop();
    ui::beep(660, 200);
    finish(log, writer, path, ok, summary, ui_fault.or(fault))
}

/// Runs for `secs` with no dots: for the preview, and for the cost of a
/// candidate alone with a face in view.
pub fn live(o: &Opts, cands: Vec<Box<dyn Candidate>>, secs: f64) -> Result<PathBuf, String> {
    let mons = ui::monitors();
    let ui = if o.preview {
        Some(Arc::new(Ui::start(true)?))
    } else {
        None
    };
    let (log, path, writer) = Log::open(&o.log_dir, "live")?;
    log.put(header("live", o, &mons, &cands, json!({"secs": secs})));
    let p = Pipeline::start(o, cands, ui.clone(), log.clone());
    let ok = wait((secs * 1000.0) as u64, &p);
    let (summary, fault) = p.stop();
    finish(log, writer, path, ok, summary, fault)
}

#[allow(unused)]
fn _uses(_: &Mutex<()>, _: convert::Pix) {}
