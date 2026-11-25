// SPDX-License-Identifier: GPL-3.0-or-later
//! A per-app summary of the accessibility provider's walks, logged once a
//! minute: how often each app's windows were walked, how long that took,
//! and how often the walk found a change. That is the data D-013 left open
//! for File Explorer and VS Code.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use hootkey_a11y::win::{WalkOutcome, WalkReport};

#[derive(Default)]
struct PerApp {
    ms: Vec<f64>,
    changed: u32,
    events: u32,
    gave_up: u32,
    clickable: usize,
}

#[derive(Default)]
pub struct WalkStats {
    apps: BTreeMap<(Arc<str>, Arc<str>), PerApp>,
}

impl WalkStats {
    pub fn add(&mut self, r: &WalkReport) {
        let a = self
            .apps
            .entry((r.exe.clone(), r.class.clone()))
            .or_default();
        a.events = a.events.saturating_add(r.events);
        if r.outcome == WalkOutcome::Ok {
            a.ms.push(r.duration.as_secs_f64() * 1000.0);
            a.clickable = r.clickable;
            if r.changed > 0 {
                a.changed += 1;
            }
        } else {
            a.gave_up += 1;
        }
    }

    /// One log line per app since the last call, then starts over.
    pub fn log_and_clear(&mut self) {
        for ((exe, class), a) in std::mem::take(&mut self.apps) {
            let mut ms = a.ms;
            ms.sort_by(f64::total_cmp);
            let p50 = ms.get(ms.len() / 2).copied().unwrap_or(0.0);
            let max = ms.last().copied().unwrap_or(0.0);
            tracing::info!(
                exe = %exe,
                class = %class,
                walks = ms.len(),
                p50_ms = format!("{p50:.0}"),
                max_ms = format!("{max:.0}"),
                clickable = a.clickable,
                changed = a.changed,
                events = a.events,
                gave_up = a.gave_up,
                "walks in the last minute"
            );
        }
    }
}
