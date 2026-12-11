// SPDX-License-Identifier: GPL-3.0-or-later
//! Time and cycles, from Spike M (spikes/webcam/src/cycles.rs): QPC
//! microseconds, and a thread's cycle counter for each model's run.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};

fn qpc_freq() -> i64 {
    static F: OnceLock<i64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: writes one i64.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    })
}

/// QPC in microseconds.
pub fn now_us() -> i64 {
    let mut c = 0i64;
    // SAFETY: writes one i64.
    let _ = unsafe { QueryPerformanceCounter(&mut c) };
    (i128::from(c) * 1_000_000 / i128::from(qpc_freq())) as i64
}

pub fn ms_between(from_us: i64, to_us: i64) -> f64 {
    (to_us - from_us) as f64 / 1000.0
}

pub fn thread_cycles() -> u64 {
    let mut c = 0u64;
    // SAFETY: pseudo-handle; writes one u64.
    let _ = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) };
    c
}

pub fn own_cycles() -> u64 {
    let mut c = 0u64;
    // SAFETY: the pseudo-handle needs no closing; writes one u64.
    let _ = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut c) };
    c
}

/// Cycles per second of a busy thread, the best of five tries of 200 ms.
pub fn core_hz() -> f64 {
    let mut best = 0f64;
    for _ in 0..5 {
        let a = thread_cycles();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(200) {
            std::hint::spin_loop();
        }
        let b = thread_cycles();
        best = best.max((b - a) as f64 / t.elapsed().as_secs_f64());
    }
    best
}
