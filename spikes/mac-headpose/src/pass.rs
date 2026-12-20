// SPDX-License-Identifier: GPL-3.0-or-later
//! `pass`: in each posture, a dot on every display's centre and four edges,
//! with every way on the same frames. The rules and the log are Spike N's, so
//! `headpose analyse` reads both systems' passes.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cost::{busy_hz, cycles};
use crate::esc::Esc;
use crate::live::{Crew, Source, beep, head};
use crate::log::{Log, now_ns, r2};
use crate::order::{POINTS, POSTURES, Rng, order, place};
use crate::probe::Opts;
use crate::stage::{self, Display};

const SETTLE_MS: u64 = 1500;
const SAMPLE_MS: u64 = 3000;
/// Seconds a banner stands before a posture's first dot.
const BANNER: u64 = 8;
/// No frame for this long means that the camera has stopped.
const SILENCE: Duration = Duration::from_secs(3);

struct Pass<'a> {
    o: &'a Opts,
    log: Log,
    src: Source,
    crew: Crew,
    /// None when nothing is seen: then Esc isn't ours to take.
    esc: Option<Esc>,
    displays: Vec<Display>,
    last: Instant,
    frames: u64,
    with_pose: u64,
}

/// "main (left), other", for the messages.
fn say(d: &[Display]) -> String {
    let one = |d: &Display| {
        let [l, t, r, b] = d.rect;
        format!("{} {:.0}x{:.0} at {l:.0},{t:.0}", d.name, r - l, b - t)
    };
    d.iter().map(one).collect::<Vec<_>>().join("; ")
}

impl Pass<'_> {
    /// Reads frames for `ms`, or ends the pass: on Esc, on a camera that has
    /// stopped, or on a fault.
    fn wait(&mut self, ms: u64) -> Result<(), String> {
        let until = Instant::now() + Duration::from_millis(ms);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if self.esc.as_ref().is_some_and(Esc::pressed) {
                return Err("Esc stopped it".into());
            }
            // Short waits, so that Esc is seen.
            let shot = self.src.next(left.min(Duration::from_millis(30)))?;
            let Some(shot) = shot else {
                if self.last.elapsed() > SILENCE {
                    return Err("the camera sends no more frames".into());
                }
                continue;
            };
            self.last = Instant::now();
            let (line, read) = self.crew.read(&shot, self.frames)?;
            self.log.put("f", line)?;
            self.frames += 1;
            self.with_pose += u64::from(read[2].is_some());
        }
        Ok(())
    }

    /// The displays must be where they were, or a dot could land elsewhere.
    fn kept(&mut self) -> Result<(), String> {
        let now = stage::displays()?;
        if now == self.displays {
            return Ok(());
        }
        self.log
            .put("monitors-changed", json!({"monitors": monitors(&now)}))?;
        Err("the displays changed during the pass".into())
    }

    fn postures(&mut self, which: &[usize], rng: &mut Rng) -> Result<(), String> {
        self.wait(1500)?;
        for (k, &p) in which.iter().enumerate() {
            let (name, how) = POSTURES[p];
            for s in (1..=BANNER).rev() {
                stage::show_banner(banner(k + 1, which.len(), how, s))?;
                self.wait(1000)?;
            }
            stage::hide_banner()?;
            self.sound("Tink");
            for (d, p) in order(rng, self.displays.len()) {
                self.kept()?;
                let at = place(self.displays[d].rect, p);
                let queued = now_ns() / 1000;
                let shown = stage::show_dot(d, at)?;
                let step = json!({
                    "t": shown / 1000, "queued": queued, "posture": name, "mon": d,
                    "pt": POINTS[p].0, "x": at[0], "y": at[1],
                });
                self.log.put("step", step)?;
                let [yaw, pitch] = drawn(&self.displays, at);
                self.src.turn(yaw, pitch)?;
                if self.o.unseen {
                    self.log.put("really", stage::really()?)?;
                }
                let gone = now_ns().saturating_sub(shown) / 1_000_000;
                self.wait((SETTLE_MS + SAMPLE_MS).saturating_sub(gone))?;
            }
            stage::hide_dot()?;
            self.log.put("posture-end", json!({ "posture": name }))?;
        }
        // A change during the last dot came after its check.
        self.kept()
    }

    fn sound(&self, name: &str) {
        if !self.o.unseen {
            beep(name);
        }
    }
}

/// Where a drawn head looks for a dot: to the user's right for one further
/// right, and up for one higher, within the angles where Vision finds the
/// drawing. So a pass on drawn heads has a known answer.
fn drawn(displays: &[Display], at: [f64; 2]) -> [f64; 2] {
    let edge = |i: usize, pick: fn(f64, f64) -> f64| {
        let all = displays.iter().map(|d| d.rect[i]);
        all.reduce(pick).unwrap_or_default()
    };
    let (l, r) = (edge(0, f64::min), edge(2, f64::max));
    let (t, b) = (edge(1, f64::min), edge(3, f64::max));
    let share = |v: f64, from: f64, to: f64| (v - from) / (to - from).max(1.0);
    [-20.0 * share(at[0], l, r), 6.0 - 12.0 * share(at[1], t, b)]
}

fn banner(k: usize, n: usize, how: &str, s: u64) -> String {
    format!(
        "Position {k} of {n}: {how}\n\nLook at each red dot as you naturally would, until it \
         moves.\nStarts in {s} s. Esc stops."
    )
}

fn monitors(d: &[Display]) -> Value {
    d.iter()
        .map(|d| json!({"name": d.name, "rect": d.rect.map(|v| v as i64), "primary": d.main}))
        .collect()
}

/// The postures named in `--postures`, or all.
fn which(o: &Opts) -> Result<Vec<usize>, String> {
    let Some(names) = &o.postures else {
        return Ok((0..POSTURES.len()).collect());
    };
    names
        .split(',')
        .map(|n| {
            let at = POSTURES.iter().position(|p| p.0 == n);
            at.ok_or_else(|| format!("no posture is called {n}"))
        })
        .collect()
}

pub fn pass(o: &Opts) -> Result<(), String> {
    let which = which(o)?;
    let hz = busy_hz();
    let displays = stage::build(o.unseen)?;
    println!("displays from left to right: {}", say(&displays));
    if displays.len() < 2 {
        return Err("a pass needs two displays".into());
    }
    let mut log = o.log()?;
    let seed = now_ns() | 1;
    let extra = json!({
        "settle_ms": SETTLE_MS, "sample_ms": SAMPLE_MS, "seed": seed,
        "points": POINTS.map(|p| json!([p.0, p.1, p.2])),
        "postures": which.iter().map(|&i| POSTURES[i].0).collect::<Vec<_>>(),
        "drawn": o.camera == "drawn",
    });
    log.put(
        "head",
        head("pass", o.want.fps, hz, monitors(&displays), extra),
    )?;
    let esc = if o.unseen { None } else { Some(Esc::take()?) };
    let src = Source::start(o, &mut log)?;
    let (began, cycles0) = (now_ns(), cycles());
    let mut p = Pass {
        o,
        log,
        src,
        crew: Crew::new(hz)?,
        esc,
        displays,
        last: Instant::now(),
        frames: 0,
        with_pose: 0,
    };
    let mut done = p.postures(&which, &mut Rng::new(seed));
    // Whatever happened, nothing stays on screen and the camera goes off.
    let cleared = stage::hide_dot().and(stage::hide_banner());
    drop(p.esc.take());
    // No dot from here: frames that still come belong to none.
    p.log.put("dots-end", json!({}))?;
    let secs = (now_ns() - began) as f64 / 1e9;
    let core = (cycles() - cycles0) as f64 / hz / secs * 100.0;
    p.sound("Glass");
    let closed = p.src.close(&mut p.log);
    done = done.and(cleared).and(closed.map(drop));
    if done.is_ok() && p.frames == 0 {
        done = Err("no frame came".into());
    }
    let summary = json!({
        "secs": r2(secs), "frames": p.frames, "processed": p.frames, "with_pose": p.with_pose,
        "process_core_pct": r2(core), "fault": done.as_ref().err(),
    });
    p.log
        .put("end", json!({"complete": done.is_ok(), "summary": summary}))?;
    println!(
        "{} frames in {secs:.0} s, {} with a pose; all ways together {core:.1}% of a core",
        p.frames, p.with_pose
    );
    println!("{}", p.log.path.display());
    done
}

/// `look`: the banner and a dot as a picture of their own, for a look at them
/// with nothing put on screen. Written as raw RGBA. Also whether Esc can be
/// taken, and whether its event gets here.
pub fn look(o: &Opts) -> Result<(), String> {
    stage::build(true)?;
    let dir = o.log.as_deref().ok_or("--log DIR is missing")?;
    let longest = POSTURES.iter().map(|p| p.1).max_by_key(|s| s.len());
    let (w, h, px) = stage::picture(banner(3, 3, longest.unwrap_or_default(), 8))?;
    let file = dir.join(format!("look-{w}x{h}.rgba"));
    std::fs::write(&file, px).map_err(|e| e.to_string())?;
    println!("{}", say(&stage::displays()?));
    let esc = Esc::take()?;
    let before = esc.pressed();
    esc.pretend()?;
    let began = Instant::now();
    while !esc.pressed() && began.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "Esc taken; pressed before: {before}, after its event: {}",
        esc.pressed()
    );
    Ok(())
}
