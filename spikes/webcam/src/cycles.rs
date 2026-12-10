// SPDX-License-Identifier: GPL-3.0-or-later
//! Time and cycles. QPC microseconds are comparable across processes on one
//! machine, so a child's timestamps line up with its parent's. Cycles are
//! counted as `scripts/idle-run.ps1` counts them: a process's cycle counter,
//! turned into a share of a core with the cycles per second of a busy
//! thread, the best of five tries.
//!
//! Windows' camera service (FrameServer, in its own svchost) can't be opened
//! without elevation, so its cycles come from the system's process list
//! (`SystemProcessInformation`), which any user may read. Its `CycleTime`
//! field sits in what the SDK's struct calls `Reserved1`, at offset 24 on
//! x64; `CreateTime` is at offset 32 and the PID at offset 80.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};
use windows::core::w;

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
        let (mut a, mut b) = (0u64, 0u64);
        let t = Instant::now();
        // SAFETY: pseudo-handle; writes one u64 each.
        let _ = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut a) };
        while t.elapsed() < Duration::from_millis(200) {
            std::hint::spin_loop();
        }
        let _ = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut b) };
        best = best.max((b - a) as f64 / t.elapsed().as_secs_f64());
    }
    best
}

/// The cycle rate to count with: `given`, or else `core_hz`'s, which must
/// come out as a plausible rate.
pub fn hz(given: Option<f64>) -> Result<f64, String> {
    let hz = given.unwrap_or_else(core_hz);
    if hz.is_finite() && hz >= 1e6 {
        Ok(hz)
    } else {
        Err(format!(
            "the core's cycle rate came out as {hz} a second; give one with --hz"
        ))
    }
}

/// The PID of the FrameServer service: None when it's stopped, and an error
/// when the service couldn't be asked, which says nothing either way.
pub fn frameserver_state() -> Result<Option<u32>, String> {
    // SAFETY: handles are closed below; the buffer is sized for the struct.
    unsafe {
        let scm = OpenSCManagerW(None, None, SC_MANAGER_CONNECT)
            .map_err(|e| format!("OpenSCManagerW: {e}"))?;
        let svc = OpenServiceW(scm, w!("FrameServer"), SERVICE_QUERY_STATUS);
        let state = match &svc {
            Err(e) => Err(format!("OpenServiceW(FrameServer): {e}")),
            Ok(svc) => {
                let mut buf = [0u8; size_of::<SERVICE_STATUS_PROCESS>()];
                let mut need = 0u32;
                QueryServiceStatusEx(*svc, SC_STATUS_PROCESS_INFO, Some(&mut buf), &mut need)
                    .map_err(|e| format!("QueryServiceStatusEx(FrameServer): {e}"))
                    .map(|()| {
                        let st: SERVICE_STATUS_PROCESS =
                            std::ptr::read_unaligned(buf.as_ptr().cast());
                        (st.dwProcessId != 0).then_some(st.dwProcessId)
                    })
            }
        };
        if let Ok(svc) = svc {
            let _ = CloseServiceHandle(svc);
        }
        let _ = CloseServiceHandle(scm);
        state
    }
}

/// The PID of the FrameServer service, or None when it isn't running or
/// couldn't be asked: for measuring, where a missing share is shown as such.
pub fn frameserver_pid() -> Option<u32> {
    frameserver_state().ok().flatten()
}

/// The cycle counter of any process, from the system's process list, with
/// its creation time, which tells a restarted process from the one before
/// even if the PID was reused.
pub fn cycles_of(pid: u32) -> Option<(u64, u64)> {
    const MISMATCH: i32 = 0xC000_0004_u32 as i32;
    let mut len = 1usize << 20;
    loop {
        let mut buf = vec![0u64; len / 8];
        let mut ret = 0u32;
        // SAFETY: the buffer is `len` bytes, 8-aligned.
        let st = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                len as u32,
                &mut ret,
            )
        };
        if st.0 == MISMATCH {
            len = (ret as usize).max(len * 2) + 65536;
            continue;
        }
        if st.0 < 0 {
            return None;
        }
        let bytes: &[u8] =
            // SAFETY: reinterpreting the u64 buffer as bytes.
            unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), len) };
        let mut off = 0usize;
        loop {
            let rd = |at: usize| -> u64 {
                u64::from_le_bytes(bytes[off + at..off + at + 8].try_into().unwrap())
            };
            if off + 88 > bytes.len() {
                return None;
            }
            if rd(80) == u64::from(pid) {
                return Some((rd(24), rd(32)));
            }
            let next = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
            if next == 0 {
                return None;
            }
            off += next;
        }
    }
}

/// One reading of our own and FrameServer's cycles.
#[derive(Clone, Copy, Debug)]
pub struct Snap {
    pub at_us: i64,
    pub own: u64,
    pub fs_pid: Option<u32>,
    /// FrameServer's cycles and creation time.
    pub fs: Option<(u64, u64)>,
}

pub fn snap() -> Snap {
    let fs_pid = frameserver_pid();
    Snap {
        at_us: now_us(),
        own: own_cycles(),
        fs_pid,
        fs: fs_pid.and_then(cycles_of),
    }
}

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct Share {
    pub seconds: f64,
    /// Percent of one core.
    pub own_pct: f64,
    /// None when FrameServer wasn't running, or restarted, in the window.
    pub frameserver_pct: Option<f64>,
    pub frameserver_pid: Option<u32>,
}

pub fn share(a: &Snap, b: &Snap, hz: f64) -> Share {
    let secs = (b.at_us - a.at_us) as f64 / 1e6;
    let pct = |c: u64| 100.0 * c as f64 / hz / secs;
    // The same process at both ends: the same PID and the same creation time.
    let fs = match (a.fs_pid, b.fs_pid, a.fs, b.fs) {
        (Some(p), Some(q), Some((x, born_x)), Some((y, born_y))) if p == q && born_x == born_y => {
            Some(pct(y.saturating_sub(x)))
        }
        _ => None,
    };
    Share {
        seconds: secs,
        own_pct: pct(b.own.saturating_sub(a.own)),
        frameserver_pct: fs,
        frameserver_pid: b.fs_pid,
    }
}
