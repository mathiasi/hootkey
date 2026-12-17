// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's log: a file a day in the log folder, 14 at most, written by a
//! thread of its own.

#![forbid(unsafe_code)]

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;

use crate::config;

/// Starts logging to `dir`, with the config's `log` filter. Keep the guard
/// until the app ends: dropping it writes what is left. Without one, there is
/// no log. The note says what was wrong with `filter`, if anything; "info" is
/// used then.
pub fn init(dir: &Path, filter: &str) -> (Option<WorkerGuard>, Option<String>) {
    let (targets, note) = match filter.parse::<Targets>() {
        Ok(t) => (t, None),
        Err(e) => (
            Targets::new().with_default(LevelFilter::INFO),
            Some(format!("log: {e}; using \"info\"")),
        ),
    };
    let targets = config::with_notes(targets);
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("hootkey")
        .filename_suffix("log")
        .max_log_files(14)
        .build(dir);
    let Ok(appender) = appender else {
        return (None, note);
    };
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false);
    let _ = tracing_subscriber::registry()
        .with(layer)
        .with(targets)
        .try_init();
    (Some(guard), note)
}
