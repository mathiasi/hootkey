// SPDX-License-Identifier: GPL-3.0-or-later
//! The timed runs: triggers at random intervals, and what the observer saw.

use std::fs::File;
use std::io::Write;
use std::thread::sleep;
use std::time::Duration;

use crate::checks;
use crate::clock;
use crate::hints::{COLORS, Hint, Random, layout};
use crate::observer::{self, Observer, Record};
use crate::stage::{self, Display, Extra, Kind, Mode, Shown};

#[derive(Clone, Debug)]
pub struct Options {
    pub command: String,
    pub kind: Kind,
    pub mode: Mode,
    pub hints: usize,
    pub triggers: usize,
    pub minutes: u64,
    pub seconds: u64,
    pub prompt: bool,
    pub log: Option<String>,
    pub extra: Extra,
    /// `crate-run`: show on this display only.
    pub only: Option<usize>,
    /// `crate-run`: the labels' look, by name (`crate_run::style`).
    pub style: String,
}

pub fn dispatch(o: &Options) -> Result<(), String> {
    if o.command == "check" {
        let allowed = observer::allowed() || (o.prompt && observer::ask());
        println!(
            "screen recording allowed: {}",
            if allowed { "yes" } else { "no" }
        );
        return Ok(());
    }
    // Only these two do without capture.
    if !matches!(o.command.as_str(), "show" | "idle") && !observer::allowed() {
        return Err("not allowed to record the screen; run: mac-overlay check --prompt".into());
    }
    let mut log = Log::open(o.log.as_deref())?;
    match o.command.as_str() {
        "run" => {
            let v = Variant {
                kind: o.kind,
                mode: o.mode,
                hints: o.hints,
                triggers: o.triggers,
                extra: o.extra,
            };
            run(v, &mut log)
        }
        "crate-run" => crate::crate_run::run(o.hints, o.triggers, o.only, &o.style, &mut log),
        "crate-idle" => crate::crate_run::idle(o.seconds),
        "suite" => suite(&mut log),
        "tune" => tune(&mut log),
        "checks" => checks::checks(),
        "idle" => checks::idle(o.kind),
        "cold" => checks::cold(o.kind, o.minutes),
        _ => checks::show(o.kind, o.mode, o.seconds),
    }
}

pub struct Log(Option<File>);

impl Log {
    fn open(path: Option<&str>) -> Result<Self, String> {
        path.map(|p| File::create(p).map_err(|e| format!("{p}: {e}")))
            .transpose()
            .map(Self)
    }

    pub fn line(&mut self, fields: &str) {
        if let Some(f) = &mut self.0 {
            // A spike's log: a full disk shows up as a short log.
            let _ = writeln!(f, "{{{fields}}}");
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Variant {
    pub kind: Kind,
    pub mode: Mode,
    pub hints: usize,
    pub triggers: usize,
    pub extra: Extra,
}

/// Where the marker goes: below the menu bar, away from the corners.
pub fn markers(displays: &[Display]) -> Vec<(f64, f64)> {
    displays.iter().map(|_| (200.0, 200.0)).collect()
}

fn hints_for(displays: &[Display], n: usize, seed: u64) -> Vec<Vec<Hint>> {
    displays.iter().map(|d| layout(n, d.w, d.h, seed)).collect()
}

#[derive(Clone, Debug)]
pub struct Trigger {
    pub t0: u64,
    pub color: usize,
    pub shown: Shown,
    /// The app in front when the hints went away again.
    pub front_after: i32,
}

/// One show and hide, 150 ms apart.
pub fn trigger(
    displays: &[Display],
    markers: &[(f64, f64)],
    n: usize,
    index: u64,
) -> Result<Trigger, String> {
    // The hook knows nothing about hints: their layout comes after t0 in
    // Hootkey, but it isn't the overlay's cost.
    let hints = hints_for(displays, n, index);
    let markers = markers.to_vec();
    let color = index as usize % COLORS.len();
    let t0 = clock::now();
    let shown = stage::with(move |s, _| s.show(&hints, &markers, color, index))?;
    sleep(Duration::from_millis(150));
    let front_after = stage::with(|s, _| s.hide())?;
    Ok(Trigger {
        t0,
        color,
        shown,
        front_after,
    })
}

/// When the trigger's colour was first on screen, and whether another
/// trigger's colour came before it.
pub fn seen(record: &Record, t: &Trigger, next: u64) -> (Option<u64>, bool) {
    let code = t.color as u8 + 1;
    let mut stale = false;
    for c in record.changes.iter().filter(|c| c.at > t.t0 && c.at < next) {
        if c.code == code {
            return (Some(c.at), stale);
        }
        stale |= c.code != 0;
    }
    (None, stale)
}

pub fn pct(values: &[f64], p: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub fn row(values: &[f64]) -> String {
    format!(
        "{:.1} / {:.1} / {:.1}",
        pct(values, 50.0),
        pct(values, 95.0),
        pct(values, 100.0)
    )
}

fn ms(from: u64, to: u64) -> f64 {
    (to as f64 - from as f64) / 1e6
}

pub fn run(v: Variant, log: &mut Log) -> Result<(), String> {
    let displays = stage::build_with(v.kind, v.mode, v.hints, v.extra)?;
    let markers = markers(&displays);
    let observer = Observer::start(&displays, &markers)?;
    sleep(Duration::from_secs(1));
    let mut random = Random::new(7);
    let mut triggers = Vec::new();
    for i in 0..v.triggers as u64 {
        triggers.push(trigger(&displays, &markers, v.hints, i)?);
        sleep(Duration::from_millis(300 + random.below(300)));
    }
    sleep(Duration::from_millis(500));
    let presented = stage::with(|s, _| s.presented())?;
    let end = clock::now();
    let focus = triggers
        .iter()
        .filter(|t| t.shown.front != t.front_after)
        .count();
    println!(
        "\n{} {}{}{}, {} hints, {} triggers; front app changed in {focus}",
        v.kind.name(),
        v.mode.name(),
        if v.extra.hot { " hot" } else { "" },
        if v.extra.unsynced { " unsynced" } else { "" },
        v.hints,
        v.triggers
    );
    for t in triggers.iter().filter(|t| t.shown.front != t.front_after) {
        println!(
            "  front app: {} to {}",
            clock::executable(t.shown.front),
            clock::executable(t.front_after)
        );
    }
    for (d, display) in displays.iter().enumerate() {
        let record = observer.records[d]
            .lock()
            .map_err(|_| "the observer panicked")?;
        let (mut main, mut t1s, mut t2s, mut metal) = (vec![], vec![], vec![], vec![]);
        let (mut missed, mut stale) = (0, 0);
        let mut first = None;
        for (i, t) in triggers.iter().enumerate() {
            let next = triggers.get(i + 1).map_or(end, |n| n.t0);
            let (t2, was_stale) = seen(&record, t, next);
            let t1 = ms(t.t0, t.shown.t1.get(d).copied().unwrap_or(t.t0));
            let drawn = presented
                .iter()
                .find(|(pd, pt, at)| *pd == d && *pt == i as u64 && *at > 0)
                .map(|(_, _, at)| ms(t.t0, *at));
            let t2 = t2.map(|at| ms(t.t0, at));
            log.line(&format!(
                "\"kind\":\"{}\",\"mode\":\"{}\",\"hot\":{},\"unsynced\":{},\"hints\":{},\"display\":{d},\"trigger\":{i},\
                 \"main_ms\":{:.3},\"t1_ms\":{t1:.3},\"t2_ms\":{},\"presented_ms\":{},\
                 \"stale\":{was_stale},\"focus\":{}",
                v.kind.name(),
                v.mode.name(),
                v.extra.hot,
                v.extra.unsynced,
                v.hints,
                ms(t.t0, t.shown.started),
                number(t2),
                number(drawn),
                t.shown.front != t.front_after
            ));
            // The first is reported on its own: it warms things up.
            if i == 0 {
                first = t2;
                continue;
            }
            main.push(ms(t.t0, t.shown.started));
            t1s.push(t1);
            missed += usize::from(t2.is_none());
            stale += usize::from(was_stale);
            t2s.extend(t2);
            metal.extend(drawn);
        }
        println!(
            "  {} ({}x{} at {}, {} Hz), ms p50 / p95 / max",
            display.name, display.w, display.h, display.scale, display.hz
        );
        println!("    main thread {}", row(&main));
        println!("    t1          {}", row(&t1s));
        println!(
            "    t2          {}  (first {}; {missed} missed, {stale} stale first, {} frames seen)",
            row(&t2s),
            number(first),
            record.frames
        );
        if !metal.is_empty() {
            println!("    presented   {}  ({} of them)", row(&metal), metal.len());
        }
    }
    Ok(())
}

fn number(v: Option<f64>) -> String {
    v.map_or("null".into(), |v| format!("{v:.3}"))
}

/// What might shorten the way to the screen, one change at a time.
fn tune(log: &mut Log) -> Result<(), String> {
    let hot = Extra {
        hot: true,
        unsynced: false,
    };
    let unsynced = Extra {
        hot: false,
        unsynced: true,
    };
    for (kind, extra) in [
        (Kind::Layers, Extra::default()),
        (Kind::Layers, hot),
        (Kind::Metal, Extra::default()),
        (Kind::Metal, hot),
        (Kind::Metal, unsynced),
    ] {
        run(
            Variant {
                kind,
                mode: Mode::Always,
                hints: 300,
                triggers: 100,
                extra,
            },
            log,
        )?;
    }
    Ok(())
}

fn suite(log: &mut Log) -> Result<(), String> {
    let sizes = [(300, 200), (50, 60), (1000, 60)];
    for (hints, triggers) in sizes {
        for kind in [Kind::Layers, Kind::Metal] {
            for mode in [Mode::Always, Mode::Order] {
                run(
                    Variant {
                        kind,
                        mode,
                        hints,
                        triggers,
                        extra: Extra::default(),
                    },
                    log,
                )?;
            }
        }
    }
    checks::checks()?;
    for kind in [Kind::Layers, Kind::Metal] {
        checks::idle(kind)?;
    }
    Ok(())
}
