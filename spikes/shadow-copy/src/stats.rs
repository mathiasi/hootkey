// SPDX-License-Identifier: GPL-3.0-or-later
//! Percentiles and the JSON-lines log. The log holds counts, sizes, times and
//! executable names only: never pixels, window titles or text.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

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

/// p50 / p95 / max in ms, from µs.
pub fn ms3(v: &[f32]) -> String {
    format!(
        "{:.2} / {:.2} / {:.2}",
        pct(v, 50.0) / 1000.0,
        pct(v, 95.0) / 1000.0,
        max(v) / 1000.0
    )
}

pub struct Log {
    path: PathBuf,
    w: Mutex<BufWriter<File>>,
}

impl Log {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            w: Mutex::new(BufWriter::new(f)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write<T: Serialize>(&self, record: &T) {
        let mut w = self.w.lock().unwrap();
        let _ = serde_json::to_writer(&mut *w, record);
        let _ = w.write_all(b"\n");
    }

    pub fn flush(&self) {
        let _ = self.w.lock().unwrap().flush();
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        self.flush();
    }
}
