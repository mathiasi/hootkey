// SPDX-License-Identifier: GPL-3.0-or-later
//! One thread per output. Each thread builds its own factory, its own D3D11
//! device on the adapter that owns the output (Desktop Duplication requires
//! it), and its own duplication, so no COM object crosses threads.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FILETIME, RECT};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::core::Interface;

use crate::drive::{self, Scenario};
use crate::gpu;
use crate::log::{OutputInfo, Record};
use crate::switch::Switcher;

#[derive(Debug)]
pub struct Options {
    pub label: String,
    pub seconds: u64,
    pub out_dir: PathBuf,
    pub scenario: Option<Scenario>,
    /// Which monitor a browser scenario runs on, matched against `\\.\DISPLAYn`.
    pub monitor: String,
    pub page: PathBuf,
    /// Copy each frame's dirty rects (and every 10th frame in full) to the CPU.
    pub readback: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            label: "unlabelled".into(),
            seconds: 120,
            out_dir: PathBuf::from("spikes/capture-dirty-rects/logs"),
            scenario: None,
            monitor: "DISPLAY6".into(),
            page: PathBuf::from("spikes/capture-dirty-rects/scenarios/scenario.html"),
            readback: false,
        }
    }
}

/// QPC as nanoseconds since `start`.
#[derive(Clone, Copy)]
struct Clock {
    start: i64,
    freq: i64,
}

impl Clock {
    fn new() -> Self {
        let (mut start, mut freq) = (0, 1);
        // SAFETY: both pointers are valid for the call; QPC cannot fail on Windows XP+.
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
            let _ = QueryPerformanceCounter(&mut start);
        }
        Self {
            start,
            freq: freq.max(1),
        }
    }

    fn now_ns(&self) -> u64 {
        let mut now = 0;
        // SAFETY: the pointer is valid for the call.
        let _ = unsafe { QueryPerformanceCounter(&mut now) };
        let ticks = (now - self.start).max(0) as i128;
        (ticks * 1_000_000_000 / i128::from(self.freq)) as u64
    }
}

pub fn run(opts: &Options) -> Result<(), String> {
    // Before any window or DXGI call: DuplicateOutput1 wants per-monitor v2.
    // SAFETY: plain call with a predefined context value.
    if let Err(e) =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
    {
        eprintln!("warning: could not set per-monitor DPI awareness v2: {e}");
    }

    let outputs = enumerate().map_err(|e| format!("enumerating outputs: {e}"))?;
    if outputs.is_empty() {
        return Err("no outputs attached to the desktop".into());
    }

    fs::create_dir_all(&opts.out_dir).map_err(|e| format!("{}: {e}", opts.out_dir.display()))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = opts.out_dir.join(format!("{}-{stamp}.jsonl", opts.label));
    let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;

    let (tx, rx) = channel::<Record>();
    let writer = thread::spawn(move || -> std::io::Result<()> {
        let mut w = BufWriter::new(file);
        for record in rx {
            serde_json::to_writer(&mut w, &record)?;
            w.write_all(b"\n")?;
        }
        w.flush()
    });

    let infos: Vec<OutputInfo> = outputs.iter().map(|o| o.info.clone()).collect();

    // Start the scenario first, so the recording covers it from the first frame
    // after it has settled.
    let mut running = None;
    if let Some(scenario) = opts.scenario.filter(|&s| s != Scenario::DesktopSwitch) {
        let target = infos
            .iter()
            .find(|o| {
                o.name
                    .to_ascii_uppercase()
                    .ends_with(&opts.monitor.to_ascii_uppercase())
            })
            .ok_or(format!("no monitor matching {}", opts.monitor))?;
        eprintln!("starting scenario '{}' on {}", scenario.name(), target.name);
        let (r, rect) = drive::start(scenario, target, &infos, &opts.page)?;
        running = Some((r, scenario, target.name.clone(), rect));
    }

    // Time zero is now, after any scenario has settled.
    let clock = Clock::new();
    let _ = tx.send(Record::Start {
        label: opts.label.clone(),
        seconds: opts.seconds,
        outputs: infos,
    });
    if let Some((_, scenario, out, rect)) = &running {
        let _ = tx.send(Record::Scenario {
            name: scenario.name().to_string(),
            out: rect.is_some().then(|| out.clone()),
            rect: *rect,
        });
    }
    // Every 20 s, 2 s on an empty desktop: what a lock screen or UAC prompt does.
    let switcher = (opts.scenario == Some(Scenario::DesktopSwitch)).then(|| {
        let _ = tx.send(Record::Scenario {
            name: Scenario::DesktopSwitch.name().into(),
            out: None,
            rect: None,
        });
        let tx = tx.clone();
        let times = (opts.seconds / 20).saturating_sub(1).max(1) as u32;
        eprintln!(
            "switching to an empty desktop {times} times, 2 s each: the screens go black briefly"
        );
        Switcher::spawn(
            times,
            Duration::from_secs(20),
            Duration::from_secs(2),
            move |what| {
                let _ = tx.send(Record::Event {
                    t_ns: clock.now_ns(),
                    out: "driver".into(),
                    what,
                });
            },
        )
    });
    for o in &outputs {
        eprintln!(
            "recording {} ({}x{} at {},{}) on {}",
            o.info.name, o.info.w, o.info.h, o.info.x, o.info.y, o.info.adapter
        );
    }
    eprintln!(
        "label '{}', {} s → {}",
        opts.label,
        opts.seconds,
        path.display()
    );

    let deadline = clock.now_ns() + opts.seconds * 1_000_000_000;
    let threads: Vec<_> = outputs
        .into_iter()
        .map(|o| {
            let tx = tx.clone();
            let readback = opts.readback;
            thread::spawn(move || {
                capture_loop(
                    o.adapter,
                    o.output,
                    &o.info.name,
                    clock,
                    deadline,
                    readback,
                    &tx,
                )
            })
        })
        .collect();
    for t in threads {
        let _ = t.join();
    }
    if let Some(s) = switcher {
        s.stop();
    }
    if let Some((r, ..)) = running {
        drive::stop(r);
    }
    let _ = tx.send(Record::End {
        t_ns: clock.now_ns(),
    });
    drop(tx);
    writer
        .join()
        .map_err(|_| "log writer panicked".to_string())?
        .map_err(|e| format!("writing log: {e}"))?;
    eprintln!("done: {}", path.display());
    Ok(())
}

struct Output {
    adapter: u32,
    output: u32,
    info: OutputInfo,
}

fn enumerate() -> windows::core::Result<Vec<Output>> {
    // SAFETY: DXGI enumeration calls on objects we own; loops end on the first error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut found = Vec::new();
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let adapter_name = wide(&adapter.GetDesc1()?.Description);
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                let desc = output.GetDesc()?;
                if desc.AttachedToDesktop.as_bool() {
                    let r = desc.DesktopCoordinates;
                    found.push(Output {
                        adapter: a,
                        output: o,
                        info: OutputInfo {
                            name: wide(&desc.DeviceName),
                            adapter: adapter_name.clone(),
                            x: r.left,
                            y: r.top,
                            w: r.right - r.left,
                            h: r.bottom - r.top,
                        },
                    });
                }
                o += 1;
            }
            a += 1;
        }
        Ok(found)
    }
}

pub(crate) fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

struct Duplication {
    dup: IDXGIOutputDuplication,
    // Keeps the device alive for as long as the duplication.
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    /// `--readback` copy target, created on the first frame.
    staging: Option<ID3D11Texture2D>,
    api: &'static str,
}

fn open(adapter_index: u32, output_index: u32) -> windows::core::Result<Duplication> {
    // SAFETY: DXGI calls with valid arguments.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapters1(adapter_index)?;
        let output = adapter.EnumOutputs(output_index)?;
        let (device, ctx) = gpu::create_device(&adapter)?;

        let (dup, api) = match output.cast::<IDXGIOutput5>() {
            Ok(o5) => match o5.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) {
                Ok(dup) => (dup, "DuplicateOutput1"),
                Err(_) => (
                    output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?,
                    "DuplicateOutput",
                ),
            },
            Err(_) => (
                output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?,
                "DuplicateOutput",
            ),
        };
        Ok(Duplication {
            dup,
            device,
            ctx,
            staging: None,
            api,
        })
    }
}

/// Times the dirty-rect readback, and every 10th frame a full-frame one.
/// Returns (dirty µs, full µs).
fn readback(
    d: &mut Duplication,
    resource: Option<&IDXGIResource>,
    dirty: &[RECT],
    frame_no: u64,
) -> (Option<u32>, Option<u32>) {
    let Some(tex) = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) else {
        return (None, None);
    };
    let desc = gpu::texture_desc(&tex);
    let fits = d.staging.as_ref().is_some_and(|s| {
        let sd = gpu::texture_desc(s);
        sd.Width == desc.Width && sd.Height == desc.Height && sd.Format == desc.Format
    });
    if !fits {
        d.staging = gpu::staging_like(&d.device, &desc).ok();
    }
    let Some(staging) = &d.staging else {
        return (None, None);
    };
    let us = |t: Instant| t.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;

    let partial = (!dirty.is_empty())
        .then(|| {
            let t = Instant::now();
            gpu::read_rects(&d.ctx, staging, &tex, dirty)
                .ok()
                .map(|_| us(t))
        })
        .flatten();
    let full = frame_no
        .is_multiple_of(10)
        .then(|| {
            let t = Instant::now();
            gpu::read_full(&d.ctx, staging, &tex, desc.Width, desc.Height)
                .ok()
                .map(|_| us(t))
        })
        .flatten();
    (partial, full)
}

fn thread_cpu_ms() -> f64 {
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: GetCurrentThread is a pseudo-handle; all pointers are valid for the call.
    if unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) }.is_err() {
        return f64::NAN;
    }
    let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    (ticks(k) + ticks(u)) as f64 / 10_000.0
}

fn capture_loop(
    adapter: u32,
    output: u32,
    name: &str,
    clock: Clock,
    deadline: u64,
    do_readback: bool,
    tx: &Sender<Record>,
) {
    let mut frame_no = 0u64;
    let out = name.to_string();
    let event = |what: String| {
        let _ = tx.send(Record::Event {
            t_ns: clock.now_ns(),
            out: out.clone(),
            what,
        });
    };
    let cpu_start = thread_cpu_ms();
    let mut next_cpu = clock.now_ns() + 1_000_000_000;
    let mut dup: Option<Duplication> = None;
    let mut lost_at: Option<u64> = None;
    let mut last_error = String::new();
    let mut moves: Vec<DXGI_OUTDUPL_MOVE_RECT> = Vec::new();
    let mut dirty: Vec<RECT> = Vec::new();

    while clock.now_ns() < deadline {
        let now = clock.now_ns();
        if now >= next_cpu {
            let _ = tx.send(Record::Cpu {
                t_ns: now,
                out: out.clone(),
                cpu_ms: thread_cpu_ms() - cpu_start,
            });
            next_cpu = now + 1_000_000_000;
        }

        let Some(d) = &mut dup else {
            match open(adapter, output) {
                Ok(d) => {
                    match lost_at.take() {
                        Some(t) => event(format!(
                            "recovered after {} ms via {}",
                            (clock.now_ns() - t) / 1_000_000,
                            d.api
                        )),
                        None => event(format!("opened via {}", d.api)),
                    }
                    dup = Some(d);
                    last_error.clear();
                }
                Err(e) => {
                    // Retry every 20 ms, so recovery time is measured to ~20 ms,
                    // but only log a failure when it changes.
                    let msg = format!("open failed: {e}");
                    if msg != last_error {
                        event(msg.clone());
                        last_error = msg;
                    }
                    lost_at.get_or_insert(now);
                    thread::sleep(Duration::from_millis(20));
                }
            }
            continue;
        };

        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: info and resource outlive the call.
        let acquired = unsafe { d.dup.AcquireNextFrame(100, &mut info, &mut resource) };
        match acquired {
            Ok(()) => {
                let t = clock.now_ns();
                read_metadata(&d.dup, &info, &mut moves, &mut dirty);
                let pointer_only = info.LastPresentTime == 0 && info.AccumulatedFrames == 0;
                // The desktop image is only valid until ReleaseFrame, so read it first.
                let (readback_us, full_readback_us) = if do_readback && !pointer_only {
                    frame_no += 1;
                    readback(d, resource.as_ref(), &dirty, frame_no)
                } else {
                    (None, None)
                };
                drop(resource);
                // SAFETY: a frame is held; release it before the next acquire.
                let _ = unsafe { d.dup.ReleaseFrame() };
                let handle_us = ((clock.now_ns() - t) / 1000) as u32;

                let dirty_px = dirty
                    .iter()
                    .map(|r| {
                        ((r.right - r.left).max(0) as u64) * ((r.bottom - r.top).max(0) as u64)
                    })
                    .sum();
                let _ = tx.send(Record::Frame {
                    t_ns: t,
                    out: out.clone(),
                    present_qpc: info.LastPresentTime,
                    accumulated: info.AccumulatedFrames,
                    pointer_only,
                    moves: moves
                        .iter()
                        .map(|m| {
                            let r = m.DestinationRect;
                            [
                                m.SourcePoint.x,
                                m.SourcePoint.y,
                                r.left,
                                r.top,
                                r.right,
                                r.bottom,
                            ]
                        })
                        .collect(),
                    dirty: dirty
                        .iter()
                        .map(|r| [r.left, r.top, r.right, r.bottom])
                        .collect(),
                    dirty_px,
                    handle_us,
                    readback_us,
                    full_readback_us,
                });
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(e) => {
                let what = if e.code() == DXGI_ERROR_ACCESS_LOST {
                    "access lost".to_string()
                } else {
                    format!("acquire failed: {e}")
                };
                event(what);
                dup = None;
                lost_at = Some(clock.now_ns());
            }
        }
    }
    let _ = tx.send(Record::Cpu {
        t_ns: clock.now_ns(),
        out: out.clone(),
        cpu_ms: thread_cpu_ms() - cpu_start,
    });
}

/// Fills `moves` and `dirty` for the held frame. Move rects come first: they
/// must be applied before the dirty rects.
fn read_metadata(
    dup: &IDXGIOutputDuplication,
    info: &DXGI_OUTDUPL_FRAME_INFO,
    moves: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: &mut Vec<RECT>,
) {
    moves.clear();
    dirty.clear();
    let total = info.TotalMetadataBufferSize as usize;
    if total == 0 {
        return;
    }

    let cap = total / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1;
    moves.resize(cap, DXGI_OUTDUPL_MOVE_RECT::default());
    let mut used = 0u32;
    // SAFETY: the buffer holds `cap` elements and we pass its size in bytes.
    if unsafe {
        dup.GetFrameMoveRects(
            (cap * size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32,
            moves.as_mut_ptr(),
            &mut used,
        )
    }
    .is_ok()
    {
        moves.truncate(used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
    } else {
        moves.clear();
    }

    let cap = total / size_of::<RECT>() + 1;
    dirty.resize(cap, RECT::default());
    let mut used = 0u32;
    // SAFETY: the buffer holds `cap` elements and we pass its size in bytes.
    if unsafe {
        dup.GetFrameDirtyRects(
            (cap * size_of::<RECT>()) as u32,
            dirty.as_mut_ptr(),
            &mut used,
        )
    }
    .is_ok()
    {
        dirty.truncate(used as usize / size_of::<RECT>());
    } else {
        dirty.clear();
    }
}
