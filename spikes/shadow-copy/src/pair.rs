// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether two monitors of one GPU can share a capture device. Each monitor
//! has its own capture thread waiting in `AcquireNextFrame`, which holds the
//! device's lock while it waits. One monitor gets a new frame at every vsync
//! from a small window of ours, the other is left as it is. On one shared
//! device and on a device each, this logs how late the busy monitor's frames
//! are picked up: from the frame's `LastPresentTime` to `AcquireNextFrame`
//! returning it, and the gaps between them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIResource,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use crate::fullscreen::FullScreen;
use crate::gpu::{self, Gpu, OutputInfo};
use crate::stats::{Log, max, pct};

#[derive(Serialize)]
struct PairRec<'a> {
    kind: &'static str,
    /// "shared": both capture threads on one device; "own": a device each.
    device: &'static str,
    busy: &'a str,
    monitor: &'a str,
    seconds: f32,
    frames: u32,
    image_frames: u32,
    timeouts: u32,
    errors: Vec<String>,
    /// From the frame's `LastPresentTime` to `AcquireNextFrame` returning it.
    late_us_p50: f32,
    late_us_p95: f32,
    late_us_max: f32,
    /// Frames picked up more than 50 ms after they were presented.
    late_over_50ms: usize,
    /// Between frames with an image.
    gap_us_p50: f32,
    gap_us_p95: f32,
    gap_us_max: f32,
}

#[derive(Default)]
struct Watch {
    frames: u32,
    image_frames: u32,
    timeouts: u32,
    errors: Vec<String>,
    late: Vec<f32>,
    gaps: Vec<f32>,
}

fn qpc() -> i64 {
    let mut t = 0;
    // SAFETY: an out-pointer that outlives the call.
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    t
}

/// One capture thread's loop, as the backend would run it: a 1 s wait, the
/// frame released at once.
fn watch(g: &Gpu, info: &OutputInfo, stop: &AtomicBool, freq: f64) -> Watch {
    let mut w = Watch::default();
    let dup = match gpu::dxgi_output(info).and_then(|(_, o)| gpu::duplicate(&o, &g.device)) {
        Ok(d) => d,
        Err(e) => {
            w.errors.push(format!("duplicate: {e}"));
            return w;
        }
    };
    let mut last_image: Option<i64> = None;
    while !stop.load(Ordering::Acquire) {
        let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        // SAFETY: the out-pointers outlive the call; no frame is held.
        match unsafe { dup.AcquireNextFrame(1000, &mut fi, &mut res) } {
            Ok(()) => {
                let now = qpc();
                w.frames += 1;
                if fi.LastPresentTime != 0 {
                    w.image_frames += 1;
                    w.late
                        .push(((now - fi.LastPresentTime) as f64 / freq * 1e6) as f32);
                    if let Some(prev) = last_image {
                        w.gaps.push(((now - prev) as f64 / freq * 1e6) as f32);
                    }
                    last_image = Some(now);
                }
                drop(res);
                // SAFETY: a frame is held.
                let _ = unsafe { dup.ReleaseFrame() };
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => w.timeouts += 1,
            Err(e) => {
                w.errors.push(format!("acquire: {e}"));
                break;
            }
        }
    }
    w
}

pub fn pair(log: &Log, all: &[OutputInfo], seconds: u64) -> Result<(), String> {
    let mut by_adapter: BTreeMap<u32, Vec<&OutputInfo>> = BTreeMap::new();
    for o in all {
        by_adapter.entry(o.adapter).or_default().push(o);
    }
    let two = by_adapter
        .values()
        .find(|v| v.len() >= 2)
        .ok_or("no GPU drives two monitors")?;
    let (a, b) = (two[0], two[1]);
    let mut freq = 0;
    // SAFETY: an out-pointer that outlives the call.
    let _ = unsafe { QueryPerformanceFrequency(&mut freq) };
    let freq = freq as f64;
    println!(
        "  | busy | device | monitor | frames with an image | late ms p50 / p95 / max | over 50 ms | gap ms p50 / p95 / max | timeouts |"
    );
    for (busy, other) in [(a, b), (b, a)] {
        let anim = FullScreen::small(busy)?;
        thread::sleep(Duration::from_secs(1));
        for shared in [true, false] {
            let adapter = gpu::adapter(busy.adapter).map_err(|e| e.to_string())?;
            let g1 = gpu::create_device(&adapter).map_err(|e| e.to_string())?;
            gpu::protect(&g1).map_err(|e| e.to_string())?;
            let g2 = if shared {
                g1.clone()
            } else {
                let g = gpu::create_device(&adapter).map_err(|e| e.to_string())?;
                gpu::protect(&g).map_err(|e| e.to_string())?;
                g
            };
            let stop = Arc::new(AtomicBool::new(false));
            let t0 = Instant::now();
            let handles: Vec<_> = [(g1, busy.clone()), (g2, other.clone())]
                .into_iter()
                .map(|(g, info)| {
                    let stop = Arc::clone(&stop);
                    thread::spawn(move || watch(&g, &info, &stop, freq))
                })
                .collect();
            thread::sleep(Duration::from_secs(seconds));
            stop.store(true, Ordering::Release);
            let results: Vec<Watch> = handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect();
            let secs = t0.elapsed().as_secs_f32();
            for (w, info) in results.iter().zip([busy, other]) {
                let rec = PairRec {
                    kind: "pair",
                    device: if shared { "shared" } else { "own" },
                    busy: &busy.name,
                    monitor: &info.name,
                    seconds: secs,
                    frames: w.frames,
                    image_frames: w.image_frames,
                    timeouts: w.timeouts,
                    errors: w.errors.clone(),
                    late_us_p50: pct(&w.late, 50.0),
                    late_us_p95: pct(&w.late, 95.0),
                    late_us_max: max(&w.late),
                    late_over_50ms: w.late.iter().filter(|&&l| l > 50_000.0).count(),
                    gap_us_p50: pct(&w.gaps, 50.0),
                    gap_us_p95: pct(&w.gaps, 95.0),
                    gap_us_max: max(&w.gaps),
                };
                println!(
                    "  | {} | {} | {} | {} | {:.2} / {:.2} / {:.2} | {} | {:.2} / {:.2} / {:.2} | {} |{}",
                    busy.name,
                    rec.device,
                    info.name,
                    w.image_frames,
                    rec.late_us_p50 / 1000.0,
                    rec.late_us_p95 / 1000.0,
                    rec.late_us_max / 1000.0,
                    rec.late_over_50ms,
                    rec.gap_us_p50 / 1000.0,
                    rec.gap_us_p95 / 1000.0,
                    rec.gap_us_max / 1000.0,
                    w.timeouts,
                    if w.errors.is_empty() {
                        String::new()
                    } else {
                        format!(" errors {:?}", w.errors)
                    }
                );
                log.write(&rec);
            }
            log.flush();
            thread::sleep(Duration::from_millis(500));
        }
        anim.finish()?;
    }
    Ok(())
}
