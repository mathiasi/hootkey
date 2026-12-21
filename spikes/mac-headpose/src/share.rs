// SPDX-License-Identifier: GPL-3.0-or-later
//! `share`: opens and closes the camera as a file says, while `share.py`
//! does the same with Chrome, and logs each second what came and how the
//! camera runs. The commands, a line each: `phase NAME`, `open`, `open-keep`
//! (which leaves the camera's format and rate as they are), `set` (which sets
//! them while it reads), `close`, `close-leave` (which doesn't put the old
//! ones back), `quit`.
//!
//! Each change of what macOS says about the camera gets a line at once: that
//! is how Hootkey could tell whether another app has it too.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
use serde_json::{Value, json};

use crate::cam::Listed;
use crate::cmio;
use crate::direct;
use crate::live::{Source, median};
use crate::log::{Log, now_ns, r2};
use crate::probe::{Opts, lines};

const SECOND: Duration = Duration::from_secs(1);
/// Commands are looked for this often.
const LOOK: Duration = Duration::from_millis(50);

/// What came since the last line in the log.
struct Tally {
    began: Instant,
    frames: u32,
    sizes: BTreeSet<String>,
    ages: Vec<f64>,
    /// The longest time without a frame, ms.
    gap: f64,
}

impl Tally {
    fn new() -> Self {
        Self {
            began: Instant::now(),
            frames: 0,
            sizes: BTreeSet::new(),
            ages: Vec::new(),
            gap: 0.0,
        }
    }
}

/// How the camera runs now, in any app.
fn camera(id: Option<u32>) -> Value {
    let Some(id) = id else { return Value::Null };
    let (what, rate) = direct::now(id);
    json!({"format": what, "rate": rate.map(r2), "running": cmio::running(id)})
}

/// What macOS says about who reads the camera. AVFoundation's word leaves
/// this app out, by its description; CoreMediaIO's first counts it.
fn signs(cam: Option<&Listed>, id: Option<u32>) -> Value {
    let mut v = camera(id);
    if let (Some(c), Some(id)) = (cam, id) {
        // SAFETY: a plain getter.
        v["other"] = unsafe { c.device.isInUseByAnotherApplication() }.into();
        v["here"] = cmio::running_here(id).into();
    }
    v
}

pub fn share(o: &Opts) -> Result<(), String> {
    let commands = o.commands.as_deref().ok_or("--commands FILE is missing")?;
    let cam = if o.camera == "drawn" {
        None
    } else {
        Some(o.find()?)
    };
    let id = cam.as_ref().and_then(Listed::cmio);
    let mut said = Value::Null;
    let mut log: Log = o.log()?;
    let (mut src, mut phase, mut done) = (None::<Source>, String::new(), 0);
    let (mut tally, mut last) = (Tally::new(), Instant::now());
    log.put("ready", json!({"camera": camera(id)}))?;
    loop {
        let now = autoreleasepool(|_| signs(cam.as_ref(), id));
        if now != said {
            log.put("signs", json!({ "signs": now }))?;
            said = now;
        }
        let new = lines(commands, &mut done);
        if !new.is_empty() || tally.began.elapsed() >= SECOND {
            let t = std::mem::replace(&mut tally, Tally::new());
            log.put(
                "second",
                json!({
                    "phase": phase, "secs": r2(t.began.elapsed().as_secs_f64()),
                    "open": src.is_some(), "frames": t.frames, "sizes": t.sizes,
                    "age_ms": (t.frames > 0).then(|| r2(median(t.ages))), "gap_ms": r2(t.gap),
                    "camera": camera(id),
                }),
            )?;
        }
        for c in new {
            log.put("command", json!({ "what": c }))?;
            match c.as_str() {
                "quit" => {
                    if let Some(s) = src.take() {
                        s.close(&mut log)?;
                    }
                    return Ok(());
                }
                "open" | "open-keep" => {
                    let mut o = o.clone();
                    o.want.keep = c == "open-keep";
                    // It must go on when the camera won't open: that is one
                    // of the answers.
                    match autoreleasepool(|_| Source::start(&o, &mut log)) {
                        Ok(s) => src = Some(s),
                        Err(e) => log.put("refused", json!({ "why": e }))?,
                    }
                    last = Instant::now();
                }
                "set" => {
                    if let Some(Source::Direct(d)) = &mut src
                        && let Err(e) = d.set(o.want)
                    {
                        log.put("refused", json!({ "why": e }))?;
                    }
                }
                "close" | "close-leave" => {
                    if let Some(mut s) = src.take() {
                        if let (Source::Direct(d), "close-leave") = (&mut s, c.as_str()) {
                            d.leave();
                        }
                        s.close(&mut log)?;
                    }
                }
                c => {
                    if let Some(name) = c.strip_prefix("phase ") {
                        phase = name.to_string();
                    }
                }
            }
            tally = Tally::new();
        }
        let Some(s) = &mut src else {
            std::thread::sleep(LOOK);
            continue;
        };
        let shot = autoreleasepool(|_| s.next(LOOK))?;
        if let Some(shot) = shot {
            let (w, h) = (
                CVPixelBufferGetWidth(&shot.buf),
                CVPixelBufferGetHeight(&shot.buf),
            );
            tally.frames += 1;
            tally.sizes.insert(format!("{w}x{h}"));
            tally
                .ages
                .push(now_ns().saturating_sub(shot.taken) as f64 / 1e6);
            last = Instant::now();
        }
        tally.gap = tally.gap.max(last.elapsed().as_secs_f64() * 1000.0);
    }
}
