// SPDX-License-Identifier: GPL-3.0-or-later
//! Measure 3: points or pixels. Our own fixture pages, rendered by
//! headless Chrome at 2× (`render.sh`), are shown in a window of ours on
//! each display at its 2×, and captured at once at the display's points,
//! scaled by the window server, and at its pixels. Both go to PNGs with the
//! pages' truth, for `hootkey-bench run`: at points the detector gets them
//! at scale 1, at pixels after our own downscale. Then a tile's downscale,
//! hash and search, timed at utility and at user-interactive QoS.
//!
//! Only our own pages are captured: each stream's source is our window.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use hootkey_bench::image::{Bgra, load, save_rgb};
use hootkey_bench::pipeline::{self, Config, Times};
use hootkey_vision::ClassicDetector;
use serde_json::{Value, json};

use crate::Ctx;
use crate::procs::{self, QOS_USER_INTERACTIVE, QOS_UTILITY};
use crate::sck::{self, Cfg, Held, Pixels, R, Res, Stream};
use crate::util::{p50_p95_max, sleep_ms};
use crate::windows;

pub const PAGES: [&str; 4] = [
    "canvas-light",
    "canvas-dark",
    "elements-light",
    "elements-dark",
];

/// The newest complete frame of a stream on `source`, as BGRA.
fn capture(ctx: &Ctx, d: &sck::Display, i: usize, res: Res, source: R) -> Result<Bgra, String> {
    let held: Arc<Mutex<Option<Held>>> = Arc::new(Mutex::new(None));
    let h2 = held.clone();
    let handler: sck::Handler = Box::new(move |f| {
        if f.info.status == 0 {
            *h2.lock().unwrap_or_else(PoisonError::into_inner) = Some(f.hold());
        }
    });
    let log = ctx.log.clone();
    let events: sck::Events = Box::new(move |what, detail| {
        log.rec(
            "stream_event",
            json!({ "d": i, "what": what, "detail": detail }),
        );
    });
    let cfg = Cfg {
        res,
        source: Some(source),
        depth: 3,
        fps: 60.0,
    };
    let stream = Stream::new(d, sck::filter(d, None), &cfg, handler, events)?;
    stream.start()?;
    sleep_ms(800);
    let _ = stream.stop();
    let h = held
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or("no complete frame")?;
    let p = Pixels::of(&h.0).ok_or("no pixels")?;
    let mut px = Vec::with_capacity(p.w * p.h * 4);
    for y in 0..p.h {
        px.extend_from_slice(&p.bytes()[y * p.stride..y * p.stride + p.w * 4]);
    }
    Ok(Bgra { w: p.w, h: p.h, px })
}

/// The page's truth at another device pixel ratio: boxes divided by `div`.
fn truth_at(truth: &Value, div: f64) -> Value {
    let mut t = truth.clone();
    let scale = |v: &mut Value| {
        if let Some(n) = v.as_f64() {
            *v = json!((n / div).round() as i64);
        }
    };
    if let Some(o) = t.as_object_mut() {
        let dpr = o.get("dpr").and_then(Value::as_f64).unwrap_or(2.0);
        o.insert("dpr".into(), json!(dpr / div));
        for k in ["width", "height"] {
            if let Some(v) = o.get_mut(k) {
                scale(v);
            }
        }
        if let Some(Value::Array(els)) = o.get_mut("elements") {
            for e in els {
                for k in ["x", "y", "w", "h"] {
                    if let Some(v) = e.get_mut(k) {
                        scale(v);
                    }
                }
            }
        }
    }
    t
}

fn save(dir: &Path, name: &str, img: &Bgra) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    save_rgb(
        &dir.join(format!("{name}.png")),
        img.w,
        img.h,
        &img.to_rgb(),
    )
}

fn write_json(dir: &Path, name: &str, v: &Value) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    fs::write(dir.join(format!("{name}.json")), v.to_string()).map_err(|e| e.to_string())
}

/// How far two images of the same size are apart: mean absolute
/// difference per channel, and the share of channels off by more than 2.
fn diff(a: &Bgra, b: &Bgra) -> Option<(f64, f64)> {
    if a.w != b.w || a.h != b.h {
        return None;
    }
    let mut sum = 0u64;
    let mut off = 0u64;
    let mut n = 0u64;
    for (pa, pb) in a.px.as_chunks::<4>().0.iter().zip(b.px.as_chunks::<4>().0) {
        for c in 0..3 {
            let d = pa[c].abs_diff(pb[c]);
            sum += u64::from(d);
            off += u64::from(d > 2);
            n += 1;
        }
    }
    Some((sum as f64 / n as f64, off as f64 / n as f64))
}

pub fn points(ctx: &Ctx) -> Result<(), String> {
    let renders = ctx.opts.renders.clone().ok_or("--renders DIR is needed")?;
    let out = ctx.log.dir.join("points");
    let mut captured: Vec<(Res, usize, Bgra)> = Vec::new();
    for (i, d) in ctx.displays.iter().enumerate() {
        let local = R::new(40.0, 60.0, 1280.0, 800.0);
        let frame = R::new(d.frame.x + local.x, d.frame.y + local.y, local.w, local.h);
        for name in PAGES {
            let img = load(&renders.join(format!("{name}.png")))?;
            let truth: Value = serde_json::from_str(
                &fs::read_to_string(renders.join(format!("{name}.json")))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let cg = windows::image(&img.px, img.w, img.h, img.w * 4).ok_or("no CGImage")?;
            windows::show_image(cg, frame, d.scale)?;
            sleep_ms(700);
            for res in [Res::Points, Res::Pixels] {
                let got = capture(ctx, d, i, res, local)?;
                let (pct, div) = match res {
                    Res::Points => (100, 2.0),
                    Res::Pixels => (200, 1.0),
                };
                let set = out.join(format!("{}-{i}", res.name()));
                let file = format!("{name}-{pct}");
                save(&set, &file, &got)?;
                write_json(&set.join("raw"), &file, &truth_at(&truth, div))?;
                let vs_render = if res == Res::Pixels {
                    diff(&got, &img)
                } else {
                    None
                };
                ctx.log.rec(
                    "captured",
                    json!({
                        "d": i, "res": res.name(), "page": name, "w": got.w, "h": got.h,
                        "vs_render": vs_render.map(|(m, o)| json!({ "mean_abs": m, "share_over_2": o })),
                    }),
                );
                captured.push((res, i, got));
            }
            windows::hide_images()?;
            sleep_ms(300);
        }
    }
    // Chrome's own renders, for reference: the 2× PNGs as they are.
    for name in PAGES {
        let src = renders.join(format!("{name}.png"));
        let set = out.join("render");
        fs::create_dir_all(set.join("raw")).map_err(|e| e.to_string())?;
        fs::copy(&src, set.join(format!("{name}-200.png"))).map_err(|e| e.to_string())?;
        fs::copy(
            renders.join(format!("{name}.json")),
            set.join("raw").join(format!("{name}-200.json")),
        )
        .map_err(|e| e.to_string())?;
    }
    ctx.log.say("points: captured; now the tile times by QoS");
    qos(ctx, &captured)?;
    ctx.log.say("points: done");
    Ok(())
}

/// A tile's downscale, hash and search, on a thread at each QoS, over the
/// captured images: at points with scale 1, at pixels with scale 2.
fn qos(ctx: &Ctx, captured: &[(Res, usize, Bgra)]) -> Result<(), String> {
    let rounds = 3;
    for class in [
        QOS_UTILITY,
        QOS_USER_INTERACTIVE,
        QOS_UTILITY,
        QOS_USER_INTERACTIVE,
    ] {
        for res in [Res::Points, Res::Pixels] {
            let imgs: Vec<(usize, Bgra)> = captured
                .iter()
                .filter(|c| c.0 == res)
                .map(|c| (c.1, c.2.clone()))
                .collect();
            let scale = match res {
                Res::Points => 1.0,
                Res::Pixels => 2.0,
            };
            let handle = thread::spawn(move || {
                let set = procs::set_qos(class);
                let cfg = Config::default();
                let mut det = ClassicDetector::new(cfg.params);
                let mut times = Times::default();
                let t0 = procs::own();
                for _ in 0..rounds {
                    for (_, img) in &imgs {
                        let _ = pipeline::detect(&mut det, img, scale, &cfg, &mut times);
                    }
                }
                let t1 = procs::own();
                (set, times, t1.cycles - t0.cycles, t1.cpu_s - t0.cpu_s)
            });
            let (set, times, cycles, cpu_s) =
                handle.join().map_err(|_| "the QoS thread panicked")?;
            let tile: Vec<f64> = times
                .downscale
                .iter()
                .zip(&times.hash)
                .zip(&times.search)
                .map(|((a, b), c)| a + b + c)
                .collect();
            let pct = |v: &[f64]| {
                let (a, b, c) = p50_p95_max(v);
                json!([a, b, c])
            };
            ctx.log.rec(
                "qos",
                json!({
                    "qos": procs::qos_name(class), "set": set, "res": res.name(),
                    "tiles": tile.len(), "tile_us": pct(&tile),
                    "downscale_us": pct(&times.downscale), "hash_us": pct(&times.hash),
                    "search_us": pct(&times.search), "cycles": cycles, "cpu_s": cpu_s,
                }),
            );
            let (a, b, _) = p50_p95_max(&tile);
            println!(
                "{} {}: tile p50 {a:.0} µs, p95 {b:.0} µs",
                procs::qos_name(class),
                res.name()
            );
        }
    }
    Ok(())
}
