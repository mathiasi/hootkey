// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike M: the camera on Windows (docs/plans/M4.md, step 1). Run from the
//! repository root on Windows:
//!
//!   webcam devices [--device C920]
//!   webcam stream --backend B [--device C920] [--size 640x480] [--fps 10] [--keep-fps 10]
//!                 [--seconds 15] [--reopen] [--handshake] [--stop-file F] [--status-ms 1000]
//!                 [--hz HZ] [--log F] [--quiet]
//!   webcam probe [--backend mf] [--device C920] [--size 640x480] [--wait-go] [--retry-ms 5000] [--seconds 1]
//!   webcam bench [--backends B,..] [--sizes 320x240,640x480] [--runs 3] [--seconds 15]
//!   webcam pair [--first B,..] [--second B,..] [--size 640x480]
//!   webcam serve [--port 0]
//!   webcam frameserver [--seconds 3] [--hz HZ]
//!
//! `frameserver` reads whether any app is using a camera without opening
//! one: FrameServer's share of a core over the window, or that it isn't
//! running, as Windows has it when no app uses a camera.
//!
//! B is nokhwa, mf, winrt-exclusive or winrt-shared.
//!
//! Frames stay in memory: each is converted, counted and dropped, and no
//! pixel is written anywhere. The JSON lines (stdout, and the log in
//! `spikes/webcam/logs/`, git-ignored) hold times, counts, sizes, cycles,
//! formats and error codes only.

mod convert;

#[cfg(windows)]
mod cam;
#[cfg(windows)]
mod cycles;
#[cfg(windows)]
mod mf;
#[cfg(windows)]
mod nok;
#[cfg(windows)]
mod orch;
#[cfg(windows)]
mod serve;
#[cfg(windows)]
mod stats;
#[cfg(windows)]
mod stream;
#[cfg(windows)]
mod winrt;

use std::process::ExitCode;

fn main() -> ExitCode {
    match run_cli() {
        Ok(0) => ExitCode::SUCCESS,
        Ok(n) => ExitCode::from(n as u8),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn run_cli() -> Result<i32, String> {
    let _ = convert::to_grey;
    Err("webcam needs Windows".into())
}

#[cfg(windows)]
use windows_main::run_cli;

#[cfg(windows)]
mod windows_main {
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use serde_json::json;
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    use crate::cam::{self, Backend, Config};
    use crate::orch::{self, Common};
    use crate::stats::Out;
    use crate::stream::{self, ProbeArgs, StreamArgs};
    use crate::{cycles, mf, serve, winrt};

    const USAGE: &str = "usage: see the top of spikes/webcam/src/main.rs";

    struct Args {
        cmd: String,
        backend: Option<Backend>,
        backends: Vec<Backend>,
        second_backends: Vec<Backend>,
        device: String,
        size: (u32, u32),
        sizes: Vec<(u32, u32)>,
        fps: u32,
        keep_fps: f64,
        seconds: Option<f64>,
        reopen: bool,
        handshake: bool,
        status_ms: u64,
        hz: Option<f64>,
        wait_go: bool,
        retry_ms: u64,
        runs: u32,
        port: u16,
        log: Option<PathBuf>,
        stop_file: Option<PathBuf>,
        quiet: bool,
    }

    fn size(s: &str) -> Result<(u32, u32), String> {
        let (w, h) = s.split_once('x').ok_or(format!("bad size {s}"))?;
        Ok((
            w.parse().map_err(|_| "bad width")?,
            h.parse().map_err(|_| "bad height")?,
        ))
    }

    fn backends(s: &str) -> Result<Vec<Backend>, String> {
        s.split(',')
            .map(|b| Backend::parse(b).ok_or(format!("unknown backend {b}")))
            .collect()
    }

    fn parse() -> Result<Args, String> {
        let mut it = std::env::args().skip(1);
        let cmd = it.next().ok_or(USAGE)?;
        let mut a = Args {
            cmd,
            backend: None,
            backends: Backend::ALL.to_vec(),
            second_backends: Backend::ALL.to_vec(),
            device: "C920".into(),
            size: (640, 480),
            sizes: vec![(320, 240), (640, 480)],
            fps: 10,
            keep_fps: 10.0,
            seconds: None,
            reopen: false,
            handshake: false,
            status_ms: 1000,
            hz: None,
            wait_go: false,
            retry_ms: 5000,
            runs: 3,
            port: 0,
            log: None,
            stop_file: None,
            quiet: false,
        };
        while let Some(arg) = it.next() {
            let mut value = || it.next().ok_or(format!("{arg} needs a value"));
            let num = |v: String| v.parse::<f64>().map_err(|e| format!("{arg}: {e}"));
            // A number in [lo, hi], which also rejects NaN and infinities.
            let within = |v: f64, lo: f64, hi: f64| {
                if (lo..=hi).contains(&v) {
                    Ok(v)
                } else {
                    Err(format!("{arg} must be from {lo} to {hi}, not {v}"))
                }
            };
            match arg.as_str() {
                "--backend" => {
                    let v = value()?;
                    a.backend = Some(Backend::parse(&v).ok_or(format!("unknown backend {v}"))?);
                }
                "--backends" | "--first" => a.backends = backends(&value()?)?,
                "--second" => a.second_backends = backends(&value()?)?,
                "--device" => a.device = value()?,
                "--size" => a.size = size(&value()?)?,
                "--sizes" => a.sizes = value()?.split(',').map(size).collect::<Result<_, _>>()?,
                "--fps" => a.fps = num(value()?)? as u32,
                // At most 1000 a second keeps the period 1 ms or more.
                "--keep-fps" => a.keep_fps = within(num(value()?)?, 0.001, 1000.0)?,
                // 0 is the handshake's "until told"; a day is plenty.
                "--seconds" => a.seconds = Some(within(num(value()?)?, 0.0, 86_400.0)?),
                "--reopen" => a.reopen = true,
                "--handshake" => a.handshake = true,
                "--status-ms" => a.status_ms = num(value()?)? as u64,
                "--hz" => a.hz = Some(within(num(value()?)?, 1e6, 1e11)?),
                "--wait-go" => a.wait_go = true,
                "--retry-ms" => a.retry_ms = num(value()?)? as u64,
                "--runs" => a.runs = num(value()?)? as u32,
                "--port" => a.port = num(value()?)? as u16,
                "--log" => a.log = Some(PathBuf::from(value()?)),
                "--stop-file" => a.stop_file = Some(PathBuf::from(value()?)),
                "--quiet" => a.quiet = true,
                other => return Err(format!("unknown option {other}\n{USAGE}")),
            }
        }
        Ok(a)
    }

    fn default_log(cmd: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        PathBuf::from(format!("spikes/webcam/logs/{cmd}-{stamp}.jsonl"))
    }

    fn config(a: &Args, backend: Backend) -> Config {
        Config {
            backend,
            device: a.device.clone(),
            width: a.size.0,
            height: a.size.1,
            fps: a.fps,
        }
    }

    /// Keeps the display on and the machine awake while a long run goes,
    /// as scripts/idle-run.ps1 does. No setting changes.
    fn stay_awake() {
        // SAFETY: plain call; cleared when the process exits.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        };
    }

    fn devices(a: &Args, out: &Out) -> Result<i32, String> {
        cam::init_thread(Backend::Mf);
        mf::startup().map_err(|e| format!("{e:?}"))?;
        let list = mf::devices().map_err(|e| format!("{e:?}"))?;
        eprintln!("Media Foundation: {} video capture devices", list.len());
        for (act, name) in &list {
            eprintln!("- {name}");
            let wanted = name.to_lowercase().contains(&a.device.to_lowercase());
            let mut types = Vec::new();
            if wanted {
                use windows::Win32::Media::MediaFoundation::{
                    IMFMediaSource, MFCreateSourceReaderFromMediaSource,
                };
                // SAFETY: plain COM calls; the source is shut down after.
                let source: Result<IMFMediaSource, _> = unsafe { act.ActivateObject() };
                if let Ok(source) = source {
                    if let Ok(reader) =
                        unsafe { MFCreateSourceReaderFromMediaSource(&source, None) }
                    {
                        types = mf::native_types(&reader)
                            .into_iter()
                            .map(|(_, t)| t)
                            .collect();
                    }
                    let _ = unsafe { source.Shutdown() };
                }
                let _ = unsafe { act.ShutdownObject() };
                // Group by subtype and size: the frame rates offered.
                let mut groups: Vec<(String, u32, u32, Vec<String>)> = Vec::new();
                for t in &types {
                    let fps = if t.fps_den == 1 {
                        t.fps_num.to_string()
                    } else {
                        format!("{:.2}", f64::from(t.fps_num) / f64::from(t.fps_den.max(1)))
                    };
                    match groups
                        .iter_mut()
                        .find(|g| g.0 == t.subtype && g.1 == t.width && g.2 == t.height)
                    {
                        Some(g) => {
                            if !g.3.contains(&fps) {
                                g.3.push(fps)
                            }
                        }
                        None => groups.push((t.subtype.clone(), t.width, t.height, vec![fps])),
                    }
                }
                for g in &groups {
                    eprintln!("    {} {}x{}: {} fps", g.0, g.1, g.2, g.3.join(", "));
                }
            }
            out.value(&json!({"event": "mf_device", "name": name, "native_types": types}));
        }
        // nokhwa wants an STA thread of its own.
        let q = std::thread::spawn(|| {
            cam::init_thread(Backend::Nokhwa);
            nokhwa::query(nokhwa::utils::ApiBackend::MediaFoundation)
        })
        .join()
        .map_err(|_| "nokhwa query panicked")?;
        match q {
            Ok(infos) => {
                eprintln!("nokhwa: {} cameras", infos.len());
                for i in &infos {
                    eprintln!("- {} (index {})", i.human_name(), i.index());
                    out.value(&json!({"event": "nokhwa_camera", "name": i.human_name(), "index": i.index().to_string()}));
                }
            }
            Err(e) => eprintln!("nokhwa: query failed: {e}"),
        }
        match winrt::groups() {
            Ok(groups) => {
                eprintln!("WinRT: {} frame source groups", groups.len());
                for (name, infos) in &groups {
                    eprintln!("- {name}: {}", infos.join("; "));
                    out.value(&json!({"event": "winrt_group", "name": name, "sources": infos}));
                }
            }
            Err(e) => eprintln!("WinRT: {e:?}"),
        }
        Ok(0)
    }

    pub fn run_cli() -> Result<i32, String> {
        let a = parse()?;
        match a.cmd.as_str() {
            "devices" => {
                let out = Out::new(
                    Some(&a.log.clone().unwrap_or_else(|| default_log("devices"))),
                    false,
                )?;
                devices(&a, &out)
            }
            "stream" => {
                let out = Out::new(a.log.as_deref(), !a.quiet)?;
                let backend = a.backend.ok_or("--backend is needed")?;
                let code = stream::stream(
                    StreamArgs {
                        cfg: config(&a, backend),
                        seconds: a.seconds.unwrap_or(15.0),
                        reopen: a.reopen,
                        handshake: a.handshake,
                        status_ms: a.status_ms,
                        hz: a.hz,
                        keep_fps: a.keep_fps,
                        stop_file: a.stop_file.clone(),
                    },
                    &out,
                );
                out.check()?;
                Ok(code)
            }
            "probe" => {
                let out = Out::new(a.log.as_deref(), true)?;
                let code = stream::probe(
                    ProbeArgs {
                        cfg: config(&a, a.backend.unwrap_or(Backend::Mf)),
                        wait_go: a.wait_go,
                        retry_ms: a.retry_ms,
                        seconds: a.seconds.unwrap_or(1.0),
                    },
                    &out,
                );
                out.check()?;
                Ok(code)
            }
            "bench" | "pair" => {
                stay_awake();
                let path = a.log.clone().unwrap_or_else(|| default_log(&a.cmd));
                let out = Out::new(Some(&path), false)?;
                eprintln!("log: {}", path.display());
                let c = Common {
                    device: a.device.clone(),
                    fps: a.fps,
                    keep_fps: a.keep_fps,
                    hz: cycles::hz(a.hz)?,
                };
                if a.cmd == "bench" {
                    orch::bench(
                        &c,
                        &a.backends,
                        &a.sizes,
                        a.runs,
                        a.seconds.unwrap_or(15.0),
                        &out,
                    );
                } else {
                    orch::pair(&c, &a.backends, &a.second_backends, a.size, &out);
                }
                // The runs went on, so each closed its camera; but a log
                // with lines missing must not pass as a complete one.
                out.check()?;
                Ok(0)
            }
            "serve" => {
                let path = a.log.clone().unwrap_or_else(|| default_log("serve"));
                let out = Out::new(Some(&path), true)?;
                serve::serve(a.port, &out).map(|()| 0)
            }
            "frameserver" => {
                let out = Out::new(a.log.as_deref(), true)?;
                let hz = cycles::hz(a.hz)?;
                // "Not running" only from a query that worked: a failed
                // one is an error, never a free camera.
                let before = cycles::frameserver_state()?;
                let a0 = cycles::snap();
                std::thread::sleep(Duration::from_secs_f64(a.seconds.unwrap_or(3.0)));
                let b0 = cycles::snap();
                let after = cycles::frameserver_state()?;
                // frameserver_pct is None when it started, stopped or
                // restarted within the window, or its cycles couldn't be read.
                let running = [before, a0.fs_pid, b0.fs_pid, after]
                    .iter()
                    .any(Option::is_some);
                out.value(&json!({"event": "frameserver", "running": running,
                    "cycles": cycles::share(&a0, &b0, hz), "hz": hz}));
                out.check()?;
                Ok(0)
            }
            other => Err(format!("unknown command {other}\n{USAGE}")),
        }
    }
}
