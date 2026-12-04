// SPDX-License-Identifier: GPL-3.0-or-later
//! Measure 1: dirty rects for a caret, typing, a scroll and a video, at
//! points and at pixels at once; and whether our own hints' shows and
//! hides make dirty rects when our app is left out of the filter.

use std::cell::RefCell;
use std::sync::{Mutex, PoisonError};

use hootkey_core::{DEFAULT_ALPHABET, Label, Point, Rect};
use hootkey_overlay::mac::{MacOverlay, monitors};
use hootkey_overlay::{Hint, OverlayRenderer, Style};
use serde_json::json;

use crate::chrome::{Chrome, page_url};
use crate::rec::log_frame;
use crate::sck::{self, Cfg, Frame, Pixels, R, Res, Stream};
use crate::util::{Random, sleep_ms, wall_ms};
use crate::windows::on_main;
use crate::{Ctx, GOLDEN_GATE};

pub const PLAN: [&str; 5] = ["still", "caret", "typing", "scroll", "video"];

fn scene_at(t0: u64, each: u64, now: u64) -> &'static str {
    if now < t0 {
        return "still";
    }
    PLAN.get(((now - t0) / each) as usize)
        .copied()
        .unwrap_or("still")
}

/// Where the scenes' window goes on a display, in global points.
pub fn scenes_frame(d: &sck::Display) -> R {
    R::new(d.frame.x + 80.0, d.frame.y + 80.0, 1000.0, 720.0)
}

fn events(ctx: &Ctx, d: usize, label: &'static str) -> sck::Events {
    let log = ctx.log.clone();
    Box::new(move |what, detail| {
        log.rec(
            "stream_event",
            json!({ "d": d, "label": label, "what": what, "detail": detail }),
        );
    })
}

pub fn rects(ctx: &Ctx) -> Result<(), String> {
    let each = ctx.opts.each_ms;
    let t0 = wall_ms() + 12_000;
    let plan = PLAN.join(",");
    let video = url_of(GOLDEN_GATE);
    let mut chromes = Vec::new();
    for (i, d) in ctx.displays.iter().enumerate() {
        let url = page_url(
            &ctx.pages.join("scenes.html"),
            &format!("t0={t0}&each={each}&plan={plan}&video={video}"),
        );
        let frame = scenes_frame(d);
        let c = Chrome::start(&ctx.work, &format!("scenes-{i}"), &url, frame, false)?;
        ctx.log.rec(
            "chrome",
            json!({ "d": i, "asked": frame.json(), "frame": c.frame().map(|f| f.json()) }),
        );
        chromes.push(c);
    }
    ctx.log
        .rec("plan", json!({ "t0": t0, "each": each, "plan": PLAN }));
    let mut streams = Vec::new();
    for (i, d) in ctx.displays.iter().enumerate() {
        for res in [Res::Points, Res::Pixels] {
            let log = ctx.log.clone();
            let handler: sck::Handler = Box::new(move |f| {
                let scene = scene_at(t0, each, wall_ms());
                log_frame(
                    &log,
                    f,
                    json!({ "d": i, "res": res.name(), "scene": scene }),
                );
            });
            let cfg = Cfg::new(res, 8, 60.0);
            let s = Stream::new(
                d,
                sck::filter(d, None),
                &cfg,
                handler,
                events(ctx, i, res.name()),
            )?;
            let ms = s.start()?;
            ctx.log.rec(
                "started",
                json!({ "d": i, "res": res.name(), "ms": ms, "cfg": cfg.json() }),
            );
            streams.push(s);
        }
    }
    let end = t0 + each * PLAN.len() as u64 + 1000;
    while wall_ms() < end {
        sleep_ms(500);
    }
    // The video scene's title says whether the element played.
    let titles: Vec<_> = crate::windows::windows()
        .into_iter()
        .filter(|w| chromes.iter().any(|c| c.pid == w.pid))
        .map(|w| json!({ "frame": w.frame.json(), "title": w.title }))
        .collect();
    ctx.log.rec("chrome_windows", json!({ "frames": titles }));
    for s in &streams {
        let _ = s.stop();
    }
    drop(streams);
    drop(chromes);
    ctx.log.say("rects: done");
    Ok(())
}

/// A file path as a URL, spaces escaped.
pub fn url_of(path: &str) -> String {
    format!("file://{}", path.replace(' ', "%20"))
}

/// The previous complete frame, for telling whether a dirty rect's pixels
/// changed. It stays in memory.
#[derive(Default)]
struct Prev {
    px: Vec<u8>,
    w: usize,
    h: usize,
}

/// Pixels under the frame's dirty rects that differ from the previous
/// complete frame, and pixels checked; the copy is then brought up to date.
/// None for the first frame, which is copied whole.
fn changed(prev: &Mutex<Prev>, f: &Frame<'_>) -> Option<(u64, u64)> {
    if f.info.status != 0 {
        return None;
    }
    let p = Pixels::of(f.sample)?;
    let mut s = prev.lock().unwrap_or_else(PoisonError::into_inner);
    let (w, h) = (p.w, p.h);
    if s.w != w || s.h != h {
        s.w = w;
        s.h = h;
        s.px = vec![0; w * h * 4];
        for y in 0..h {
            s.px[y * w * 4..(y + 1) * w * 4]
                .copy_from_slice(&p.bytes()[y * p.stride..y * p.stride + w * 4]);
        }
        return None;
    }
    let (mut differ, mut checked) = (0u64, 0u64);
    let clamp = |v: f64, max: usize| (v.max(0.0) as usize).min(max);
    for r in &f.info.dirty {
        let (x0, x1) = (clamp(r.x.floor(), w), clamp((r.x + r.w).ceil(), w));
        let (y0, y1) = (clamp(r.y.floor(), h), clamp((r.y + r.h).ceil(), h));
        if x1 <= x0 {
            continue;
        }
        for y in y0..y1 {
            let a = &p.bytes()[y * p.stride + x0 * 4..y * p.stride + x1 * 4];
            let b = &mut s.px[y * w * 4 + x0 * 4..y * w * 4 + x1 * 4];
            for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
                checked += 1;
                differ += u64::from(pa != pb);
            }
            b.copy_from_slice(a);
        }
    }
    Some((differ, checked))
}

thread_local! {
    static OVERLAY: RefCell<Option<MacOverlay>> = const { RefCell::new(None) };
}

/// `n` random two-key hints on a monitor of `size` pixels.
fn random_hints(size: (u32, u32), scale: f32, n: usize, random: &mut Random) -> Vec<Hint> {
    let glyph = |k: usize| "asdfjkl;gh".chars().nth(k).unwrap_or('?');
    (0..n)
        .filter_map(|i| {
            let (a, b) = (i / 10 % 10, i % 10);
            let label = Label::new(&[DEFAULT_ALPHABET[a], DEFAULT_ALPHABET[b]])?;
            let mut glyphs = ['?'; Label::MAX_LEN];
            glyphs[0] = glyph(a);
            glyphs[1] = glyph(b);
            let w = (60.0 * scale) as u32;
            let h = (20.0 * scale) as u32;
            let x = random.below(u64::from(size.0.saturating_sub(w))) as i32;
            let y = random.below(u64::from(size.1.saturating_sub(h))) as i32;
            Some(Hint {
                label,
                glyphs,
                anchor: Point::new(x, y),
                target: Rect::new(x, y, w, h),
            })
        })
        .collect()
}

pub fn hints(ctx: &Ctx) -> Result<(), String> {
    let n = 300;
    on_main(move |mtm| {
        let mut overlay = MacOverlay::new(mtm, Style::default(), None);
        overlay.set_capacity(n);
        let result = overlay.prepare(&monitors(mtm)).map_err(|e| e.to_string());
        OVERLAY.with_borrow_mut(|o| *o = Some(overlay));
        result
    })??;
    let mons = on_main(|mtm| {
        monitors(mtm)
            .into_iter()
            .map(|m| (m.id, m.size_px, m.scale))
            .collect::<Vec<_>>()
    })?;
    sleep_ms(1000);
    // Our panels are on screen now, so ScreenCaptureKit lists this app.
    let content = sck::content()?;
    let me = sck::own_app(&content).ok_or("ScreenCaptureKit doesn't list this app")?;
    // The curtain stays in when our app is left out, so that the screen
    // under it doesn't count.
    let curtain = sck::curtain_windows(&content, &ctx.displays);
    ctx.log.rec("curtain", json!({ "windows": curtain.len() }));
    let mut random = Random::new(11);
    for excluded in [true, false] {
        let pass = if excluded { "excluded" } else { "included" };
        let mut streams = Vec::new();
        for (i, d) in ctx.displays.iter().enumerate() {
            let log = ctx.log.clone();
            let prev = Mutex::new(Prev::default());
            let handler: sck::Handler = Box::new(move |f| {
                // Whether the pixels under the dirty rects changed: with
                // our app left out, they shouldn't.
                let (differ, checked) = match changed(&prev, f) {
                    Some((a, b)) => (Some(a), Some(b)),
                    None => (None, None),
                };
                log_frame(
                    &log,
                    f,
                    json!({ "d": i, "res": "points", "pass": pass, "differ_px": differ, "checked_px": checked }),
                );
            });
            let filter = sck::filter_except(d, excluded.then_some(&*me), &curtain);
            let s = Stream::new(
                d,
                filter,
                &Cfg::new(Res::Points, 8, 60.0),
                handler,
                events(ctx, i, pass),
            )?;
            s.start()?;
            streams.push(s);
        }
        ctx.log.rec("pass", json!({ "pass": pass }));
        sleep_ms(5000);
        for k in 0..15 {
            let per: Vec<(hootkey_core::MonitorId, Vec<Hint>)> = mons
                .iter()
                .map(|(id, size, scale)| (*id, random_hints(*size, *scale, n, &mut random)))
                .collect();
            on_main(move |_| {
                OVERLAY.with_borrow_mut(|o| {
                    if let Some(o) = o.as_mut() {
                        for (id, h) in &per {
                            let _ = o.show(*id, h);
                        }
                    }
                })
            })?;
            ctx.log.rec("show", json!({ "pass": pass, "k": k }));
            sleep_ms(400);
            on_main(|_| {
                OVERLAY.with_borrow_mut(|o| {
                    if let Some(o) = o.as_mut() {
                        o.hide_all();
                    }
                })
            })?;
            ctx.log.rec("hide", json!({ "pass": pass, "k": k }));
            sleep_ms(1200 + random.below(500));
        }
        sleep_ms(1000);
        for s in &streams {
            let _ = s.stop();
        }
    }
    on_main(|_| OVERLAY.with_borrow_mut(|o| *o = None))?;
    ctx.log.say("hints: done");
    Ok(())
}
