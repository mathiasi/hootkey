// SPDX-License-Identifier: GPL-3.0-or-later
//! `share`: opens and closes the camera as a file says, while `share.py`
//! does the same with Chrome, and logs each second what came and how the
//! camera runs. The commands, a line each: `phase NAME`, `open`, `open-keep`
//! (which leaves the camera's format and rate as they are), `close`, `quit`.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
use serde_json::{Value, json};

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

pub fn share(o: &Opts) -> Result<(), String> {
    let commands = o.commands.as_deref().ok_or("--commands FILE is missing")?;
    let id = if o.camera == "drawn" {
        None
    } else {
        o.find()?.cmio()
    };
    let mut log: Log = o.log()?;
    let (mut src, mut phase, mut done) = (None::<Source>, String::new(), 0);
    let (mut tally, mut last) = (Tally::new(), Instant::now());
    log.put("ready", json!({"camera": camera(id)}))?;
    loop {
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
                "close" => {
                    if let Some(s) = src.take() {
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
