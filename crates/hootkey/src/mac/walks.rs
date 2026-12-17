// SPDX-License-Identifier: GPL-3.0-or-later
//! A per-app summary of the accessibility worker's walks, logged once a
//! minute, as on Windows (`win/walks.rs`): how often each app's windows,
//! menus, menu bar and Dock were walked, how long that took, and how often a
//! walk found a change. Executable names, counts and times only.

#![forbid(unsafe_code)]

use std::sync::Arc;

use hootkey_a11y::mac::{WalkOutcome, WalkReport, What};

use crate::walks::{self, Walk};

/// What a walk was of, for the log.
pub fn what_name(w: What) -> &'static str {
    match w {
        What::Window => "window",
        What::Menu => "menu",
        What::MenuBar => "menu_bar",
        What::Dock => "dock",
    }
}

/// By executable and [`what_name`].
#[derive(Debug, Default)]
pub struct WalkStats(walks::WalkStats<(Arc<str>, &'static str)>);

impl WalkStats {
    pub fn add(&mut self, r: &WalkReport) {
        let walk = match r.outcome {
            WalkOutcome::Ok => Walk::Done {
                took: r.duration,
                clickable: r.clickable,
                changed: r.changed > 0,
            },
            // The window moved, or a menu opened.
            WalkOutcome::Moved | WalkOutcome::Interrupted => Walk::Again,
            WalkOutcome::Timeout
            | WalkOutcome::NotFound
            | WalkOutcome::Gone
            | WalkOutcome::Failed => Walk::GaveUp,
        };
        let notices = r.notices.iter().map(|(_, n)| n).sum();
        self.0
            .add((r.exe.clone(), what_name(r.what)), notices, walk);
    }

    /// One log line per app and kind since the last call, then starts over.
    pub fn log_and_clear(&mut self) {
        for ((exe, what), s) in self.0.take() {
            tracing::info!(
                exe = %exe,
                what,
                walks = s.walks,
                p50_ms = s.p50_ms,
                max_ms = s.max_ms,
                clickable = s.clickable,
                changed = s.changed,
                notices = s.notices,
                gave_up = s.gave_up,
                again = s.again,
                "walks in the last minute"
            );
        }
    }
}
