// SPDX-License-Identifier: GPL-3.0-or-later
//! A per-app summary of the accessibility worker's walks, logged once a
//! minute, as on Windows (`win/walks.rs`): how often each app's windows,
//! menus, menu bar and Dock were walked, how long that took, and how often a
//! walk found a change. Executable names, counts and times only.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use hootkey_a11y::mac::{WalkOutcome, WalkReport, What};

/// What a walk was of, for the log.
pub fn what_name(w: What) -> &'static str {
    match w {
        What::Window => "window",
        What::Menu => "menu",
        What::MenuBar => "menu_bar",
        What::Dock => "dock",
    }
}

#[derive(Debug, Default)]
struct PerApp {
    ms: Vec<f64>,
    changed: u32,
    notices: u32,
    /// Walks that timed out, failed, or found no window.
    gave_up: u32,
    /// Walks stopped to start again: the window moved, or a menu opened.
    again: u32,
    clickable: usize,
}

#[derive(Debug, Default)]
pub struct WalkStats {
    apps: BTreeMap<(Arc<str>, &'static str), PerApp>,
}

impl WalkStats {
    pub fn add(&mut self, r: &WalkReport) {
        let a = self
            .apps
            .entry((r.exe.clone(), what_name(r.what)))
            .or_default();
        let notices: u32 = r.notices.iter().map(|(_, n)| n).sum();
        a.notices = a.notices.saturating_add(notices);
        match r.outcome {
            WalkOutcome::Ok => {
                a.ms.push(r.duration.as_secs_f64() * 1000.0);
                a.clickable = r.clickable;
                if r.changed > 0 {
                    a.changed += 1;
                }
            }
            WalkOutcome::Moved | WalkOutcome::Interrupted => a.again += 1,
            WalkOutcome::Timeout
            | WalkOutcome::NotFound
            | WalkOutcome::Gone
            | WalkOutcome::Failed => a.gave_up += 1,
        }
    }

    /// One log line per app and kind since the last call, then starts over.
    pub fn log_and_clear(&mut self) {
        for ((exe, what), a) in std::mem::take(&mut self.apps) {
            let mut ms = a.ms;
            ms.sort_by(f64::total_cmp);
            let p50 = ms.get(ms.len() / 2).copied().unwrap_or(0.0);
            let max = ms.last().copied().unwrap_or(0.0);
            tracing::info!(
                exe = %exe,
                what,
                walks = ms.len(),
                p50_ms = format!("{p50:.0}"),
                max_ms = format!("{max:.0}"),
                clickable = a.clickable,
                changed = a.changed,
                notices = a.notices,
                gave_up = a.gave_up,
                again = a.again,
                "walks in the last minute"
            );
        }
    }
}
