// SPDX-License-Identifier: GPL-3.0-or-later
//! The clock every timestamp here is on, and what this process costs.

use std::process::Command;
use std::sync::OnceLock;

/// Mach ticks to nanoseconds.
#[allow(
    deprecated,
    reason = "libc points to the mach2 crate, not worth it for two calls"
)]
pub fn ns(ticks: u64) -> u64 {
    static RATIO: OnceLock<(u64, u64)> = OnceLock::new();
    let (numer, denom) = *RATIO.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `info` outlives the call.
        unsafe { libc::mach_timebase_info(&raw mut info) };
        (u64::from(info.numer), u64::from(info.denom.max(1)))
    });
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
}

/// The host clock, which ScreenCaptureKit and Core Animation also use.
#[allow(deprecated, reason = "as above")]
pub fn now() -> u64 {
    // SAFETY: takes no arguments and only reads a counter.
    ns(unsafe { libc::mach_absolute_time() })
}

#[derive(Clone, Copy, Debug)]
pub struct Usage {
    pub cpu_ns: u64,
    pub wakeups: u64,
    pub footprint: u64,
}

pub fn usage() -> Usage {
    // SAFETY: rusage_info_v2 is plain data, for which zeroes are valid.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the flavour matches the struct, which outlives the call.
    unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&raw mut info).cast()) };
    Usage {
        cpu_ns: ns(info.ri_user_time + info.ri_system_time),
        wakeups: info.ri_pkg_idle_wkups + info.ri_interrupt_wkups,
        footprint: info.ri_phys_footprint,
    }
}

/// The window server's CPU time so far, in ms. It runs as another user, so
/// only `ps` can read it, to 10 ms.
pub fn window_server_ms() -> Option<u64> {
    let out = Command::new("/bin/ps")
        .args(["-axo", "time=,comm="])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().find(|l| l.ends_with("/WindowServer"))?;
    // [hours:]minutes:seconds.hundredths
    let time = line.split_whitespace().next()?;
    let mut ms = 0.0;
    for part in time.split(':') {
        ms = ms * 60.0 + part.parse::<f64>().ok()? * 1000.0;
    }
    Some(ms as u64)
}

/// A process's executable name.
pub fn executable(pid: i32) -> String {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast::<std::ffi::c_void>(),
            buffer.len() as u32,
        )
    };
    let path = String::from_utf8_lossy(&buffer[..len.max(0) as usize]);
    path.rsplit('/').next().unwrap_or_default().to_owned()
}
