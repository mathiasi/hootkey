// SPDX-License-Identifier: GPL-3.0-or-later
//! Measures 4 to 8: what an open stream costs on a still screen and while
//! scrolling, how long opening takes, what macOS shows, a full-screen
//! video with the stream open and stopped, and lock and display sleep.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use crate::chrome::{Chrome, page_url};
use crate::procs::{self, Own, Proc};
use crate::rec::{Tally, counts_json, gaps_ms};
use crate::rects::url_of;
use crate::sck::{self, Cfg, R, Res, Stream};
use crate::util::{Log, ms_since, now_ns, sleep_ms, wall_ms};
use crate::windows::{self, Listed};
use crate::{Ctx, GOLDEN_GATE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    None,
    Open,
    Slowed,
    Stopped,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Open => "open",
            Self::Slowed => "slowed",
            Self::Stopped => "stopped",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        Ok(match s {
            "none" => Self::None,
            "open" => Self::Open,
            "slowed" => Self::Slowed,
            "stopped" => Self::Stopped,
            _ => return Err(format!("{s}: none, open, slowed or stopped")),
        })
    }
}

/// Streams on some displays, each with its tally.
pub struct Set {
    pub streams: Vec<(usize, Stream)>,
    pub tallies: Vec<(usize, Arc<Tally>)>,
}

fn events(log: &Arc<Log>, d: usize) -> sck::Events {
    let log = log.clone();
    Box::new(move |what, detail| {
        log.rec(
            "stream_event",
            json!({ "d": d, "what": what, "detail": detail }),
        );
    })
}

impl Set {
    /// Streams on `which` displays, made and started.
    pub fn open(ctx: &Ctx, which: &[usize], res: Res, fps: f64) -> Result<Self, String> {
        let mut set = Self {
            streams: Vec::new(),
            tallies: Vec::new(),
        };
        for &i in which {
            let d = &ctx.displays[i];
            let tally = Tally::new();
            let t2 = tally.clone();
            let handler: sck::Handler = Box::new(move |f| t2.add(f));
            let cfg = Cfg::new(res, ctx.opts.depth, fps);
            let s = Stream::new(d, sck::filter(d, None), &cfg, handler, events(&ctx.log, i))?;
            let ms = s.start()?;
            ctx.log
                .rec("started", json!({ "d": i, "ms": ms, "cfg": cfg.json() }));
            set.streams.push((i, s));
            set.tallies.push((i, tally));
        }
        Ok(set)
    }

    pub fn update(&self, ctx: &Ctx, res: Res, fps: f64) -> Result<(), String> {
        for (i, s) in &self.streams {
            let ms = s.update(&ctx.displays[*i], &Cfg::new(res, ctx.opts.depth, fps))?;
            ctx.log
                .rec("updated", json!({ "d": i, "fps": fps, "ms": ms }));
        }
        Ok(())
    }

    pub fn stop(&self, ctx: &Ctx) {
        for (i, s) in &self.streams {
            let r = s.stop();
            ctx.log
                .rec("stopped", json!({ "d": i, "result": format!("{r:?}") }));
        }
    }

    pub fn start(&self, ctx: &Ctx) -> Result<(), String> {
        for (i, s) in &self.streams {
            let ms = s.start()?;
            ctx.log.rec("started", json!({ "d": i, "ms": ms }));
        }
        Ok(())
    }

    /// Frames by status on each display since the last take.
    pub fn take(&self) -> Value {
        Value::Array(
            self.tallies
                .iter()
                .map(|(i, t)| {
                    let (c, area) = t.take();
                    json!({ "d": i, "counts": counts_json(&c), "dirty_area": area })
                })
                .collect(),
        )
    }
}

/// Builds `state` on `which` displays.
pub fn build(ctx: &Ctx, which: &[usize], state: State, res: Res) -> Result<Option<Set>, String> {
    Ok(match state {
        State::None => None,
        State::Open => Some(Set::open(ctx, which, res, 60.0)?),
        State::Slowed => {
            let s = Set::open(ctx, which, res, 60.0)?;
            s.update(ctx, res, 1.0)?;
            Some(s)
        }
        State::Stopped => {
            let s = Set::open(ctx, which, res, 60.0)?;
            s.stop(ctx);
            Some(s)
        }
    })
}

struct Sample {
    at: u64,
    own: Own,
    all: HashMap<i32, Proc>,
    idle_s: f64,
    locked: bool,
}

fn sample() -> Sample {
    Sample {
        at: now_ns(),
        own: procs::own(),
        all: procs::all(),
        idle_s: procs::idle_s(),
        locked: procs::locked(),
    }
}

/// One slice's costs as a log line.
fn slice(ctx: &Ctx, what: Value, a: &Sample, b: &Sample, frames: Value, extra: Value) {
    let secs = (b.at - a.at) as f64 / 1e9;
    let (by, total) = procs::delta(&a.all, &b.all);
    let mut top: Vec<(&String, &f64)> = by.iter().collect();
    top.sort_by(|x, y| y.1.total_cmp(x.1));
    let top: Vec<Value> = top
        .iter()
        .take(10)
        .map(|(k, v)| json!([k, (**v / secs * 1e4).round() / 1e2]))
        .collect();
    let pct = |s: f64| (s / secs * 1e5).round() / 1e3;
    let mut v = json!({
        "what": what, "secs": secs,
        "own_cycles": b.own.cycles - a.own.cycles,
        "own_cpu_pct": pct(b.own.cpu_s - a.own.cpu_s),
        "own_wakeups": b.own.wakeups - a.own.wakeups,
        "windowserver_pct": pct(by.get("WindowServer").copied().unwrap_or(0.0)),
        "replayd_pct": pct(by.get("replayd").copied().unwrap_or(0.0)),
        "all_pct": pct(total),
        "top_pct": top,
        "input": b.idle_s < secs,
        "locked": a.locked || b.locked,
        "frames": frames,
    });
    if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
        m.extend(e);
    }
    ctx.log.rec("slice", v);
}

pub fn idle(ctx: &Ctx) -> Result<(), String> {
    let all: Vec<usize> = (0..ctx.displays.len()).collect();
    let states = [State::None, State::Open, State::Slowed, State::Stopped];
    let res = ctx.opts.res_list[0];
    ctx.log.rec("busy_hz", json!({ "hz": procs::busy_hz() }));
    for round in 0..ctx.opts.rounds {
        for k in 0..states.len() {
            let state = states[(k + round) % states.len()];
            let set = build(ctx, &all, state, res)?;
            sleep_ms(3000);
            if let Some(s) = &set {
                s.take();
            }
            let a = sample();
            sleep_ms(ctx.opts.slice_s * 1000);
            let b = sample();
            let frames = set.as_ref().map_or(Value::Null, Set::take);
            slice(
                ctx,
                json!({ "state": state.name(), "round": round, "res": res.name() }),
                &a,
                &b,
                frames,
                json!({}),
            );
            println!("round {round} {}: done", state.name());
            if let Some(s) = set {
                if matches!(state, State::Open | State::Slowed) {
                    s.stop(ctx);
                }
            }
            ctx.log.flush();
        }
    }
    ctx.log.say("idle: done");
    Ok(())
}

pub fn busy(ctx: &Ctx) -> Result<(), String> {
    let res = ctx.opts.res_list[0];
    ctx.log.rec("busy_hz", json!({ "hz": procs::busy_hz() }));
    for round in 0..ctx.opts.rounds {
        for (i, d) in ctx.displays.iter().enumerate() {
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
            let chrome = Chrome::start(&ctx.work, &format!("busy-{i}"), &url, frame, false)?;
            sleep_ms(4000);
            let order = if round % 2 == 0 {
                [State::None, State::Open]
            } else {
                [State::Open, State::None]
            };
            for state in order {
                let set = build(ctx, &[i], state, res)?;
                sleep_ms(2000);
                if let Some(s) = &set {
                    s.take();
                }
                let a = sample();
                sleep_ms(ctx.opts.slice_s * 1000);
                let b = sample();
                let frames = set.as_ref().map_or(Value::Null, Set::take);
                let ours = procs::tree(&b.all, chrome.pid);
                let chrome_pct =
                    procs::delta_of(&a.all, &b.all, &ours) / ((b.at - a.at) as f64 / 1e9) * 100.0;
                slice(
                    ctx,
                    json!({ "state": state.name(), "round": round, "d": i, "res": res.name() }),
                    &a,
                    &b,
                    frames,
                    json!({ "chrome_pct": chrome_pct }),
                );
                println!("busy round {round} display {i} {}: done", state.name());
                if let Some(s) = set {
                    s.stop(ctx);
                }
            }
            drop(chrome);
        }
    }
    ctx.log.say("busy: done");
    Ok(())
}

/// The first complete frame's arrival after `t0`, in ms, waiting up to `ms`.
fn first_after(t: &Tally, t0: u64, ms: u64) -> Option<f64> {
    let end = now_ns() + ms * 1_000_000;
    while now_ns() < end {
        let first = t
            .completes
            .lock()
            .ok()
            .and_then(|c| c.iter().copied().find(|&x| x >= t0));
        if let Some(f) = first {
            return Some((f - t0) as f64 / 1e6);
        }
        sleep_ms(2);
    }
    None
}

pub fn open(ctx: &Ctx) -> Result<(), String> {
    let n = ctx.opts.n;
    for res in ctx.opts.res_list.clone() {
        for (i, d) in ctx.displays.iter().enumerate() {
            // Kept: the same stream stopped and started again.
            let tally = Tally::new();
            tally.keep.store(true, Ordering::Relaxed);
            let t2 = tally.clone();
            let cfg = Cfg::new(res, ctx.opts.depth, 60.0);
            let s = Stream::new(
                d,
                sck::filter(d, None),
                &cfg,
                Box::new(move |f| t2.add(f)),
                events(&ctx.log, i),
            )?;
            for k in 0..n {
                let t0 = now_ns();
                let start_ms = s.start()?;
                let first = first_after(&tally, t0, 2000);
                sleep_ms(800);
                let (c, _) = tally.take();
                let stop_ms = s.stop()?;
                ctx.log.rec(
                    "open",
                    json!({ "how": "kept", "d": i, "res": res.name(), "k": k, "start_ms": start_ms,
                            "first_ms": first, "stop_ms": stop_ms, "counts": counts_json(&c) }),
                );
                sleep_ms(500);
            }
            drop(s);
            // New: what can be captured fetched again, and a new stream.
            for k in 0..n {
                let tally = Tally::new();
                tally.keep.store(true, Ordering::Relaxed);
                let t2 = tally.clone();
                let t0 = now_ns();
                let content = sck::content()?;
                let content_ms = ms_since(t0);
                let ds = sck::displays(&content);
                let dd = ds
                    .iter()
                    .find(|x| x.id == d.id)
                    .ok_or("the display is gone")?;
                let s = Stream::new(
                    dd,
                    sck::filter(dd, None),
                    &cfg,
                    Box::new(move |f| t2.add(f)),
                    events(&ctx.log, i),
                )?;
                let made_ms = ms_since(t0);
                let start_ms = s.start()?;
                let first = first_after(&tally, t0, 2000);
                sleep_ms(800);
                let (c, _) = tally.take();
                let _ = s.stop();
                ctx.log.rec(
                    "open",
                    json!({ "how": "new", "d": i, "res": res.name(), "k": k, "content_ms": content_ms,
                            "made_ms": made_ms, "start_ms": start_ms, "first_ms": first,
                            "counts": counts_json(&c) }),
                );
                sleep_ms(500);
            }
        }
    }
    // Slowing and speeding up a running stream, while frames come.
    let res = ctx.opts.res_list[0];
    for (i, d) in ctx.displays.iter().enumerate() {
        let frame = R::new(d.frame.x + 80.0, d.frame.y + 80.0, 1000.0, 720.0);
        let url = page_url(
            &ctx.pages.join("scenes.html"),
            &format!("t0={}&each=100000000&plan=scroll", wall_ms()),
        );
        let chrome = Chrome::start(&ctx.work, &format!("update-{i}"), &url, frame, false)?;
        sleep_ms(3000);
        let set = Set::open(ctx, &[i], res, 60.0)?;
        let tally = set.tallies[0].1.clone();
        tally.keep.store(true, Ordering::Relaxed);
        for k in 0..ctx.opts.n.min(8) {
            sleep_ms(2000);
            tally.take_completes();
            let t_slow = now_ns();
            let slow_ms = set.streams[0]
                .1
                .update(d, &Cfg::new(res, ctx.opts.depth, 1.0))?;
            sleep_ms(3500);
            let slow_frames = tally.take_completes();
            let t_fast = now_ns();
            let fast_ms = set.streams[0]
                .1
                .update(d, &Cfg::new(res, ctx.opts.depth, 60.0))?;
            let first_fast = first_after(&tally, t_fast, 2000);
            sleep_ms(1000);
            let fast_frames = tally.take_completes();
            let rel = |v: &[u64], t: u64| {
                v.iter()
                    .map(|x| (*x as f64 - t as f64) / 1e6)
                    .collect::<Vec<_>>()
            };
            ctx.log.rec(
                "update",
                json!({ "d": i, "res": res.name(), "k": k, "slow_ms": slow_ms, "fast_ms": fast_ms,
                        "slow_frames_ms": rel(&slow_frames, t_slow),
                        "first_fast_ms": first_fast,
                        "fast_gaps_ms": gaps_ms(&fast_frames).iter().take(10).copied().collect::<Vec<_>>() }),
            );
        }
        set.stop(ctx);
        drop(set);
        drop(chrome);
    }
    ctx.log.say("open: done");
    Ok(())
}

/// The windows that matter for what macOS shows: in the menu bar's
/// height on each display, above normal windows, and any window between
/// the apps' and the Dock's layers, where alerts go.
fn shown(ctx: &Ctx) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let ours = std::process::id() as i32;
    for w in windows::windows() {
        if w.pid == ours {
            continue;
        }
        let in_bar = ctx
            .displays
            .iter()
            .any(|d| w.frame.y >= d.frame.y && w.frame.y < d.frame.y + 40.0 && w.frame.h <= 40.0);
        let alert = w.layer > 0 && w.layer < 20;
        if (in_bar && w.layer >= 20) || alert {
            out.insert(describe(&w));
        }
    }
    out
}

fn describe(w: &Listed) -> String {
    format!(
        "{} layer {} at {:.0},{:.0} {:.0}×{:.0} alpha {:.2}",
        w.owner, w.layer, w.frame.x, w.frame.y, w.frame.w, w.frame.h, w.alpha
    )
}

pub fn watch(ctx: &Ctx) -> Result<(), String> {
    let all: Vec<usize> = (0..ctx.displays.len()).collect();
    let res = ctx.opts.res_list[0];
    let phases: Vec<State> = ctx
        .opts
        .phases
        .split(',')
        .map(State::parse)
        .collect::<Result<_, _>>()?;
    let t_end = now_ns() + ctx.opts.seconds * 1_000_000_000;
    let mut last = shown(ctx);
    ctx.log.rec(
        "shown",
        json!({ "at": "start", "windows": last.iter().collect::<Vec<_>>() }),
    );
    let mut asleep: Vec<bool> = ctx.displays.iter().map(|d| procs::asleep(d.id)).collect();
    let mut locked = procs::locked();
    let mut set: Option<Set> = None;
    let mut k = 0;
    while now_ns() < t_end {
        let state = phases[k % phases.len()];
        k += 1;
        // Move from the last phase to this one.
        match (state, set.is_some()) {
            (State::None, _) => {
                if let Some(s) = set.take() {
                    s.stop(ctx);
                }
            }
            (_, false) => set = build(ctx, &all, state, res)?,
            (State::Open, true) => {
                let s = set.as_ref().expect("checked");
                let _ = s.start(ctx);
                let _ = s.update(ctx, res, 60.0);
            }
            (State::Slowed, true) => {
                let s = set.as_ref().expect("checked");
                let _ = s.start(ctx);
                s.update(ctx, res, 1.0)?;
            }
            (State::Stopped, true) => set.as_ref().expect("checked").stop(ctx),
        }
        windows::label(&format!("Spike L: {}", state.name()))?;
        ctx.log.say(&format!("phase {}", state.name()));
        let phase_end = (now_ns() + ctx.opts.each_ms * 1_000_000).min(t_end);
        while now_ns() < phase_end {
            sleep_ms(1000);
            let now_shown = shown(ctx);
            if now_shown != last {
                let came: Vec<_> = now_shown.difference(&last).collect();
                let went: Vec<_> = last.difference(&now_shown).collect();
                ctx.log.rec(
                    "shown",
                    json!({ "phase": state.name(), "came": came, "went": went }),
                );
                last = now_shown;
            }
            let now_asleep: Vec<bool> = ctx.displays.iter().map(|d| procs::asleep(d.id)).collect();
            let now_locked = procs::locked();
            if now_asleep != asleep || now_locked != locked {
                ctx.log.rec(
                    "power",
                    json!({ "asleep": now_asleep, "locked": now_locked }),
                );
                asleep = now_asleep;
                locked = now_locked;
            }
            let frames = set.as_ref().map_or(Value::Null, Set::take);
            ctx.log.rec(
                "second",
                json!({ "phase": state.name(), "frames": frames, "idle_s": procs::idle_s(),
                        "locked": locked, "asleep": asleep }),
            );
            ctx.log.flush();
        }
    }
    if let Some(s) = set.take() {
        s.stop(ctx);
    }
    windows::label("")?;
    ctx.log.say("watch: done");
    Ok(())
}

pub fn fullscreen(ctx: &Ctx) -> Result<(), String> {
    let res = ctx.opts.res_list[0];
    let d = &ctx.displays[0];
    ctx.log.rec("busy_hz", json!({ "hz": procs::busy_hz() }));
    let all: Vec<usize> = (0..ctx.displays.len()).collect();
    let set = Set::open(ctx, &all, res, 60.0)?;
    set.stop(ctx);
    let mut open = false;
    let mut k = 0;
    // Chrome didn't play macOS's 60 s video past its end, so each round
    // has a new Chrome and fits in one play: four slices, the stream
    // stopped and open in turn, ABBA, the order flipped each round.
    for round in 0..ctx.opts.rounds {
        let url = page_url(
            &ctx.pages.join("scenes.html"),
            &format!(
                "t0={}&each=100000000&plan=full&video={}",
                wall_ms(),
                url_of(GOLDEN_GATE)
            ),
        );
        let chrome = Chrome::start(
            &ctx.work,
            &format!("full-{round}"),
            &url,
            R::new(d.frame.x + 100.0, d.frame.y + 100.0, 1200.0, 800.0),
            true,
        )?;
        sleep_ms(5000);
        // Our Chrome's largest window on screen: the page, full screen.
        // Its title says whether the video element plays, and where it is.
        let page = || {
            windows::windows()
                .into_iter()
                .filter(|w| w.pid == chrome.pid && w.layer == 0)
                .max_by(|a, b| a.frame.area().total_cmp(&b.frame.area()))
        };
        let state = |w: &Option<Listed>| {
            json!({
                "frame": w.as_ref().map(|w| w.frame.json()),
                "covers_display": w.as_ref().is_some_and(|w| (w.frame.w - d.frame.w).abs() < 1.0 && (w.frame.h - d.frame.h).abs() < 1.0),
                "title": w.as_ref().and_then(|w| w.title.clone()),
            })
        };
        ctx.log
            .rec("full", json!({ "round": round, "page": state(&page()) }));
        let order = if round % 2 == 0 {
            [State::Stopped, State::Open, State::Open, State::Stopped]
        } else {
            [State::Open, State::Stopped, State::Stopped, State::Open]
        };
        for which in order {
            let want = matches!(which, State::Open);
            if want && !open {
                set.start(ctx)?;
            } else if !want && open {
                set.stop(ctx);
            }
            open = want;
            sleep_ms(1000);
            set.take();
            let before = state(&page());
            let a = sample();
            sleep_ms(ctx.opts.slice_s * 1000);
            let b = sample();
            let frames = set.take();
            let tree = procs::tree(&b.all, chrome.pid);
            let chrome_pct =
                procs::delta_of(&a.all, &b.all, &tree) / ((b.at - a.at) as f64 / 1e9) * 100.0;
            let now = page();
            slice(
                ctx,
                json!({ "state": which.name(), "k": k, "round": round, "res": res.name() }),
                &a,
                &b,
                frames,
                json!({ "chrome_pct": chrome_pct, "page_before": before, "page": state(&now) }),
            );
            println!("full-screen round {round} slice {k} {}: done", which.name());
            k += 1;
        }
        if open {
            set.stop(ctx);
            open = false;
        }
        drop(chrome);
        sleep_ms(2000);
    }
    drop(set);
    ctx.log.say("fullscreen: done");
    Ok(())
}
