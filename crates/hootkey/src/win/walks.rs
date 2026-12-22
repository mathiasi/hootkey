// SPDX-License-Identifier: GPL-3.0-or-later
//! A per-app summary of the accessibility provider's walks, logged once a
//! minute: how often each app's windows were walked, how long that took,
//! and how often the walk found a change. That is the data D-013 left open
//! for File Explorer and VS Code.

#![forbid(unsafe_code)]

use std::sync::Arc;

use hootkey_a11y::win::{WalkOutcome, WalkReport};

use crate::walks::{self, Walk};

/// By executable and window class.
#[derive(Debug, Default)]
pub struct WalkStats(walks::WalkStats<(Arc<str>, Arc<str>)>);

impl WalkStats {
    pub fn add(&mut self, r: &WalkReport) {
        let walk = match r.outcome {
            WalkOutcome::Ok => Walk::Done {
                took: r.duration,
                clickable: r.clickable,
                changed: r.changed > 0,
            },
            WalkOutcome::Moved => Walk::Again,
            WalkOutcome::Timeout | WalkOutcome::Hung | WalkOutcome::Gone | WalkOutcome::Failed => {
                Walk::GaveUp
            }
        };
        self.0.add((r.exe.clone(), r.class.clone()), r.events, walk);
    }

    /// One log line per app since the last call, then starts over.
    pub fn log_and_clear(&mut self) {
        for ((exe, class), s) in self.0.take() {
            tracing::info!(
                exe = %exe,
                class = %class,
                walks = s.walks,
                p50_ms = s.p50_ms,
                max_ms = s.max_ms,
                clickable = s.clickable,
                changed = s.changed,
                events = s.notices,
                gave_up = s.gave_up,
                again = s.again,
                "walks in the last minute"
            );
        }
    }
}
