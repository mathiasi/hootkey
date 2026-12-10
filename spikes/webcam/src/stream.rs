// SPDX-License-Identifier: GPL-3.0-or-later
//! One process reading the camera: `stream` and `probe`.
//!
//! A reader thread owns the camera: it opens it, reads, converts and drops
//! each frame, and closes it. The main thread reports: the open's steps, the
//! first frame, a status line every so often, the cycles of a steady window,
//! and the close. Frames are kept to about `--keep-fps` by time; each kept
//! frame is converted to grey, and every 10th to RGB as well.

use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::cam::{self, Backend, CamError, Config, Format, Marks, Note, Read};
use crate::convert::{self, Pix};
use crate::cycles::{self, Snap, ms_between, now_us};
use crate::stats::{Out, Spread, spread};

#[derive(Default)]
struct Counters {
    frames_in: AtomicU64,
    frames_kept: AtomicU64,
    read_errors: AtomicU64,
    nothing: AtomicU64,
    last_frame_us: AtomicI64,
}

enum Msg {
    Opened {
        format: Format,
        steps: Vec<(String, f64)>,
        t0: i64,
    },
    OpenFailed {
        error: CamError,
        steps: Vec<(String, f64)>,
        t0: i64,
    },
    FirstFrame {
        at: i64,
        pix: Pix,
        width: usize,
        height: usize,
    },
    Note(Note),
    ReadError(CamError),
    Closed {
        steps: Vec<(String, f64)>,
        start: i64,
        end: i64,
        error: Option<CamError>,
    },
    Done(FrameStats),
}

#[derive(serde::Serialize, Default)]
struct FrameStats {
    grey_ms: Option<Spread>,
    rgb_ms: Option<Spread>,
    gap_ms: Option<Spread>,
    bad_frames: u64,
}

struct Session {
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    rx: Receiver<Msg>,
    handle: Option<JoinHandle<()>>,
}

fn reader(cfg: Config, keep_fps: f64, stop: Arc<AtomicBool>, c: Arc<Counters>, tx: Sender<Msg>) {
    cam::init_thread(cfg.backend);
    let (ntx, nrx) = channel::<Note>();
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for n in nrx {
                if tx.send(Msg::Note(n)).is_err() {
                    break;
                }
            }
        });
    }
    let mut marks = cam::Marks::start();
    let t0 = marks.t0;
    let mut camera = match cam::open(&cfg, ntx, &mut marks) {
        Ok(c) => c,
        Err(error) => {
            let _ = tx.send(Msg::OpenFailed {
                error,
                steps: marks.steps,
                t0,
            });
            return;
        }
    };
    let _ = tx.send(Msg::Opened {
        format: camera.format(),
        steps: marks.steps,
        t0,
    });

    // Keep a frame when it's due, with 15% slack for jitter. After a gap
    // longer than a period, the next frame is due at once, so a missed slot
    // is made up by at most one frame, never a burst. The write-up's runs
    // used this rule.
    let period_us = (1e6 / keep_fps) as i64;
    let slack_us = period_us * 15 / 100;
    let mut due: Option<i64> = None;
    let mut last_in = None::<i64>;
    let (mut grey, mut rgb) = (Vec::new(), Vec::new());
    let (mut grey_us, mut rgb_us, mut gaps) = (Vec::new(), Vec::new(), Vec::new());
    let mut bad = 0u64;
    let mut first_sent = false;
    let mut errors_sent = 0;
    while !stop.load(Ordering::Relaxed) {
        let r = camera.read(&mut |f| {
            let now = now_us();
            c.frames_in.fetch_add(1, Ordering::Relaxed);
            c.last_frame_us.store(now, Ordering::Relaxed);
            if let Some(prev) = last_in {
                gaps.push(ms_between(prev, now) as f32);
            }
            last_in = Some(now);
            if f.check().is_err() {
                bad += 1;
                return;
            }
            // The first frame that passes the check, which pair waits for.
            if !first_sent {
                first_sent = true;
                let _ = tx.send(Msg::FirstFrame {
                    at: now,
                    pix: f.pix,
                    width: f.width,
                    height: f.height,
                });
            }
            if due.is_some_and(|d| now < d - slack_us) {
                return;
            }
            due = Some(due.map_or(now + period_us, |d| (d + period_us).max(now)));
            let k = c.frames_kept.fetch_add(1, Ordering::Relaxed);
            let a = now_us();
            convert::to_grey(f, &mut grey);
            std::hint::black_box(&grey);
            let b = now_us();
            grey_us.push((b - a) as f32 / 1000.0);
            if k % 10 == 0 {
                convert::to_rgb(f, &mut rgb);
                std::hint::black_box(&rgb);
                rgb_us.push((now_us() - b) as f32 / 1000.0);
            }
        });
        match r {
            Ok(Read::Frame) => {}
            Ok(Read::Nothing) => {
                c.nothing.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                c.read_errors.fetch_add(1, Ordering::Relaxed);
                if errors_sent < 5 {
                    errors_sent += 1;
                    let _ = tx.send(Msg::ReadError(e));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    let mut marks = Marks::start();
    let start = marks.t0;
    let error = camera.close(&mut marks).err();
    let _ = tx.send(Msg::Closed {
        steps: marks.steps,
        start,
        end: now_us(),
        error,
    });
    let opt = |v: &Vec<f32>| (!v.is_empty()).then(|| spread(v));
    let _ = tx.send(Msg::Done(FrameStats {
        grey_ms: opt(&grey_us),
        rgb_ms: opt(&rgb_us),
        gap_ms: opt(&gaps),
        bad_frames: bad,
    }));
}

impl Session {
    fn start(cfg: &Config, keep_fps: f64) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(Counters::default());
        let (tx, rx) = channel();
        let handle = {
            let (cfg, stop, counters) = (cfg.clone(), stop.clone(), counters.clone());
            std::thread::spawn(move || reader(cfg, keep_fps, stop, counters, tx))
        };
        Self {
            stop,
            counters,
            rx,
            handle: Some(handle),
        }
    }
}

pub struct StreamArgs {
    pub cfg: Config,
    /// Seconds of steady reading; 0 with `handshake`: until a line on stdin.
    pub seconds: f64,
    pub reopen: bool,
    pub handshake: bool,
    pub status_ms: u64,
    pub hz: Option<f64>,
    pub keep_fps: f64,
    /// Ends the reading when this file appears, as a line on stdin would.
    pub stop_file: Option<std::path::PathBuf>,
}

/// The stop file's appearance, polled every 100 ms.
fn stop_file(path: std::path::PathBuf) -> Receiver<()> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        while !path.exists() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = tx.send(());
    });
    rx
}

/// Lines on stdin, for the handshake.
fn stdin_lines() -> Receiver<()> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            if line.is_err() || tx.send(()).is_err() {
                break;
            }
        }
    });
    rx
}

fn steps_json(steps: &[(String, f64)]) -> serde_json::Value {
    json!(
        steps
            .iter()
            .map(|(n, ms)| json!([n, (ms * 100.0).round() / 100.0]))
            .collect::<Vec<_>>()
    )
}

/// Runs one session; `last` decides whether it waits for the handshake
/// before closing. Returns whether the camera opened, and whether a line on
/// stdin or the stop file ended the reading.
fn session(
    a: &StreamArgs,
    out: &Out,
    hz: f64,
    n: u32,
    seconds: f64,
    last: bool,
    go: Option<&Receiver<()>>,
) -> (bool, bool) {
    let s = Session::start(&a.cfg, a.keep_fps);
    let begun = Instant::now();
    let mut opened_at: Option<Instant> = None;
    let mut first_at: Option<Instant> = None;
    let mut c0: Option<Snap> = None;
    let mut ok = true;
    let mut got_go = false;
    let status = Duration::from_millis(a.status_ms.max(50));
    let mut next_status = Instant::now() + status;
    let handle_msg = |m: Msg,
                      opened_at: &mut Option<Instant>,
                      first_at: &mut Option<Instant>,
                      ok: &mut bool| match m {
        Msg::Opened { format, steps, t0 } => {
            *opened_at = Some(Instant::now());
            out.value(&json!({"event": "opened", "session": n, "t0_us": t0, "format": format, "steps": steps_json(&steps)}));
        }
        Msg::OpenFailed { error, steps, t0 } => {
            *ok = false;
            out.value(&json!({"event": "open_failed", "session": n, "t0_us": t0, "at_us": now_us(), "error": error, "steps": steps_json(&steps)}));
        }
        Msg::FirstFrame {
            at,
            pix,
            width,
            height,
        } => {
            *first_at = Some(Instant::now());
            out.value(&json!({"event": "first_frame", "session": n, "at_us": at, "pix": pix, "width": width, "height": height}));
        }
        Msg::Note(note) => out
            .value(&json!({"event": "note", "session": n, "at_us": note.at_us, "what": note.what})),
        Msg::ReadError(e) => {
            out.value(&json!({"event": "read_error", "session": n, "at_us": now_us(), "error": e}))
        }
        Msg::Closed { .. } | Msg::Done(_) => unreachable!("handled after stop"),
    };
    let mut pending = Vec::new();
    loop {
        let mut wait = next_status.saturating_duration_since(Instant::now());
        if a.stop_file.is_some() {
            // Nothing wakes this loop when the stop file appears, so look
            // at least every 100 ms, as often as the file is polled.
            wait = wait.min(Duration::from_millis(100));
        }
        match s.rx.recv_timeout(wait) {
            Ok(m @ (Msg::Closed { .. } | Msg::Done(_))) => {
                pending.push(m);
                break; // the reader ended by itself
            }
            Ok(m) => handle_msg(m, &mut opened_at, &mut first_at, &mut ok),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !ok {
            break;
        }
        if Instant::now() >= next_status {
            next_status += status;
            let c = &s.counters;
            let last_frame = c.last_frame_us.load(Ordering::Relaxed);
            out.value(&json!({
                "event": "status", "session": n, "at_us": now_us(),
                "frames_in": c.frames_in.load(Ordering::Relaxed),
                "frames_kept": c.frames_kept.load(Ordering::Relaxed),
                "read_errors": c.read_errors.load(Ordering::Relaxed),
                "nothing": c.nothing.load(Ordering::Relaxed),
                "last_frame_age_ms": (last_frame > 0).then(|| ms_between(last_frame, now_us()).round()),
            }));
        }
        // The steady window starts 2 s after the first frame, or 5 s after
        // opening if no frame came.
        if c0.is_none() {
            let from = first_at
                .map(|t| t + Duration::from_secs(2))
                .or(opened_at.map(|t| t + Duration::from_secs(5)));
            if from.is_some_and(|t| Instant::now() >= t) {
                c0 = Some(cycles::snap());
            }
        }
        if let Some(rx) = go
            && rx.try_recv().is_ok()
        {
            got_go = true;
        }
        let timed_out =
            seconds > 0.0 && c0.is_some_and(|c| ms_between(c.at_us, now_us()) >= seconds * 1000.0);
        if timed_out || got_go || begun.elapsed() > Duration::from_secs(600) {
            break;
        }
    }
    let c1 = cycles::snap();
    let frames_kept = s.counters.frames_kept.load(Ordering::Relaxed);
    let frames_in = s.counters.frames_in.load(Ordering::Relaxed);
    if let Some(c0) = c0 {
        let share = cycles::share(&c0, &c1, hz);
        let secs = share.seconds;
        out.value(
            &json!({"event": "steady", "session": n, "cycles": share, "hz": hz,
            "frames_in_total": frames_in, "frames_kept_total": frames_kept,
            "seconds": secs}),
        );
    }
    if last
        && let Some(rx) = go
        && ok
        && !got_go
    {
        out.value(&json!({"event": "ready_to_close", "session": n, "at_us": now_us()}));
        let _ = rx.recv();
    }
    let stop_at = now_us();
    s.stop.store(true, Ordering::Relaxed);
    // Close, with a watchdog: a reader stuck in a read can't close.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut closed = false;
    let mut queue = pending.into_iter();
    loop {
        let m = match queue.next() {
            Some(m) => m,
            None => match s
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(m) => m,
                Err(_) => break,
            },
        };
        match m {
            Msg::Closed {
                steps,
                start,
                end,
                error,
            } => {
                closed = true;
                out.value(&json!({"event": "closed", "session": n, "stop_us": stop_at,
                    "start_us": start, "end_us": end, "close_ms": ms_between(start, end),
                    "steps": steps_json(&steps), "error": error}));
            }
            Msg::Done(stats) => {
                out.value(&json!({"event": "frames", "session": n, "stats": stats,
                    "frames_in": s.counters.frames_in.load(Ordering::Relaxed),
                    "frames_kept": s.counters.frames_kept.load(Ordering::Relaxed),
                    "read_errors": s.counters.read_errors.load(Ordering::Relaxed)}));
                break;
            }
            other => handle_msg(other, &mut opened_at, &mut first_at, &mut ok),
        }
    }
    if ok && !closed {
        out.value(&json!({"event": "close_stuck", "session": n, "at_us": now_us()}));
        std::process::exit(3);
    }
    let mut s = s;
    if let Some(h) = s.handle.take() {
        let _ = h.join();
    }
    (ok, got_go)
}

pub fn stream(a: StreamArgs, out: &Out) -> i32 {
    let hz = match cycles::hz(a.hz) {
        Ok(hz) => hz,
        Err(e) => {
            out.value(&json!({"event": "error", "error": e}));
            return 2;
        }
    };
    out.value(
        &json!({"event": "start", "backend": a.cfg.backend, "device": a.cfg.device,
        "width": a.cfg.width, "height": a.cfg.height, "fps": a.cfg.fps, "keep_fps": a.keep_fps,
        "hz": hz, "pid": std::process::id()}),
    );
    let go = match &a.stop_file {
        Some(f) => Some(stop_file(f.clone())),
        None => a.handshake.then(stdin_lines),
    };
    let (mut ok, stopped) = session(&a, out, hz, 1, a.seconds, !a.reopen, go.as_ref());
    // Told to stop: no second session, which would take the camera again.
    // That holds for a stop during the pause before it, too. The stop file
    // is looked at itself, as its poller may not have seen it yet.
    if ok && a.reopen && !stopped {
        std::thread::sleep(Duration::from_secs(1));
        let stop_pending = go.as_ref().is_some_and(|rx| rx.try_recv().is_ok())
            || a.stop_file.as_ref().is_some_and(|f| f.exists());
        if !stop_pending {
            ok = session(&a, out, hz, 2, 3.0, true, go.as_ref()).0;
        }
    }
    out.value(&json!({"event": "end", "at_us": now_us()}));
    i32::from(!ok)
}

pub struct ProbeArgs {
    pub cfg: Config,
    pub wait_go: bool,
    pub retry_ms: u64,
    pub seconds: f64,
}

/// Another app opening the camera: after "go" on stdin, open and read the
/// first frame, retrying every 50 ms until `retry_ms` has passed.
pub fn probe(a: ProbeArgs, out: &Out) -> i32 {
    cam::init_thread(a.cfg.backend);
    if a.cfg.backend == Backend::Mf {
        let _ = crate::mf::startup();
    }
    if a.wait_go {
        out.value(&json!({"event": "probe_ready", "at_us": now_us()}));
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
    }
    // A stuck read must not hang the parent. The watchdog starts with the
    // camera work, after "go": the wait for it is the parent's to bound.
    let limit = Duration::from_millis(a.retry_ms)
        + Duration::from_secs_f64(a.seconds)
        + Duration::from_secs(10);
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        println!("{}", json!({"event": "probe_stuck", "at_us": now_us()}));
        std::process::exit(4);
    });
    let go = now_us();
    let mut attempts = 0u32;
    let mut errors: Vec<CamError> = Vec::new();
    let (tx, _rx) = channel::<Note>();
    loop {
        attempts += 1;
        let mut marks = Marks::start();
        let attempt_at = marks.t0;
        match cam::open(&a.cfg, tx.clone(), &mut marks) {
            Err(e) => {
                if errors
                    .last()
                    .is_none_or(|l| l.code != e.code || l.step != e.step)
                {
                    errors.push(e);
                }
            }
            Ok(mut camera) => {
                let opened = now_us();
                let mut first = None;
                let mut frames = 0u64;
                let mut read_err = None;
                // Only frames that pass the check count: a sample with no
                // usable picture isn't the camera working.
                let until = Instant::now() + Duration::from_secs(3);
                while first.is_none() && Instant::now() < until {
                    let mut valid = false;
                    match camera.read(&mut |f| valid = f.check().is_ok()) {
                        Ok(Read::Frame) if valid => first = Some(now_us()),
                        Ok(_) => {}
                        Err(e) => {
                            read_err = Some(e);
                            break;
                        }
                    }
                }
                if let Some(first) = first {
                    let t = Instant::now();
                    while t.elapsed().as_secs_f64() < a.seconds {
                        let mut valid = false;
                        if let Ok(Read::Frame) = camera.read(&mut |f| valid = f.check().is_ok())
                            && valid
                        {
                            frames += 1;
                        }
                    }
                    let mut cm = Marks::start();
                    let close_err = camera.close(&mut cm).err();
                    out.value(&json!({"event": "probe_result", "ok": true, "backend": a.cfg.backend,
                        "go_us": go, "attempts": attempts, "errors": errors,
                        "attempt_us": attempt_at, "opened_us": opened, "first_frame_us": first,
                        "open_ms": ms_between(attempt_at, opened), "first_frame_ms": ms_between(attempt_at, first),
                        "frames_after_first": frames, "seconds": a.seconds,
                        "close_ms": ms_between(cm.t0, now_us()), "close_error": close_err}));
                    return 0;
                }
                let mut cm = Marks::start();
                let _ = camera.close(&mut cm);
                let e = read_err.unwrap_or_else(|| CamError::new("read", "no-frame-3s", ""));
                if errors
                    .last()
                    .is_none_or(|l| l.code != e.code || l.step != e.step)
                {
                    errors.push(e);
                }
            }
        }
        // No attempt starts after the deadline: give up now if the next
        // one, 50 ms on, would.
        if ms_between(go, now_us()) + 50.0 > a.retry_ms as f64 {
            out.value(
                &json!({"event": "probe_result", "ok": false, "backend": a.cfg.backend,
                "go_us": go, "attempts": attempts, "errors": errors, "gave_up_us": now_us()}),
            );
            return 1;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
