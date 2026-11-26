// SPDX-License-Identifier: GPL-3.0-or-later
//! Percentiles and the JSON-lines log.

use std::fs::File;
use std::io::Write;

/// The value at percentile `p` (0 to 100), by nearest rank; 0 if there are
/// none.
pub fn pct(values: &[f64], p: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub fn p50(values: &[f64]) -> f64 {
    pct(values, 50.0)
}

pub fn max(values: &[f64]) -> f64 {
    pct(values, 100.0)
}

pub fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One JSON object per line, or nothing at all.
#[derive(Debug)]
pub struct Log(Option<File>);

impl Log {
    pub fn none() -> Self {
        Self(None)
    }

    pub fn create(path: &str) -> Result<Self, String> {
        File::create(path)
            .map(|f| Self(Some(f)))
            .map_err(|e| format!("{path}: {e}"))
    }

    /// `fields` is what goes between the braces.
    pub fn line(&mut self, fields: &str) {
        if let Some(f) = &mut self.0 {
            // A spike's log: a full disk shows up as a short log.
            let _ = writeln!(f, "{{{fields}}}");
        }
    }
}
