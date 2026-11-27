// SPDX-License-Identifier: GPL-3.0-or-later
//! The host clock, and percentiles.

use std::sync::OnceLock;

#[allow(
    deprecated,
    reason = "libc points to the mach2 crate, not worth it for two calls"
)]
fn ratio() -> (u64, u64) {
    static RATIO: OnceLock<(u64, u64)> = OnceLock::new();
    *RATIO.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `info` outlives the call.
        unsafe { libc::mach_timebase_info(&raw mut info) };
        (u64::from(info.numer), u64::from(info.denom.max(1)))
    })
}

pub fn ticks_to_ns(ticks: u64) -> u64 {
    let (numer, denom) = ratio();
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
}

#[allow(deprecated, reason = "as above")]
pub fn ticks() -> u64 {
    // SAFETY: takes no arguments and only reads a counter.
    unsafe { libc::mach_absolute_time() }
}

pub fn now_ns() -> u64 {
    ticks_to_ns(ticks())
}

pub fn pct(values: &[f64], p: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub fn row(values: &[f64]) -> String {
    format!(
        "p50 {:.2} / p95 {:.2} / max {:.2} ms over {}",
        pct(values, 50.0),
        pct(values, 95.0),
        pct(values, 100.0),
        values.len()
    )
}
