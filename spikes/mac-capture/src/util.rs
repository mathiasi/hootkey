// SPDX-License-Identifier: GPL-3.0-or-later
//! Clocks, the log, a small random source and percentiles.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// Host ticks (`mach_absolute_time`, which frames' display times use) in ns.
pub fn ticks_ns(ticks: u64) -> u64 {
    let (n, d) = timebase();
    (u128::from(ticks) * u128::from(n) / u128::from(d)) as u64
}

/// Now on the host clock, in ns.
#[allow(deprecated, reason = "as above")]
pub fn now_ns() -> u64 {
    // SAFETY: takes no arguments and only reads a counter.
    ticks_ns(unsafe { libc::mach_absolute_time() })
}

pub fn ms_since(t0: u64) -> f64 {
    now_ns().saturating_sub(t0) as f64 / 1e6
}

/// Wall-clock milliseconds since 1970, as a page's `Date.now()`.
pub fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

/// Lines of JSON, each with the seconds since the log began and its kind.
pub struct Log {
    file: Mutex<BufWriter<File>>,
    start: u64,
    pub dir: PathBuf,
}

impl Log {
    pub fn new(dir: &Path, name: &str) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(format!("{name}.jsonl"));
        let file = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            file: Mutex::new(BufWriter::new(file)),
            start: now_ns(),
            dir: dir.to_path_buf(),
        })
    }

    /// Seconds since the log began, on the host clock.
    pub fn t(&self, at_ns: u64) -> f64 {
        (at_ns as f64 - self.start as f64) / 1e9
    }

    pub fn rec(&self, kind: &str, v: Value) {
        let mut m = Map::new();
        m.insert(
            "t".into(),
            Value::from((self.t(now_ns()) * 1e4).round() / 1e4),
        );
        m.insert("wall_ms".into(), Value::from(wall_ms()));
        m.insert("kind".into(), Value::from(kind));
        if let Value::Object(o) = v {
            m.extend(o);
        }
        let mut f = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(f, "{}", Value::Object(m));
    }

    pub fn flush(&self) {
        let _ = self
            .file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .flush();
    }

    /// Says something on stdout and in the log.
    pub fn say(&self, what: &str) {
        println!("{what}");
        self.rec("say", serde_json::json!({ "what": what }));
        self.flush();
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        self.flush();
    }
}

/// xorshift64*, enough for read positions and delays.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i as u64 + 1) as usize;
            v.swap(i, j);
        }
    }
}

/// p50, p95 and max, for quick lines on stdout; the summary script does
/// the report's tables.
pub fn p50_p95_max(v: &[f64]) -> (f64, f64, f64) {
    if v.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let at = |q: f64| s[((s.len() - 1) as f64 * q).round() as usize];
    (at(0.5), at(0.95), s[s.len() - 1])
}
