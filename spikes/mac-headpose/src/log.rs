// SPDX-License-Identifier: GPL-3.0-or-later
//! The host clock, and the log: lines of JSON as Spike N's, each with its
//! kind `k` and its time `t` in µs. Numbers, states, the camera's name and
//! those of Apple's own processes only: never pixels.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

#[allow(
    deprecated,
    reason = "libc points to the mach2 crate, not worth it for two calls"
)]
fn timebase() -> (u64, u64) {
    static TB: OnceLock<(u64, u64)> = OnceLock::new();
    *TB.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `info` outlives the call.
        unsafe { libc::mach_timebase_info(&raw mut info) };
        (u64::from(info.numer.max(1)), u64::from(info.denom.max(1)))
    })
}

/// Ticks of that clock as ms.
pub fn ticks_ms(ticks: u64) -> f64 {
    let (n, d) = timebase();
    ticks as f64 * n as f64 / d as f64 / 1e6
}

/// Now on the host clock, which the camera's frames are stamped with, in ns.
#[allow(deprecated, reason = "as above")]
pub fn now_ns() -> u64 {
    let (n, d) = timebase();
    // SAFETY: takes no arguments and only reads a counter.
    let ticks = unsafe { libc::mach_absolute_time() };
    (u128::from(ticks) * u128::from(n) / u128::from(d)) as u64
}

pub fn ms_since(t0: u64) -> f64 {
    now_ns().saturating_sub(t0) as f64 / 1e6
}

/// To 0.01, so that lines stay short.
pub fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub struct Log {
    file: File,
    start: u64,
    pub path: PathBuf,
}

impl Log {
    /// A new file for each run: `kind-unixsecs.jsonl`.
    pub fn open(dir: &Path, kind: &str) -> Result<Self, String> {
        let told = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        std::fs::create_dir_all(dir).map_err(|e| told(dir, e))?;
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = dir.join(format!("{kind}-{secs}.jsonl"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| told(&path, e))?;
        Ok(Self {
            file,
            start: now_ns(),
            path,
        })
    }

    /// Writes a line with `v`'s fields. A run whose log can't be written is
    /// worth nothing, so that's an error.
    pub fn put(&mut self, k: &str, v: Value) -> Result<(), String> {
        let mut m = Map::new();
        m.insert("k".into(), k.into());
        m.insert("t".into(), (now_ns() / 1000).into());
        if let Value::Object(o) = v {
            m.extend(o);
        }
        writeln!(self.file, "{}", Value::Object(m))
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// The same, and `what` on stdout with the seconds since the start.
    pub fn say(&mut self, k: &str, what: &str, v: Value) -> Result<(), String> {
        println!(
            "{:7.2} s  {what}",
            now_ns().saturating_sub(self.start) as f64 / 1e9
        );
        self.put(k, v)
    }
}
