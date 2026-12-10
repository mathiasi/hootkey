// SPDX-License-Identifier: GPL-3.0-or-later
//! Percentiles, and where JSON lines go: stdout always, and a log file when
//! one is given. Lines hold times, counts, sizes, cycles, formats and error
//! codes only: never pixels.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;

/// Nearest-rank percentile of `v` (0..=100); NaN when empty.
pub fn pct(v: &[f32], p: f64) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f32::total_cmp);
    let rank = ((p / 100.0) * s.len() as f64).ceil().max(1.0) as usize;
    s[rank.min(s.len()) - 1]
}

pub fn max(v: &[f32]) -> f32 {
    v.iter().copied().fold(f32::NAN, f32::max)
}

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Spread {
    pub n: usize,
    pub p50: f32,
    pub p95: f32,
    pub max: f32,
}

pub fn spread(v: &[f32]) -> Spread {
    Spread {
        n: v.len(),
        p50: pct(v, 50.0),
        p95: pct(v, 95.0),
        max: max(v),
    }
}

pub struct Out {
    log: Option<Mutex<BufWriter<File>>>,
    stdout: bool,
    /// Set when a line couldn't be written to the log. Writing goes on, so a
    /// run still closes its camera; `check` reports it at the end.
    log_failed: AtomicBool,
}

impl Out {
    pub fn new(log: Option<&Path>, stdout: bool) -> Result<Self, String> {
        let file = match log {
            Some(path) => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                let f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                Some(Mutex::new(BufWriter::new(f)))
            }
            None => None,
        };
        Ok(Self {
            log: file,
            stdout,
            log_failed: AtomicBool::new(false),
        })
    }

    /// An error if any line failed to reach the log.
    pub fn check(&self) -> Result<(), String> {
        if self.log_failed.load(Ordering::Relaxed) {
            Err("some lines couldn't be written to the log, so it's incomplete".into())
        } else {
            Ok(())
        }
    }

    pub fn value(&self, v: &Value) {
        let line = v.to_string();
        if self.stdout {
            let mut o = std::io::stdout().lock();
            let _ = writeln!(o, "{line}");
            let _ = o.flush();
        }
        if let Some(w) = &self.log {
            let mut w = w.lock().unwrap();
            if writeln!(w, "{line}").and_then(|()| w.flush()).is_err() {
                self.log_failed.store(true, Ordering::Relaxed);
            }
        }
    }
}
