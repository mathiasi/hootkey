// SPDX-License-Identifier: GPL-3.0-or-later
//! What this process's threads do: per thread, the module its start address
//! is in, its context switches (wakes) and its CPU cycles. As
//! `scripts/idle-run.ps1` does from outside, but from inside, so each case
//! can run as a process of its own.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::time::Instant;

use serde::Serialize;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, OpenThread,
    THREAD_QUERY_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::WindowsProgramming::{QueryProcessCycleTime, QueryThreadCycleTime};
use windows::core::PCWSTR;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
    fn NtQueryInformationThread(
        thread: HANDLE,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
}

const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const THREAD_QUERY_SET_WIN32_START_ADDRESS: u32 = 9;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
// x64 layouts of SYSTEM_PROCESS_INFORMATION and SYSTEM_THREAD_INFORMATION.
const PROC_SIZE: usize = 0x100;
const PROC_PID: usize = 0x50;
const THREAD_SIZE: usize = 0x50;
const THREAD_TID: usize = 0x30;
const THREAD_SWITCHES: usize = 0x40;

#[derive(Clone, Debug)]
pub struct Sample {
    pub tid: u32,
    pub switches: u32,
    pub cycles: u64,
    pub module: String,
}

pub struct Snapshot {
    pub at: Instant,
    pub threads: Vec<Sample>,
    pub process_cycles: u64,
}

/// One sample of every thread of this process.
pub fn snapshot() -> Snapshot {
    let at = Instant::now();
    let mut process_cycles = 0;
    // SAFETY: a pseudo-handle and a valid out-pointer.
    let _ = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut process_cycles) };
    let mut threads = Vec::new();
    for (tid, switches) in switches() {
        let (cycles, module) = thread_info(tid);
        threads.push(Sample {
            tid,
            switches,
            cycles,
            module,
        });
    }
    Snapshot {
        at,
        threads,
        process_cycles,
    }
}

/// Cycles of the whole process so far.
pub fn snapshot_process_only() -> u64 {
    let mut c = 0;
    // SAFETY: a pseudo-handle and a valid out-pointer.
    let _ = unsafe { QueryProcessCycleTime(GetCurrentProcess(), &mut c) };
    c
}

/// (thread id, context switches) of this process's threads.
fn switches() -> Vec<(u32, u32)> {
    let mut buf: Vec<u64> = vec![0; 1 << 17];
    loop {
        let mut ret = 0u32;
        let len = (buf.len() * 8) as u32;
        // SAFETY: the buffer is `len` bytes, 8-byte aligned.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buf.as_mut_ptr().cast(),
                len,
                &mut ret,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            buf.resize(buf.len() * 2 + ret as usize / 8, 0);
            continue;
        }
        if status < 0 {
            return Vec::new();
        }
        break;
    }
    // SAFETY: plain call.
    let me = unsafe { GetCurrentProcessId() } as usize;
    let bytes = buf.len() * 8;
    let base = buf.as_ptr().cast::<u8>();
    let read_u32 = |off: usize| -> u32 {
        assert!(off + 4 <= bytes);
        // SAFETY: bounds checked above; unaligned read.
        unsafe { base.add(off).cast::<u32>().read_unaligned() }
    };
    let read_usize = |off: usize| -> usize {
        assert!(off + 8 <= bytes);
        // SAFETY: bounds checked above; unaligned read.
        unsafe { base.add(off).cast::<usize>().read_unaligned() }
    };
    let mut off = 0;
    loop {
        let next = read_u32(off) as usize;
        if read_usize(off + PROC_PID) == me {
            let n = read_u32(off + 4) as usize;
            return (0..n)
                .map(|i| {
                    let t = off + PROC_SIZE + i * THREAD_SIZE;
                    (
                        read_usize(t + THREAD_TID) as u32,
                        read_u32(t + THREAD_SWITCHES),
                    )
                })
                .collect();
        }
        if next == 0 {
            return Vec::new();
        }
        off += next;
    }
}

/// (cycles, module of the start address) of one thread of this process.
fn thread_info(tid: u32) -> (u64, String) {
    // SAFETY: opening a thread for queries; closed below.
    let Ok(h) = (unsafe {
        OpenThread(
            THREAD_QUERY_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION,
            false,
            tid,
        )
    }) else {
        return (0, "?".into());
    };
    let mut cycles = 0u64;
    let mut start: usize = 0;
    // SAFETY: a live handle and out-pointers of the right size.
    unsafe {
        let _ = QueryThreadCycleTime(h, &mut cycles);
        NtQueryInformationThread(
            h,
            THREAD_QUERY_SET_WIN32_START_ADDRESS,
            (&raw mut start).cast(),
            size_of::<usize>() as u32,
            std::ptr::null_mut(),
        );
        let _ = CloseHandle(h);
    }
    (cycles, module_of(start))
}

fn module_of(addr: usize) -> String {
    if addr == 0 {
        return "?".into();
    }
    let mut module = HMODULE::default();
    // SAFETY: FROM_ADDRESS takes any address; UNCHANGED_REFCOUNT takes no reference.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(addr as *const u16),
            &mut module,
        )
    };
    if found.is_err() {
        return "?".into();
    }
    let mut buf = [0u16; 260];
    // SAFETY: a loaded module and a valid buffer.
    let n = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    let path = String::from_utf16_lossy(&buf[..n]);
    path.rsplit('\\').next().unwrap_or("?").to_ascii_lowercase()
}

/// Cycles a busy thread runs in a second: the best of five 200 ms tries.
pub fn cycles_per_second() -> f64 {
    (0..5)
        .map(|_| {
            let (mut a, mut b) = (0u64, 0u64);
            let t = Instant::now();
            // SAFETY: a pseudo-handle and valid out-pointers.
            unsafe {
                let _ = QueryThreadCycleTime(GetCurrentThread(), &mut a);
                while t.elapsed().as_millis() < 200 {
                    std::hint::spin_loop();
                }
                let _ = QueryThreadCycleTime(GetCurrentThread(), &mut b);
            }
            (b - a) as f64 / t.elapsed().as_secs_f64()
        })
        .fold(0.0, f64::max)
}

/// Cycles of one thread of this process so far.
pub fn thread_cycles(tid: u32) -> u64 {
    thread_info(tid).0
}

#[derive(Clone, Debug, Serialize)]
pub struct ModuleCost {
    pub module: String,
    pub threads: usize,
    /// Threads that woke at least 10 times a second.
    pub waking: usize,
    /// Wakes a second of each waking thread.
    pub waking_rates: Vec<f32>,
    pub wakes_per_s: f32,
    /// Share of one core, in cycles.
    pub core_pct: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Cost {
    pub seconds: f32,
    pub threads: usize,
    pub process_core_pct: f32,
    pub modules: Vec<ModuleCost>,
}

/// What happened between two snapshots, by module. `skip` leaves out a thread
/// (the one that measures).
pub fn cost(a: &Snapshot, b: &Snapshot, cps: f64, skip: u32) -> Cost {
    let secs = b.at.duration_since(a.at).as_secs_f64();
    let before: BTreeMap<u32, &Sample> = a.threads.iter().map(|s| (s.tid, s)).collect();
    let mut by: BTreeMap<String, ModuleCost> = BTreeMap::new();
    for s in b.threads.iter().filter(|s| s.tid != skip) {
        let (sw, cy) = match before.get(&s.tid) {
            Some(p) => (
                s.switches.wrapping_sub(p.switches),
                s.cycles.saturating_sub(p.cycles),
            ),
            None => (s.switches, s.cycles),
        };
        let rate = (f64::from(sw) / secs) as f32;
        let m = by.entry(s.module.clone()).or_insert(ModuleCost {
            module: s.module.clone(),
            threads: 0,
            waking: 0,
            waking_rates: Vec::new(),
            wakes_per_s: 0.0,
            core_pct: 0.0,
        });
        m.threads += 1;
        m.wakes_per_s += rate;
        m.core_pct += (cy as f64 / cps / secs * 100.0) as f32;
        if rate >= 10.0 {
            m.waking += 1;
            m.waking_rates.push(rate);
        }
    }
    let measurer_cycles = match (
        a.threads.iter().find(|s| s.tid == skip),
        b.threads.iter().find(|s| s.tid == skip),
    ) {
        (Some(p), Some(q)) => q.cycles.saturating_sub(p.cycles),
        _ => 0,
    };
    let process = b
        .process_cycles
        .saturating_sub(a.process_cycles)
        .saturating_sub(measurer_cycles);
    let mut modules: Vec<ModuleCost> = by.into_values().collect();
    modules.sort_by(|x, y| y.core_pct.total_cmp(&x.core_pct));
    Cost {
        seconds: secs as f32,
        threads: b.threads.len(),
        process_core_pct: (process as f64 / cps / secs * 100.0) as f32,
        modules,
    }
}

/// This thread's id, to leave it out of `cost`.
pub fn me() -> u32 {
    // SAFETY: plain call.
    unsafe { GetCurrentThreadId() }
}
