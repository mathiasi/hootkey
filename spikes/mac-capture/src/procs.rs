// SPDX-License-Identifier: GPL-3.0-or-later
//! What processes cost: this one's cycles from the kernel's counters, the
//! others' CPU time from `ps` (WindowServer's and replayd's counters need
//! root), memory from `top`; and the Mac's state: input, lock, sleep.

use std::collections::HashMap;
use std::process::Command;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGDisplayIsAsleep, CGEventSource, CGEventSourceStateID, CGEventType,
    CGSessionCopyCurrentDictionary,
};

/// This process so far: cycles, CPU time in s, wakeups, footprint in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Own {
    pub cycles: u64,
    pub cpu_s: f64,
    pub wakeups: u64,
    pub footprint: u64,
}

pub fn own() -> Own {
    let mut ri = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the buffer is a `rusage_info_v4`, which the V4 flavor fills.
    let r = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            ri.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if r != 0 {
        return Own::default();
    }
    // SAFETY: filled by the call, zeroed before.
    let ri = unsafe { ri.assume_init() };
    let ns = crate::util::ticks_ns(ri.ri_user_time + ri.ri_system_time);
    Own {
        cycles: ri.ri_cycles,
        cpu_s: ns as f64 / 1e9,
        wakeups: ri.ri_pkg_idle_wkups + ri.ri_interrupt_wkups,
        footprint: ri.ri_phys_footprint,
    }
}

/// A process as `ps` sees it: parent, executable name, CPU time in s.
#[derive(Clone, Debug)]
pub struct Proc {
    pub ppid: i32,
    pub exe: String,
    pub cpu_s: f64,
}

/// Every process's CPU time so far, from `ps`, by pid.
pub fn all() -> HashMap<i32, Proc> {
    let out = Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,ppid=,time=,comm="])
        .output();
    let mut map = HashMap::new();
    let Ok(out) = out else { return map };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(time)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let comm: Vec<&str> = it.collect();
        let comm = comm.join(" ");
        // The executable's name only, not its path.
        let exe = comm.rsplit('/').next().unwrap_or("").to_string();
        let (Ok(pid), Ok(ppid), Some(cpu_s)) =
            (pid.parse::<i32>(), ppid.parse::<i32>(), seconds(time))
        else {
            continue;
        };
        map.insert(pid, Proc { ppid, exe, cpu_s });
    }
    map
}

/// `root` and every process below it.
pub fn tree(procs: &HashMap<i32, Proc>, root: i32) -> Vec<i32> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        out.extend(procs.iter().filter(|(_, v)| v.ppid == p).map(|(k, _)| *k));
        i += 1;
    }
    out
}

/// CPU time between two `all()` samples, by executable name, summed over
/// processes alive in the second; and the total over all of them.
pub fn delta(a: &HashMap<i32, Proc>, b: &HashMap<i32, Proc>) -> (HashMap<String, f64>, f64) {
    let mut by = HashMap::new();
    let mut total = 0.0;
    for (pid, p) in b {
        let s0 = a.get(pid).map_or(0.0, |x| x.cpu_s);
        let d = (p.cpu_s - s0).max(0.0);
        total += d;
        *by.entry(p.exe.clone()).or_insert(0.0) += d;
    }
    (by, total)
}

/// CPU time of `pids` between two samples.
pub fn delta_of(a: &HashMap<i32, Proc>, b: &HashMap<i32, Proc>, pids: &[i32]) -> f64 {
    pids.iter()
        .filter_map(|p| Some(b.get(p)?.cpu_s - a.get(p).map_or(0.0, |x| x.cpu_s)))
        .map(|d| d.max(0.0))
        .sum()
}

/// `ps`'s `[[dd-]hh:]mm:ss.cc`.
fn seconds(t: &str) -> Option<f64> {
    let (days, rest) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r),
        None => (0.0, t),
    };
    let parts: Vec<f64> = rest
        .split(':')
        .map(|p| p.parse::<f64>().ok())
        .collect::<Option<_>>()?;
    let s = parts.iter().fold(0.0, |acc, p| acc * 60.0 + p);
    Some(days * 86_400.0 + s)
}

/// Physical memory of processes by name, in MB, from `top`.
pub fn memory_mb(names: &[&str]) -> HashMap<String, f64> {
    let out = Command::new("/usr/bin/top")
        .args(["-l", "1", "-stats", "command,mem", "-n", "400"])
        .output();
    let mut map = HashMap::new();
    let Ok(out) = out else { return map };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut on = false;
    for line in text.lines() {
        if line.starts_with("COMMAND") {
            on = true;
            continue;
        }
        if !on {
            continue;
        }
        let Some((cmd, mem)) = line.trim_end().rsplit_once(char::is_whitespace) else {
            continue;
        };
        let cmd = cmd.trim();
        if !names.contains(&cmd) {
            continue;
        }
        let mem = mem.trim_end_matches(['+', '-']);
        let (n, unit) = mem.split_at(mem.len().saturating_sub(1));
        let mb = match unit {
            "K" => n.parse::<f64>().ok().map(|v| v / 1024.0),
            "M" => n.parse::<f64>().ok(),
            "G" => n.parse::<f64>().ok().map(|v| v * 1024.0),
            "B" => n.parse::<f64>().ok().map(|v| v / 1_048_576.0),
            _ => None,
        };
        if let Some(mb) = mb {
            *map.entry(cmd.to_string()).or_insert(0.0) += mb;
        }
    }
    map
}

/// Seconds since the last input of any kind.
pub fn idle_s() -> f64 {
    /// `kCGAnyInputEventType`.
    const ANY_INPUT: u32 = !0;
    CGEventSource::seconds_since_last_event_type(
        CGEventSourceStateID::CombinedSessionState,
        CGEventType(ANY_INPUT),
    )
}

pub fn locked() -> bool {
    let Some(d) = CGSessionCopyCurrentDictionary() else {
        return false;
    };
    // SAFETY: the session dictionary has CFString keys.
    let d: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(d) };
    let key = CFString::from_static_str("CGSSessionScreenIsLocked");
    d.get(&key).is_some_and(|v| {
        v.downcast_ref::<CFBoolean>()
            .is_some_and(CFBoolean::as_bool)
            || v.downcast_ref::<CFNumber>()
                .and_then(CFNumber::as_i64)
                .is_some_and(|n| n != 0)
    })
}

pub fn asleep(display: u32) -> bool {
    CGDisplayIsAsleep(display)
}

/// `qos_class_t` values.
pub const QOS_USER_INTERACTIVE: u32 = 0x21;
pub const QOS_UTILITY: u32 = 0x11;

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
}

pub fn set_qos(class: u32) -> bool {
    // SAFETY: changes only the calling thread's QoS.
    unsafe { pthread_set_qos_class_self_np(class, 0) == 0 }
}

/// A busy thread's cycles a second at user-interactive QoS, so that cycles
/// read as a share of a core at a performance core's pace, as idle-run.py
/// counts them.
pub fn busy_hz() -> f64 {
    std::thread::spawn(|| {
        set_qos(QOS_USER_INTERACTIVE);
        let a = own();
        let t = std::time::Instant::now();
        let mut x = 0u64;
        while t.elapsed().as_millis() < 300 {
            x = std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
        }
        let b = own();
        (b.cycles - a.cycles) as f64 / (b.cpu_s - a.cpu_s).max(1e-9)
    })
    .join()
    .unwrap_or(f64::NAN)
}

pub fn qos_name(class: u32) -> &'static str {
    match class {
        QOS_USER_INTERACTIVE => "user-interactive",
        QOS_UTILITY => "utility",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::seconds;

    #[test]
    fn ps_times() {
        assert_eq!(seconds("0:01.25"), Some(1.25));
        assert_eq!(seconds("12:00.50"), Some(720.5));
        assert_eq!(seconds("1:02:03.00"), Some(3723.0));
        assert_eq!(seconds("2-00:00:01.00"), Some(172_801.0));
    }
}
