// SPDX-License-Identifier: GPL-3.0-or-later
//! Counting and logging frames.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

use crate::sck::{Frame, R};
use crate::util::{Log, ticks_ns};

/// Frames by status, and complete frames' arrival times.
#[derive(Default)]
pub struct Tally {
    pub by_status: [AtomicU64; 7],
    pub dirty_area: AtomicU64,
    /// Host ns of each complete frame's arrival, while `keep` is on.
    pub completes: Mutex<Vec<u64>>,
    pub keep: AtomicBool,
}

impl Tally {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn add(&self, f: &Frame<'_>) {
        let s = f.info.status.clamp(0, 6) as usize;
        self.by_status[s].fetch_add(1, Ordering::Relaxed);
        let area: f64 = f.info.dirty.iter().map(R::area).sum();
        self.dirty_area.fetch_add(area as u64, Ordering::Relaxed);
        if f.info.status == 0 && self.keep.load(Ordering::Relaxed) {
            self.completes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(f.got);
        }
    }

    /// Counts by status since the last take, and the dirty area.
    pub fn take(&self) -> ([u64; 7], u64) {
        let mut out = [0; 7];
        for (o, a) in out.iter_mut().zip(&self.by_status) {
            *o = a.swap(0, Ordering::Relaxed);
        }
        (out, self.dirty_area.swap(0, Ordering::Relaxed))
    }

    pub fn take_completes(&self) -> Vec<u64> {
        std::mem::take(
            &mut *self
                .completes
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

pub fn counts_json(c: &[u64; 7]) -> Value {
    json!({
        "complete": c[0], "idle": c[1], "blank": c[2], "suspended": c[3],
        "started": c[4], "stopped": c[5],
    })
}

/// One frame as a log line: status, dirty rects (all of them if few, else
/// their count, area and bounding box), the frame's rects and scales, and
/// how long after its display time it arrived.
pub fn frame_json(f: &Frame<'_>) -> Value {
    let i = &f.info;
    let area: f64 = i.dirty.iter().map(R::area).sum();
    let bbox = i.dirty.iter().copied().reduce(|a, b| a.union(&b));
    let lag = i
        .display_time
        .map(|t| (f.got as f64 - ticks_ns(t) as f64) / 1e6);
    json!({
        "s": i.status,
        "n": i.dirty.len(),
        "area": area.round(),
        "bbox": bbox.map(|b| b.json()),
        "rects": (i.dirty.len() <= 12).then(|| i.dirty.iter().map(R::json).collect::<Vec<_>>()),
        "content": i.content_rect.map(|r| r.json()),
        "screen": i.screen_rect.map(|r| r.json()),
        "sf": i.scale_factor,
        "cs": i.content_scale,
        "lag_ms": lag.map(|l| (l * 100.0).round() / 100.0),
    })
}

/// Logs every frame with `extra` merged in.
pub fn log_frame(log: &Log, f: &Frame<'_>, extra: Value) {
    let mut v = frame_json(f);
    if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
        m.extend(e);
    }
    log.rec("frame", v);
}

/// Gaps between complete frames, in ms.
pub fn gaps_ms(times: &[u64]) -> Vec<f64> {
    times
        .windows(2)
        .map(|w| (w[1].saturating_sub(w[0])) as f64 / 1e6)
        .collect()
}
