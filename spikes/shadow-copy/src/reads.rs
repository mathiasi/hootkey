// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads at random times, as hotkeys would come, while the capture thread
//! waits: on a still screen (`reads`) and while Spike B's page scrolls
//! (`scroll`).

use std::path::Path;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::capture::{self, Capture, CaptureLog, ReadTiming, Reader, Reading, Setup};
use crate::census;
use crate::drive::Scrolling;
use crate::gpu::{OutputInfo, Rect};
use crate::stats::{Log, ms3, pct};
use crate::tiles;

pub const TIMEOUT_MS: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Tiles(usize),
    All,
    Full,
}

impl Size {
    pub fn label(self) -> String {
        match self {
            Size::Tiles(n) => n.to_string(),
            Size::All => "all".into(),
            Size::Full => "full".into(),
        }
    }
}

pub const SIZES: [Size; 5] = [
    Size::Tiles(1),
    Size::Tiles(4),
    Size::Tiles(16),
    Size::All,
    Size::Full,
];

/// A small deterministic generator, so runs read in the same order.
pub struct Lcg(u64);

impl Lcg {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo)
    }

    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

#[derive(Serialize)]
struct ReadRec<'a> {
    kind: &'static str,
    phase: &'a str,
    monitor: &'a str,
    reader: &'a str,
    part: u8,
    size: String,
    tiles: usize,
    px: u64,
    /// The capture thread was inside `AcquireNextFrame` when the read began.
    waiting: bool,
    cold: bool,
    #[serde(flatten)]
    t: ReadTiming,
}

#[derive(Serialize)]
struct CaptureRec<'a> {
    kind: &'static str,
    phase: &'a str,
    monitor: &'a str,
    reader: &'a str,
    part: u8,
    seconds: f32,
    frames: usize,
    image_frames: usize,
    frames_per_s: f32,
    timeouts: u64,
    reopens: u32,
    errors: &'a [String],
    dirty_mpx_p50: f32,
    handle_us_p50: f32,
    handle_us_p95: f32,
    handle_us_max: f32,
    lock_us_p95: f32,
    lock_us_max: f32,
    gpu_us_p50: f32,
    gpu_us_p95: f32,
    gpu_samples: usize,
    capture_core_pct: f32,
    process_core_pct: f32,
}

/// The rects to read for `size`, nearest the monitor's centre first (a
/// stand-in for the cursor); empty for `Full`.
pub fn rects_for(size: Size, grid: &[Rect], info: &OutputInfo) -> Vec<Rect> {
    match size {
        Size::Tiles(n) => tiles::nearest(grid, n, info.w / 2, info.h / 2),
        Size::All => grid.to_vec(),
        Size::Full => Vec::new(),
    }
}

/// A buffer big enough for every size, touched once so page faults don't
/// land in the first reads.
pub fn buffer(info: &OutputInfo, grid: &[Rect]) -> Vec<u8> {
    let most = grid
        .iter()
        .map(Rect::area)
        .sum::<u64>()
        .max(u64::from(info.w) * u64::from(info.h));
    let mut v = vec![1u8; most as usize * 4];
    v.clear();
    v
}

/// Cycles of the capture thread and of the process, at one moment.
struct Mark {
    at: Instant,
    capture: u64,
    process: u64,
}

fn mark(cap: &Capture) -> Mark {
    let s = census::snapshot_process_only();
    Mark {
        at: Instant::now(),
        capture: census::thread_cycles(cap.state.tid.load(Ordering::Acquire)),
        process: s,
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_rec<'a>(
    phase: &'a str,
    info: &'a OutputInfo,
    reading: Reading,
    part: u8,
    log: &'a CaptureLog,
    from: &Mark,
    to: &Mark,
    cps: f64,
) -> CaptureRec<'a> {
    let secs = to.at.duration_since(from.at).as_secs_f32();
    let frames: Vec<_> = log.frames.iter().filter(|f| f.part == part).collect();
    let images: Vec<_> = frames.iter().filter(|f| f.image).collect();
    let handle: Vec<f32> = frames.iter().map(|f| f.handle_us).collect();
    let lock: Vec<f32> = images.iter().map(|f| f.lock_us).collect();
    let gpu: Vec<f32> = images.iter().filter_map(|f| f.gpu_us).collect();
    let dirty: Vec<f32> = images.iter().map(|f| f.dirty_px as f32 / 1e6).collect();
    let core = |c: u64| (c as f64 / cps / f64::from(secs) * 100.0) as f32;
    CaptureRec {
        kind: "capture",
        phase,
        monitor: &info.name,
        reader: reading.name(),
        part,
        seconds: secs,
        frames: frames.len(),
        image_frames: images.len(),
        frames_per_s: images.len() as f32 / secs,
        timeouts: log.timeouts,
        reopens: log.reopens,
        errors: &log.errors,
        dirty_mpx_p50: pct(&dirty, 50.0),
        handle_us_p50: pct(&handle, 50.0),
        handle_us_p95: pct(&handle, 95.0),
        handle_us_max: crate::stats::max(&handle),
        lock_us_p95: pct(&lock, 95.0),
        lock_us_max: crate::stats::max(&lock),
        gpu_us_p50: pct(&gpu, 50.0),
        gpu_us_p95: pct(&gpu, 95.0),
        gpu_samples: gpu.len(),
        capture_core_pct: core(to.capture.saturating_sub(from.capture)),
        process_core_pct: core(to.process.saturating_sub(from.process)),
    }
}

fn print_capture(r: &CaptureRec) {
    println!(
        "  capture {} {} part {}: {:.1} s, {} frames ({:.1} with an image/s), dirty {:.2} Mpx p50, \
         handle {:.0}/{:.0}/{:.0} µs, lock p95 {:.0} µs (max {:.0}), shadow copy on the GPU {:.0}/{:.0} µs (n={}), \
         capture thread {:.3}% of a core, process {:.3}%, timeouts {}, reopens {}, errors {:?}",
        r.monitor,
        r.reader,
        r.part,
        r.seconds,
        r.frames,
        r.frames_per_s,
        r.dirty_mpx_p50,
        r.handle_us_p50,
        r.handle_us_p95,
        r.handle_us_max,
        r.lock_us_p95,
        r.lock_us_max,
        r.gpu_us_p50,
        r.gpu_us_p95,
        r.gpu_samples,
        r.capture_core_pct,
        r.process_core_pct,
        r.timeouts,
        r.reopens,
        r.errors
    );
}

struct Done {
    size: Size,
    cold: bool,
    waiting: bool,
    t: ReadTiming,
}

fn print_reads(info: &OutputInfo, reading: Reading, done: &[Done]) {
    println!(
        "  | {} | reader | size | n | total ms p50 / p95 / max | wait ms p50 / p95 / max | gpu ms p50 | copy ms p50 | MB | capture waiting | not served | blank |",
        info.name
    );
    let mut sizes: Vec<(Size, bool)> = Vec::new();
    for d in done {
        if !sizes.contains(&(d.size, d.cold)) {
            sizes.push((d.size, d.cold));
        }
    }
    for (size, cold) in sizes {
        let v: Vec<&Done> = done
            .iter()
            .filter(|d| d.size == size && d.cold == cold)
            .collect();
        let served: Vec<&&Done> = v.iter().filter(|d| d.t.served).collect();
        let total: Vec<f32> = served.iter().map(|d| d.t.total_us).collect();
        let wait: Vec<f32> = served.iter().map(|d| d.t.wait_us).collect();
        let gpu: Vec<f32> = served.iter().map(|d| d.t.gpu_us).collect();
        let copy: Vec<f32> = served.iter().map(|d| d.t.copy_us).collect();
        let mb = served.first().map_or(0.0, |d| d.t.bytes as f32 / 1e6);
        println!(
            "  | | {} | {}{} | {} | {} | {} | {:.2} | {:.2} | {:.1} | {}/{} | {} | {} |",
            reading.name(),
            size.label(),
            if cold { " (cold)" } else { "" },
            v.len(),
            ms3(&total),
            ms3(&wait),
            pct(&gpu, 50.0) / 1000.0,
            pct(&copy, 50.0) / 1000.0,
            mb,
            v.iter().filter(|d| d.waiting).count(),
            v.len(),
            v.len() - served.len(),
            served.iter().filter(|d| d.t.blank).count(),
        );
    }
}

/// Reads on a still screen: each size `per_size` times in a shuffled order,
/// 100–250 ms apart, then `cold` reads of 16 tiles after 2.5 s each. The
/// `shared` and `none` readers only read 1 tile and all tiles, `per_size / 4`
/// times each, and no cold ones: each read may wait for the capture thread's
/// `AcquireNextFrame` to return, up to its 1 s timeout or more.
pub fn reads(
    log: &Log,
    outputs: &[OutputInfo],
    readers: &[Reading],
    per_size: usize,
    cold: usize,
) -> Result<(), String> {
    let cps = census::cycles_per_second();
    let mut rng = Lcg::new(7);
    for info in outputs {
        let grid = tiles::grid(info.w, info.h, info.scale);
        let mut out = buffer(info, &grid);
        for &reading in readers {
            let (cap, reader) = capture::start(Setup {
                info,
                reading,
                device: None,
                reader_device: None,
                timeout_ms: TIMEOUT_MS,
            })
            .map_err(|e| format!("{} {}: {e}", info.name, reading.name()))?;
            thread::sleep(Duration::from_millis(500));
            let mut plan: Vec<Size> = if reading != Reading::Own {
                [Size::Tiles(1), Size::All]
                    .iter()
                    .flat_map(|&s| std::iter::repeat_n(s, (per_size / 4).max(1)))
                    .collect()
            } else {
                SIZES
                    .iter()
                    .flat_map(|&s| std::iter::repeat_n(s, per_size))
                    .collect()
            };
            rng.shuffle(&mut plan);
            let from = mark(&cap);
            let mut done = Vec::new();
            let mut one = |size: Size, is_cold: bool, out: &mut Vec<u8>| {
                let rects = rects_for(size, &grid, info);
                let waiting = cap.state.waiting.load(Ordering::Acquire);
                let t = reader.read(&rects, size == Size::Full, out);
                log.write(&ReadRec {
                    kind: "read",
                    phase: "reads",
                    monitor: &info.name,
                    reader: reading.name(),
                    part: 0,
                    size: size.label(),
                    tiles: rects.len(),
                    px: if size == Size::Full {
                        u64::from(info.w) * u64::from(info.h)
                    } else {
                        rects.iter().map(Rect::area).sum()
                    },
                    waiting,
                    cold: is_cold,
                    t,
                });
                done.push(Done {
                    size,
                    cold: is_cold,
                    waiting,
                    t,
                });
            };
            for size in plan {
                thread::sleep(Duration::from_millis(rng.range(100, 250)));
                one(size, false, &mut out);
            }
            if reading == Reading::Own {
                for _ in 0..cold {
                    thread::sleep(Duration::from_millis(2500));
                    one(Size::Tiles(16), true, &mut out);
                }
            }
            let to = mark(&cap);
            let caplog = cap.stop();
            let rec = capture_rec("reads", info, reading, 0, &caplog, &from, &to, cps);
            log.write(&rec);
            print_capture(&rec);
            print_reads(info, reading, &done);
            drop(reader);
            log.flush();
        }
    }
    Ok(())
}

/// Spike B's page scrolling on `info` for `seconds`: the first half without
/// reads, the second with a read every 250–400 ms (1, 4, 16 and all tiles in
/// turn), once per reader.
pub fn scroll(
    log: &Log,
    info: &OutputInfo,
    readers: &[Reading],
    seconds: u64,
    page: &Path,
) -> Result<(), String> {
    let cps = census::cycles_per_second();
    let mut rng = Lcg::new(11);
    let grid = tiles::grid(info.w, info.h, info.scale);
    let mut out = buffer(info, &grid);
    let half = Duration::from_secs(seconds / 2);
    for &reading in readers {
        let scenario = Scrolling::start(info, page)?;
        let started = capture::start(Setup {
            info,
            reading,
            device: None,
            reader_device: None,
            timeout_ms: TIMEOUT_MS,
        });
        let (cap, reader) = match started {
            Ok(x) => x,
            Err(e) => {
                scenario.stop();
                return Err(format!("{} {}: {e}", info.name, reading.name()));
            }
        };
        thread::sleep(Duration::from_millis(500));
        let m0 = mark(&cap);
        thread::sleep(half);
        let m1 = mark(&cap);
        cap.state.part.store(1, Ordering::Release);
        let sizes = [Size::Tiles(1), Size::Tiles(4), Size::Tiles(16), Size::All];
        let mut done = Vec::new();
        let mut i = 0;
        while m1.at.elapsed() < half {
            thread::sleep(Duration::from_millis(rng.range(250, 400)));
            let size = sizes[i % sizes.len()];
            i += 1;
            let rects = rects_for(size, &grid, info);
            let waiting = cap.state.waiting.load(Ordering::Acquire);
            let t = reader.read(&rects, false, &mut out);
            log.write(&ReadRec {
                kind: "read",
                phase: "scroll",
                monitor: &info.name,
                reader: reading.name(),
                part: 1,
                size: size.label(),
                tiles: rects.len(),
                px: rects.iter().map(Rect::area).sum(),
                waiting,
                cold: false,
                t,
            });
            done.push(Done {
                size,
                cold: false,
                waiting,
                t,
            });
        }
        let m2 = mark(&cap);
        let caplog = cap.stop();
        scenario.stop();
        for (part, from, to) in [(0u8, &m0, &m1), (1, &m1, &m2)] {
            let rec = capture_rec("scroll", info, reading, part, &caplog, from, to, cps);
            log.write(&rec);
            print_capture(&rec);
        }
        for f in &caplog.frames {
            #[derive(Serialize)]
            struct FrameLine<'a> {
                kind: &'static str,
                monitor: &'a str,
                reader: &'a str,
                #[serde(flatten)]
                f: &'a capture::FrameRec,
            }
            log.write(&FrameLine {
                kind: "frame",
                monitor: &info.name,
                reader: reading.name(),
                f,
            });
        }
        print_reads(info, reading, &done);
        drop(reader);
        log.flush();
        thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}

/// One read of the whole monitor, so a reader device has done its first work.
pub fn warm(reader: &Reader, out: &mut Vec<u8>) -> ReadTiming {
    reader.read(&[], true, out)
}
