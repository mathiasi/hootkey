// SPDX-License-Identifier: GPL-3.0-or-later
//! JSON lines, each with the time since start and the Unix time in ms, to a
//! file in %LOCALAPPDATA%\hootkey-spike-k\ and to stdout.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

struct Log {
    file: Option<File>,
    start: Instant,
}

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("hootkey-spike-k"))
}

/// Opens `<dir>\<name>-<what>-<unix ms>.jsonl`. Returns its path.
pub fn open(name: &str, what: &str) -> Option<PathBuf> {
    let path = dir().map(|d| d.join(format!("{name}-{what}-{}.jsonl", unix_ms())));
    let file = path.as_ref().and_then(|p| {
        let _ = fs::create_dir_all(p.parent()?);
        File::create(p).ok()
    });
    let _ = LOG.set(Mutex::new(Log {
        file,
        start: Instant::now(),
    }));
    path
}

/// Writes one line: `event` plus the fields of `fields` (an object).
pub fn line(event: &str, fields: Value) {
    let Some(log) = LOG.get() else {
        println!("{event} {fields}");
        return;
    };
    let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
    let mut v = json!({
        "event": event,
        "t_ms": log.start.elapsed().as_millis() as u64,
        "unix_ms": unix_ms(),
    });
    if let (Some(o), Value::Object(f)) = (v.as_object_mut(), fields) {
        o.extend(f);
    }
    let text = v.to_string();
    println!("{text}");
    if let Some(file) = log.file.as_mut() {
        let _ = writeln!(file, "{text}");
        let _ = file.flush();
    }
}
