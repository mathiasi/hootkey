// SPDX-License-Identifier: GPL-3.0-or-later
//! Measure 2: pixels on demand, three ways, for 1, 4 and 16 tiles nearest
//! a random point and the whole display: the stream's newest frame held, a
//! copy of our own kept from dirty rects, and a screenshot per read. And
//! measure 3's memory: what a stream's queue holds at depths 3 to 8, and
//! whether holding the newest frame makes the stream drop frames.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hootkey_tilecache::TileGrid;
use serde_json::json;

use crate::Ctx;
use crate::chrome::{Chrome, page_url};
use crate::procs;
use crate::rec::{Tally, counts_json, gaps_ms};
use crate::sck::{self, Cfg, Display, Held, Pixels, R, Res, Stream};
use crate::util::{Random, now_ns, p50_p95_max, sleep_ms, wall_ms};

const NONE: u8 = 0;
const HOLD: u8 = 1;
const COPY: u8 = 2;
const VERIFY: u8 = 3;

struct Shadow {
    px: Vec<u8>,
    w: usize,
    h: usize,
    ready: bool,
}

struct Shared {
    mode: AtomicU8,
    held: Mutex<Option<Arc<Held>>>,
    shadow: Mutex<Shadow>,
    tally: Arc<Tally>,
    /// Per copied frame: µs, and pixels copied.
    copies: Mutex<Vec<(f64, f64)>>,
    /// Per checked frame: bytes that differ from the copy, and bytes checked.
    checks: Mutex<Vec<(u64, u64)>>,
    frames: AtomicU64,
    /// The stream's surfaces seen: ID and bytes.
    surfaces: Mutex<HashMap<u32, usize>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A rect in output pixels, clamped to `w`×`h`: x0, y0, x1, y1.
fn px_rect(r: &R, k: f64, w: usize, h: usize) -> (usize, usize, usize, usize) {
    let c = |v: f64, max: usize| (v.max(0.0) as usize).min(max);
    (
        c((r.x * k).floor(), w),
        c((r.y * k).floor(), h),
        c(((r.x + r.w) * k).ceil(), w),
        c(((r.y + r.h) * k).ceil(), h),
    )
}

fn copy_rect(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    r: (usize, usize, usize, usize),
) {
    let (x0, y0, x1, y1) = r;
    if x1 <= x0 {
        return;
    }
    for y in y0..y1 {
        let s = y * src_stride + x0 * 4;
        let d = y * dst_stride + x0 * 4;
        dst[d..d + (x1 - x0) * 4].copy_from_slice(&src[s..s + (x1 - x0) * 4]);
    }
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mode: AtomicU8::new(NONE),
            held: Mutex::new(None),
            shadow: Mutex::new(Shadow {
                px: Vec::new(),
                w: 0,
                h: 0,
                ready: false,
            }),
            tally: Tally::new(),
            copies: Mutex::new(Vec::new()),
            checks: Mutex::new(Vec::new()),
            frames: AtomicU64::new(0),
            surfaces: Mutex::new(HashMap::new()),
        })
    }

    fn frame(&self, f: &sck::Frame<'_>) {
        self.tally.add(f);
        if f.info.status != 0 {
            return;
        }
        let n = self.frames.fetch_add(1, Ordering::Relaxed);
        if let Some((id, bytes)) = sck::surface(f.sample) {
            lock(&self.surfaces).insert(id, bytes);
        }
        match self.mode.load(Ordering::Relaxed) {
            HOLD => *lock(&self.held) = Some(Arc::new(f.hold())),
            COPY | VERIFY => {
                let t = now_ns();
                let Some(p) = Pixels::of(f.sample) else {
                    return;
                };
                let mut s = lock(&self.shadow);
                let mut copied = 0.0;
                if !s.ready || s.w != p.w || s.h != p.h {
                    s.w = p.w;
                    s.h = p.h;
                    s.px.resize(p.w * p.h * 4, 0);
                    let (w, h) = (p.w, p.h);
                    copy_rect(p.bytes(), p.stride, &mut s.px, w * 4, (0, 0, w, h));
                    s.ready = true;
                    copied = (w * h) as f64;
                } else {
                    let (w, h) = (s.w, s.h);
                    // Dirty rects are in the output's own pixels (trial
                    // 1: a pixel stream's are twice a points stream's).
                    for r in &f.info.dirty {
                        let pr = px_rect(r, 1.0, w, h);
                        copied += ((pr.2 - pr.0) * (pr.3 - pr.1)) as f64;
                        copy_rect(p.bytes(), p.stride, &mut s.px, w * 4, pr);
                    }
                }
                let us = (now_ns() - t) as f64 / 1e3;
                lock(&self.copies).push((us, copied));
                if self.mode.load(Ordering::Relaxed) == VERIFY && n % 30 == 0 {
                    let (w, h) = (s.w, s.h);
                    let mut differ = 0u64;
                    for y in 0..h {
                        let a = &p.bytes()[y * p.stride..y * p.stride + w * 4];
                        let b = &s.px[y * w * 4..(y + 1) * w * 4];
                        if a != b {
                            differ += a.iter().zip(b).filter(|(x, y)| x != y).count() as u64;
                        }
                    }
                    lock(&self.checks).push((differ, (w * h * 4) as u64));
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Size {
    Tiles(usize),
    /// The tiles' bounding box, read row by row as one rect.
    Box(usize),
    Whole,
}

impl Size {
    fn name(self) -> String {
        match self {
            Self::Tiles(n) => format!("{n}"),
            Self::Box(n) => format!("{n} box"),
            Self::Whole => "whole".into(),
        }
    }
}

/// The read's rects in output pixels, and their bounding box in points.
fn read_area(
    d: &Display,
    k: f64,
    size: Size,
    random: &mut Random,
) -> (Vec<(usize, usize, usize, usize)>, R) {
    let (w, h) = (d.frame.w, d.frame.h);
    let (ow, oh) = ((w * k).round() as usize, (h * k).round() as usize);
    match size {
        Size::Whole => (vec![(0, 0, ow, oh)], R::new(0.0, 0.0, w, h)),
        Size::Tiles(n) | Size::Box(n) => {
            let grid = TileGrid::new(
                (w as u32, h as u32),
                TileGrid::DEFAULT_TILE,
                TileGrid::DEFAULT_OVERLAP,
            )
            .expect("a display has tiles");
            let px = random.below(w as u64) as f64;
            let py = random.below(h as u64) as f64;
            let mut tiles: Vec<_> = grid.tiles().collect();
            let dist = |t: &hootkey_core::Rect| {
                let cx = f64::from(t.x) + f64::from(t.w) / 2.0 - px;
                let cy = f64::from(t.y) + f64::from(t.h) / 2.0 - py;
                cx * cx + cy * cy
            };
            tiles.sort_by(|a, b| dist(a).total_cmp(&dist(b)));
            tiles.truncate(n);
            let rects: Vec<R> = tiles
                .iter()
                .map(|t| {
                    R::new(
                        f64::from(t.x),
                        f64::from(t.y),
                        f64::from(t.w),
                        f64::from(t.h),
                    )
                })
                .collect();
            let bbox = rects
                .iter()
                .copied()
                .reduce(|a, b| a.union(&b))
                .unwrap_or_default();
            if matches!(size, Size::Box(_)) {
                return (vec![px_rect(&bbox, k, ow, oh)], bbox);
            }
            (rects.iter().map(|r| px_rect(r, k, ow, oh)).collect(), bbox)
        }
    }
}

/// Copies `rects` of an image into `out`, row by row: the read's pixels in
/// memory.
fn gather(src: &[u8], stride: usize, rects: &[(usize, usize, usize, usize)], out: &mut Vec<u8>) {
    out.clear();
    for &(x0, y0, x1, y1) in rects {
        for y in y0..y1 {
            let s = y * stride + x0 * 4;
            out.extend_from_slice(&src[s..s + (x1 - x0) * 4]);
        }
    }
}

fn scroll_chrome(ctx: &Ctx, d: &Display, i: usize) -> Result<Chrome, String> {
    let frame = R::new(
        d.frame.x + d.frame.w * 0.1,
        d.frame.y + d.frame.h * 0.075,
        (d.frame.w * 0.8).round(),
        (d.frame.h * 0.85).round(),
    );
    let url = page_url(
        &ctx.pages.join("scenes.html"),
        &format!("t0={}&each=100000000&plan=scroll", wall_ms()),
    );
    let c = Chrome::start(&ctx.work, &format!("scroll-{i}"), &url, frame, false)?;
    ctx.log.rec(
        "chrome",
        json!({ "d": i, "asked": frame.json(), "frame": c.frame().map(|f| f.json()) }),
    );
    sleep_ms(3000);
    Ok(c)
}

fn events(ctx: &Ctx, d: usize) -> sck::Events {
    let log = ctx.log.clone();
    Box::new(move |what, detail| {
        log.rec(
            "stream_event",
            json!({ "d": d, "what": what, "detail": detail }),
        );
    })
}

fn stream_for(
    ctx: &Ctx,
    d: &Display,
    i: usize,
    cfg: &Cfg,
    sh: &Arc<Shared>,
) -> Result<Stream, String> {
    let s2 = sh.clone();
    let handler: sck::Handler = Box::new(move |f| s2.frame(f));
    Stream::new(d, sck::filter(d, None), cfg, handler, events(ctx, i))
}

pub fn reads(ctx: &Ctx) -> Result<(), String> {
    let n = ctx.opts.n;
    let mut random = Random::new(5);
    let mut out = Vec::new();
    for (i, d) in ctx.displays.iter().enumerate() {
        if ctx.opts.only.is_some_and(|o| o != i) {
            continue;
        }
        for scene in ["still", "scroll"] {
            let chrome = if scene == "scroll" {
                Some(scroll_chrome(ctx, d, i)?)
            } else {
                None
            };
            for res in ctx.opts.res_list.clone() {
                if scene == "still" && res == Res::Points && !ctx.opts.all {
                    continue;
                }
                let k = res.k(d);
                let cfg = Cfg::new(res, ctx.opts.depth, 60.0);
                let (ow, oh) = cfg.size(d);
                out.reserve((ow * oh * 4 * 5 / 4).saturating_sub(out.capacity()));
                for reader in ["held", "copy", "shot"] {
                    if !ctx.opts.readers.iter().any(|r| r == reader) {
                        continue;
                    }
                    let sh = Shared::new();
                    sh.mode.store(
                        match reader {
                            "held" => HOLD,
                            "copy" => COPY,
                            _ => NONE,
                        },
                        Ordering::Relaxed,
                    );
                    let stream = stream_for(ctx, d, i, &cfg, &sh)?;
                    let start_ms = stream.start()?;
                    sleep_ms(1500);
                    sh.tally.take();
                    lock(&sh.copies).clear();
                    sh.tally.keep.store(true, Ordering::Relaxed);
                    let t_pass = now_ns();
                    let mut plan: Vec<Size> = [
                        Size::Tiles(1),
                        Size::Tiles(4),
                        Size::Tiles(16),
                        Size::Box(16),
                        Size::Whole,
                    ]
                    .into_iter()
                    .flat_map(|s| std::iter::repeat_n(s, n))
                    .collect();
                    random.shuffle(&mut plan);
                    for size in plan {
                        let (rects, bbox) = read_area(d, k, size, &mut random);
                        let t0 = now_ns();
                        let mut extra = json!({});
                        let ok = match reader {
                            "held" => {
                                let h = lock(&sh.held).clone();
                                match h.as_deref().and_then(|h| Pixels::of(&h.0)) {
                                    Some(p) => {
                                        gather(p.bytes(), p.stride, &rects, &mut out);
                                        let got = h.as_ref().map_or(t0, |h| h.1);
                                        extra = json!({ "age_ms": t0.saturating_sub(got) as f64 / 1e6 });
                                        true
                                    }
                                    None => false,
                                }
                            }
                            "copy" => {
                                let s = lock(&sh.shadow);
                                if s.ready {
                                    gather(&s.px, s.w * 4, &rects, &mut out);
                                    true
                                } else {
                                    false
                                }
                            }
                            _ => match sck::screenshot(&stream.filter, d, res, bbox) {
                                Ok(shot) => {
                                    extra = json!({ "image_ms": shot.image_ms, "bytes_ms": shot.bytes_ms,
                                                    "w": shot.w, "h": shot.h, "stride": shot.stride });
                                    out.clear();
                                    // SAFETY: the data is alive; its bytes are read once.
                                    out.extend_from_slice(unsafe {
                                        shot.data.as_bytes_unchecked()
                                    });
                                    true
                                }
                                Err(e) => {
                                    extra = json!({ "error": e });
                                    false
                                }
                            },
                        };
                        let ms = (now_ns() - t0) as f64 / 1e6;
                        ctx.log.rec(
                            "read",
                            json!({
                                "d": i, "scene": scene, "res": res.name(), "reader": reader,
                                "size": size.name(), "tiles": rects.len(), "bytes": out.len(),
                                "ok": ok, "ms": ms, "extra": extra,
                            }),
                        );
                        sleep_ms(150 + random.below(100));
                    }
                    let secs = (now_ns() - t_pass) as f64 / 1e9;
                    let times = sh.tally.take_completes();
                    let gaps = gaps_ms(&times);
                    let (counts, _) = sh.tally.take();
                    let copies = std::mem::take(&mut *lock(&sh.copies));
                    let cu: Vec<f64> = copies.iter().map(|c| c.0).collect();
                    let (c50, c95, cmax) = p50_p95_max(&cu);
                    ctx.log.rec(
                        "pass",
                        json!({
                            "d": i, "scene": scene, "res": res.name(), "reader": reader,
                            "start_ms": start_ms, "seconds": secs, "counts": counts_json(&counts),
                            "complete_per_s": times.len() as f64 / secs,
                            "gaps_over_25ms": gaps.iter().filter(|g| **g > 25.0).count(),
                            "gap_max_ms": gaps.iter().copied().fold(0.0, f64::max),
                            "copy_us": [c50, c95, cmax], "copies": cu.len(),
                            "copy_px_mean": copies.iter().map(|c| c.1).sum::<f64>() / copies.len().max(1) as f64,
                            "copy_cpu_s": cu.iter().sum::<f64>() / 1e6,
                        }),
                    );
                    println!(
                        "display {i} {scene} {} {reader}: {:.1} complete/s, copy p50 {c50:.0} µs",
                        res.name(),
                        times.len() as f64 / secs
                    );
                    let _ = stream.stop();
                    drop(stream);
                    sleep_ms(500);
                }
                if scene == "scroll" {
                    // Is the held frame right outside its dirty rects? The
                    // copy built from dirty rects is compared with whole
                    // frames, one in 30.
                    let sh = Shared::new();
                    sh.mode.store(VERIFY, Ordering::Relaxed);
                    let stream = stream_for(ctx, d, i, &cfg, &sh)?;
                    stream.start()?;
                    sleep_ms(6000);
                    let _ = stream.stop();
                    let checks = std::mem::take(&mut *lock(&sh.checks));
                    ctx.log.rec(
                        "verify",
                        json!({
                            "d": i, "res": res.name(), "checked": checks.len(),
                            "frames_differing": checks.iter().filter(|c| c.0 > 0).count(),
                            "bytes_differing": checks.iter().map(|c| c.0).sum::<u64>(),
                            "bytes_checked": checks.iter().map(|c| c.1).sum::<u64>(),
                        }),
                    );
                }
            }
            drop(chrome);
            sleep_ms(1000);
        }
    }
    ctx.log.say("reads: done");
    Ok(())
}

pub fn depth(ctx: &Ctx) -> Result<(), String> {
    let names = ["WindowServer", "replayd"];
    ctx.log.rec(
        "memory",
        json!({ "at": "start", "own": procs::own().footprint, "top": procs::memory_mb(&names) }),
    );
    for (i, d) in ctx.displays.iter().enumerate() {
        if ctx.opts.only.is_some_and(|o| o != i) {
            continue;
        }
        let chrome = scroll_chrome(ctx, d, i)?;
        let mut cases = Vec::new();
        for depth in [3, 4, 6, 8] {
            for hold in [false, true] {
                cases.push((Res::Pixels, depth, hold));
            }
        }
        cases.push((Res::Points, 3, false));
        cases.push((Res::Points, 8, false));
        cases.push((Res::Points, 3, true));
        for (res, depth, hold) in cases {
            let before = procs::own().footprint;
            let top_before = procs::memory_mb(&names);
            let sh = Shared::new();
            sh.mode
                .store(if hold { HOLD } else { NONE }, Ordering::Relaxed);
            let cfg = Cfg::new(res, depth, 60.0);
            let stream = stream_for(ctx, d, i, &cfg, &sh)?;
            stream.start()?;
            sleep_ms(1500);
            sh.tally.take();
            sh.tally.keep.store(true, Ordering::Relaxed);
            let t = now_ns();
            sleep_ms(5000);
            let secs = (now_ns() - t) as f64 / 1e9;
            let times = sh.tally.take_completes();
            let gaps = gaps_ms(&times);
            let (counts, _) = sh.tally.take();
            let after = procs::own().footprint;
            let top_after = procs::memory_mb(&names);
            let surfaces = std::mem::take(&mut *lock(&sh.surfaces));
            let pool: usize = surfaces.values().sum();
            ctx.log.rec(
                "depth",
                json!({
                    "d": i, "res": res.name(), "depth": depth, "hold": hold,
                    "size": cfg.size(d), "counts": counts_json(&counts),
                    "complete_per_s": times.len() as f64 / secs,
                    "gaps_over_25ms": gaps.iter().filter(|g| **g > 25.0).count(),
                    "gap_max_ms": gaps.iter().copied().fold(0.0, f64::max),
                    "own_before": before, "own_after": after,
                    "top_before": top_before, "top_after": top_after,
                    "surfaces": surfaces.len(), "surface_bytes": pool,
                }),
            );
            println!(
                "display {i} {} depth {depth} hold {hold}: {:.1} complete/s, {} surfaces, {:.0} MB",
                res.name(),
                times.len() as f64 / secs,
                surfaces.len(),
                pool as f64 / 1_048_576.0
            );
            *lock(&sh.held) = None;
            let _ = stream.stop();
            drop(stream);
            sleep_ms(1000);
        }
        drop(chrome);
        sleep_ms(1000);
    }
    ctx.log.say("depth: done");
    Ok(())
}
