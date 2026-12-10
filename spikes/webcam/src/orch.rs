// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs that need more than one process: `bench` (cost, open and release
//! times per backend and size) and `pair` (one backend reading while
//! another tries to open the camera, in every order). Each child is this
//! same binary; its JSON lines come back on stdout and are logged here,
//! tagged with the run.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cam::Backend;
use crate::cycles::{self, ms_between, now_us};
use crate::stats::{Out, spread};

pub struct Kid {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    pub lines: Vec<Value>,
}

pub fn spawn(args: &[String]) -> Result<Kid, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(l) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&l)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    Ok(Kid {
        stdin: child.stdin.take(),
        child,
        rx,
        lines: Vec::new(),
    })
}

fn is(v: &Value, event: &str) -> bool {
    v.get("event").and_then(Value::as_str) == Some(event)
}

impl Kid {
    /// Logs lines until one is `event`, which it returns; None on timeout
    /// or when the child ends first.
    pub fn until(
        &mut self,
        event: &str,
        timeout: Duration,
        out: &Out,
        tag: &Value,
    ) -> Option<Value> {
        let end = Instant::now() + timeout;
        loop {
            match self
                .rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(v) => {
                    out.value(&json!({"run": tag, "line": v}));
                    self.lines.push(v.clone());
                    if is(&v, event) {
                        return Some(v);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    /// Logs whatever comes for `d`.
    pub fn drain(&mut self, d: Duration, out: &Out, tag: &Value) {
        let end = Instant::now() + d;
        loop {
            match self
                .rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(v) => {
                    out.value(&json!({"run": tag, "line": v}));
                    self.lines.push(v);
                }
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    return;
                }
            }
        }
    }

    pub fn go(&mut self) {
        if let Some(s) = self.stdin.as_mut() {
            let _ = writeln!(s, "go");
            let _ = s.flush();
        }
    }

    /// Logs until the child's output ends; kills it after `timeout`.
    pub fn finish(&mut self, timeout: Duration, out: &Out, tag: &Value) -> bool {
        let end = Instant::now() + timeout;
        loop {
            match self
                .rx
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(v) => {
                    out.value(&json!({"run": tag, "line": v}));
                    self.lines.push(v);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.child.wait();
                    return true;
                }
                Err(RecvTimeoutError::Timeout) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    out.value(&json!({"run": tag, "killed": true}));
                    return false;
                }
            }
        }
    }

    pub fn find(&self, event: &str, session: Option<u64>) -> Option<&Value> {
        self.lines.iter().find(|v| {
            is(v, event)
                && session.is_none_or(|s| v.get("session").and_then(Value::as_u64) == Some(s))
        })
    }
}

fn f(v: Option<&Value>, path: &[&str]) -> Option<f64> {
    let mut v = v?;
    for p in path {
        v = v.get(*p)?;
    }
    v.as_f64()
}

pub struct Common {
    pub device: String,
    pub fps: u32,
    pub keep_fps: f64,
    pub hz: f64,
}

fn stream_args(c: &Common, backend: Backend, size: (u32, u32)) -> Vec<String> {
    [
        "stream",
        "--backend",
        backend.name(),
        "--device",
        &c.device,
        "--size",
        &format!("{}x{}", size.0, size.1),
        "--fps",
        &c.fps.to_string(),
        "--keep-fps",
        &c.keep_fps.to_string(),
        "--hz",
        &c.hz.to_string(),
    ]
    .map(String::from)
    .to_vec()
}

/// What one bench run found, for the table at the end.
#[derive(Default, Clone)]
struct RunResult {
    first_cold: Option<f64>,
    first_warm: Option<f64>,
    grey_p50: Option<f64>,
    rgb_p50: Option<f64>,
    own_pct: Option<f64>,
    fs_pct: Option<f64>,
    kept_fps: Option<f64>,
    in_fps: Option<f64>,
    close_ms: Option<f64>,
    release_ms: Option<f64>,
}

fn first_frame_ms(kid: &Kid, session: u64) -> Option<f64> {
    let t0 = f(kid.find("opened", Some(session)), &["t0_us"])?;
    let at = f(kid.find("first_frame", Some(session)), &["at_us"])?;
    Some((at - t0) / 1000.0)
}

pub fn bench(
    c: &Common,
    backends: &[Backend],
    sizes: &[(u32, u32)],
    runs: u32,
    seconds: f64,
    out: &Out,
) {
    // FrameServer with no camera open, for comparison.
    let a = cycles::snap();
    std::thread::sleep(Duration::from_secs(5));
    let b = cycles::snap();
    let base = cycles::share(&a, &b, c.hz);
    out.value(&json!({"kind": "baseline", "cycles": base, "hz": c.hz}));
    eprintln!(
        "baseline: FrameServer {:?}% of a core with no camera open (pid {:?}); {:.2} GHz",
        base.frameserver_pct.map(|p| (p * 1000.0).round() / 1000.0),
        base.frameserver_pid,
        c.hz / 1e9
    );
    let mut results: Vec<((Backend, (u32, u32)), RunResult)> = Vec::new();
    for run in 1..=runs {
        for &size in sizes {
            for &backend in backends {
                let tag = json!({"kind": "bench", "backend": backend, "size": [size.0, size.1], "run": run});
                let r = bench_one(c, backend, size, seconds, out, &tag);
                out.value(&json!({"kind": "bench_run", "run": tag,
                    "first_frame_cold_ms": r.first_cold, "first_frame_warm_ms": r.first_warm,
                    "grey_ms_p50": r.grey_p50, "rgb_ms_p50": r.rgb_p50,
                    "own_pct": r.own_pct, "frameserver_pct": r.fs_pct,
                    "kept_fps": r.kept_fps, "in_fps": r.in_fps,
                    "close_ms": r.close_ms, "release_to_probe_first_frame_ms": r.release_ms}));
                eprintln!(
                    "{:16} {}x{} run {run}: first frame {:?} / {:?} ms, grey {:?} ms, own {:?}%, FrameServer {:?}%, {:?} fps kept of {:?}, close {:?} ms, another app's first frame {:?} ms later",
                    backend.name(),
                    size.0,
                    size.1,
                    r.first_cold.map(r1),
                    r.first_warm.map(r1),
                    r.grey_p50.map(r3),
                    r.own_pct.map(r3),
                    r.fs_pct.map(r3),
                    r.kept_fps.map(r1),
                    r.in_fps.map(r1),
                    r.close_ms.map(r1),
                    r.release_ms.map(r1)
                );
                results.push(((backend, size), r));
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    }
    eprintln!("\nmedians over runs (n = {runs} each):");
    eprintln!(
        "backend          size     cold  warm  grey   rgb    own%   FS%    kept  close release"
    );
    for &size in sizes {
        for &backend in backends {
            let rs: Vec<&RunResult> = results
                .iter()
                .filter(|(k, _)| *k == (backend, size))
                .map(|(_, r)| r)
                .collect();
            let med = |g: fn(&RunResult) -> Option<f64>| {
                let v: Vec<f32> = rs.iter().filter_map(|r| g(r)).map(|x| x as f32).collect();
                spread(&v)
            };
            let row = [
                med(|r| r.first_cold),
                med(|r| r.first_warm),
                med(|r| r.grey_p50),
                med(|r| r.rgb_p50),
                med(|r| r.own_pct),
                med(|r| r.fs_pct),
                med(|r| r.kept_fps),
                med(|r| r.close_ms),
                med(|r| r.release_ms),
            ];
            out.value(&json!({"kind": "bench_summary", "backend": backend, "size": [size.0, size.1],
                "first_frame_cold_ms": row[0], "first_frame_warm_ms": row[1], "grey_ms": row[2], "rgb_ms": row[3],
                "own_pct": row[4], "frameserver_pct": row[5], "kept_fps": row[6], "close_ms": row[7], "release_ms": row[8]}));
            eprintln!(
                "{:16} {:>3}x{:<3}  {:>5.0} {:>5.0} {:>5.2} {:>5.2} {:>6.2} {:>6.2} {:>5.1} {:>5.0} {:>6.0}",
                backend.name(),
                size.0,
                size.1,
                row[0].p50,
                row[1].p50,
                row[2].p50,
                row[3].p50,
                row[4].p50,
                row[5].p50,
                row[6].p50,
                row[7].p50,
                row[8].p50
            );
        }
    }
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn bench_one(
    c: &Common,
    backend: Backend,
    size: (u32, u32),
    seconds: f64,
    out: &Out,
    tag: &Value,
) -> RunResult {
    let mut args = stream_args(c, backend, size);
    args.extend(
        [
            "--seconds",
            &seconds.to_string(),
            "--reopen",
            "--handshake",
            "--status-ms",
            "1000",
        ]
        .map(String::from),
    );
    let mut r = RunResult::default();
    let Ok(mut kid) = spawn(&args) else { return r };
    let ready = kid.until(
        "ready_to_close",
        Duration::from_secs_f64(seconds + 60.0),
        out,
        tag,
    );
    // Without the second session there's no release to time, but the first
    // session's open, steady window and close still count.
    if ready.is_some() {
        r.release_ms = release_ms(c, &mut kid, out, tag);
    } else {
        kid.go();
    }
    kid.finish(Duration::from_secs(15), out, tag);
    r.first_cold = first_frame_ms(&kid, 1);
    r.first_warm = first_frame_ms(&kid, 2);
    let frames = kid.find("frames", Some(1));
    r.grey_p50 = f(frames, &["stats", "grey_ms", "p50"]);
    r.rgb_p50 = f(frames, &["stats", "rgb_ms", "p50"]);
    let steady = kid.find("steady", Some(1));
    r.own_pct = f(steady, &["cycles", "own_pct"]);
    r.fs_pct = f(steady, &["cycles", "frameserver_pct"]);
    // Frame rates over the steady window, from the status lines around it.
    let statuses: Vec<&Value> = kid
        .lines
        .iter()
        .filter(|v| is(v, "status") && v.get("session").and_then(Value::as_u64) == Some(1))
        .collect();
    if statuses.len() >= 4 {
        let (a, b) = (statuses[2], statuses[statuses.len() - 1]);
        let secs =
            (f(Some(b), &["at_us"]).unwrap_or(0.0) - f(Some(a), &["at_us"]).unwrap_or(0.0)) / 1e6;
        let d = |k: &str| f(Some(b), &[k]).unwrap_or(0.0) - f(Some(a), &[k]).unwrap_or(0.0);
        if secs > 0.0 {
            r.kept_fps = Some(d("frames_kept") / secs);
            r.in_fps = Some(d("frames_in") / secs);
        }
    }
    r.close_ms = f(kid.find("closed", Some(1)), &["close_ms"]);
    r
}

/// With the reader's second session ready to close: closes it, and times
/// how long after the close another app's first frame comes.
fn release_ms(c: &Common, kid: &mut Kid, out: &Out, tag: &Value) -> Option<f64> {
    let mut release = None;
    let ptag = json!({"probe_for": tag});
    let probe = spawn(
        &[
            "probe",
            "--backend",
            "mf",
            "--device",
            &c.device,
            "--size",
            "640x480",
            "--wait-go",
            "--retry-ms",
            "5000",
            "--seconds",
            "1",
        ]
        .map(String::from),
    );
    let mut probe = probe.ok();
    if let Some(p) = probe.as_mut() {
        p.until("probe_ready", Duration::from_secs(20), out, &ptag);
    }
    kid.go();
    let closed = kid.until("closed", Duration::from_secs(15), out, tag);
    let closed_end = f(closed.as_ref(), &["end_us"]);
    if let Some(p) = probe.as_mut() {
        p.go();
        let pr = p.until("probe_result", Duration::from_secs(30), out, &ptag);
        if let (Some(end), Some(first)) = (closed_end, f(pr.as_ref(), &["first_frame_us"])) {
            release = Some((first - end) / 1000.0);
        }
        p.finish(Duration::from_secs(10), out, &ptag);
    }
    release
}

/// Frames counted in A's status lines between two times.
/// Frames a reader counted from its last status line at or before `from` to
/// its first at or after `to`; the seconds between those two lines, which is
/// the window actually counted; and the largest frame age reported between
/// `from` and `to`.
fn frames_between(kid: &Kid, from: i64, to: i64) -> (Option<u64>, Option<f64>, Option<f64>) {
    let st: Vec<&Value> = kid.lines.iter().filter(|v| is(v, "status")).collect();
    let at = |v: &Value| v.get("at_us").and_then(Value::as_i64).unwrap_or(0);
    let count = |v: &Value| v.get("frames_in").and_then(Value::as_u64).unwrap_or(0);
    let before = st.iter().rev().find(|v| at(v) <= from);
    let after = st.iter().find(|v| at(v) >= to);
    let (n, secs) = match (before, after) {
        (Some(a), Some(b)) => (
            Some(count(b).saturating_sub(count(a))),
            Some(ms_between(at(a), at(b)) / 1000.0),
        ),
        _ => (None, None),
    };
    let max_age = st
        .iter()
        .filter(|v| at(v) >= from && at(v) <= to)
        .filter_map(|v| v.get("last_frame_age_ms").and_then(Value::as_f64))
        .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))));
    (n, max_age, secs)
}

/// Whether a reader has sent a status line at or after `t`.
fn status_since(kid: &Kid, t: i64) -> bool {
    kid.lines.iter().any(|v| {
        is(v, "status")
            && v.get("at_us")
                .and_then(Value::as_i64)
                .is_some_and(|a| a >= t)
    })
}

pub fn pair(c: &Common, firsts: &[Backend], seconds: &[Backend], size: (u32, u32), out: &Out) {
    for &a in firsts {
        for &b in seconds {
            let tag = json!({"kind": "pair", "first": a, "second": b, "size": [size.0, size.1]});
            let atag = json!({"pair": tag, "role": "first"});
            let btag = json!({"pair": tag, "role": "second"});
            let mut args = stream_args(c, a, size);
            args.extend(["--seconds", "0", "--handshake", "--status-ms", "500"].map(String::from));
            let Ok(mut ka) = spawn(&args) else { continue };
            if ka
                .until("first_frame", Duration::from_secs(20), out, &atag)
                .is_none()
            {
                ka.go();
                ka.finish(Duration::from_secs(15), out, &atag);
                out.value(&json!({"kind": "pair_result", "pair": tag, "first_opened": false}));
                eprintln!(
                    "{:16} then {:16}: the first didn't get a frame",
                    a.name(),
                    b.name()
                );
                continue;
            }
            ka.drain(Duration::from_secs(2), out, &atag);
            let b_start = now_us();
            let mut bargs = stream_args(c, b, size);
            bargs.extend(["--seconds", "4", "--status-ms", "500"].map(String::from));
            let mut kb = match spawn(&bargs) {
                Ok(k) => k,
                Err(e) => {
                    // A reads until told, so stop it before the next pair.
                    ka.go();
                    ka.finish(Duration::from_secs(15), out, &atag);
                    out.value(
                        &json!({"kind": "pair_result", "pair": tag, "first_opened": true,
                        "second_spawn_error": e}),
                    );
                    eprintln!(
                        "{:16} then {:16}: the second didn't start: {e}",
                        a.name(),
                        b.name()
                    );
                    continue;
                }
            };
            // Read A while B runs, so its lines keep their times.
            let mut b_done = false;
            let deadline = Instant::now() + Duration::from_secs(40);
            while !b_done && Instant::now() < deadline {
                ka.drain(Duration::from_millis(250), out, &atag);
                loop {
                    match kb.rx.try_recv() {
                        Ok(v) => {
                            out.value(&json!({"run": btag, "line": v}));
                            kb.lines.push(v);
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            b_done = true;
                            break;
                        }
                    }
                }
            }
            if !b_done {
                kb.finish(Duration::from_secs(1), out, &btag);
            } else {
                let _ = kb.child.wait();
            }
            let b_end = now_us();
            ka.drain(Duration::from_secs(3), out, &atag);
            let a_after = now_us();
            // The count after B needs a status line at or after its end; they
            // come every 500 ms, so wait for the next before stopping A.
            let wait = Instant::now();
            while !status_since(&ka, a_after) && wait.elapsed() < Duration::from_millis(1500) {
                ka.drain(Duration::from_millis(100), out, &atag);
            }
            ka.go();
            ka.finish(Duration::from_secs(15), out, &atag);

            let b_open_err = kb
                .find("open_failed", None)
                .and_then(|v| v.get("error"))
                .cloned();
            // Opened only if it said so; a reader that exited before
            // "opened" or "open_failed" didn't open. The console and the
            // log use this one value.
            let b_opened = b_open_err.is_none() && kb.find("opened", None).is_some();
            let b_first = kb.find("first_frame", None).is_some();
            let b_frames = kb
                .find("frames", None)
                .and_then(|v| v.get("frames_in"))
                .and_then(Value::as_u64);
            let b_read_errors: Vec<Value> = kb
                .lines
                .iter()
                .filter(|v| is(v, "read_error"))
                .filter_map(|v| v.get("error").cloned())
                .collect();
            let b_format = kb
                .find("opened", None)
                .and_then(|v| v.get("format"))
                .cloned();
            let b_open_to_first = first_frame_ms(&kb, 1);
            let (a_during, a_max_age, a_during_s) = frames_between(&ka, b_start, b_end);
            let (a_after_n, _, a_after_s) = frames_between(&ka, b_end, a_after);
            let a_notes: Vec<Value> = ka
                .lines
                .iter()
                .filter(|v| {
                    (is(v, "note") || is(v, "read_error"))
                        && v.get("at_us")
                            .and_then(Value::as_i64)
                            .is_some_and(|t| t >= b_start)
                })
                .cloned()
                .collect();
            let a_format = ka
                .find("opened", None)
                .and_then(|v| v.get("format"))
                .cloned();
            out.value(&json!({"kind": "pair_result", "pair": tag, "first_opened": true,
                "b_seconds": ms_between(b_start, b_end) / 1000.0,
                "second": {"opened": b_opened, "open_error": b_open_err,
                    "got_frame": b_first, "open_to_first_ms": b_open_to_first, "frames_in": b_frames,
                    "read_errors": b_read_errors, "format": b_format},
                "first_during": {"frames_in": a_during, "seconds": a_during_s, "max_frame_age_ms": a_max_age, "format": a_format},
                "first_after": {"frames_in": a_after_n, "seconds": a_after_s},
                "first_notes": a_notes}));
            eprintln!(
                "{:16} then {:16}: second opened {}, frames {:?}, error {}; first got {:?} frames meanwhile (max gap {:?} ms), {:?} in the {:?} s after",
                a.name(),
                b.name(),
                b_opened,
                b_frames,
                b_open_err
                    .as_ref()
                    .map(|e| format!("{} {}", e["step"], e["code"]))
                    .or_else(|| b_read_errors.first().map(|e| format!("read {}", e["code"])))
                    .unwrap_or_else(|| "none".into()),
                a_during,
                a_max_age,
                a_after_n,
                a_after_s
            );
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}
