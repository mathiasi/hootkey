// SPDX-License-Identifier: GPL-3.0-or-later
//! What a step costs: its time, and this whole process's cycles meanwhile.
//! Not the calling thread's, since Vision works on threads of its own. Work
//! Vision hands to other processes or to the Neural Engine isn't in it.

use std::time::Instant;

use crate::log::{ms_since, now_ns, ticks_ms};

/// This process's cycles so far, over all its threads.
pub fn cycles() -> u64 {
    used().0
}

/// Its cycles and instructions so far. An efficiency core takes more cycles
/// for the same work, so the instructions tell whether the work changed.
pub fn used() -> (u64, u64) {
    let ri = usage();
    (ri.ri_cycles, ri.ri_instructions)
}

/// Its time on any core so far, ms: its own code's, and the kernel's for it.
pub fn times() -> [f64; 2] {
    let ri = usage();
    [ticks_ms(ri.ri_user_time), ticks_ms(ri.ri_system_time)]
}

/// All zero if macOS doesn't say.
fn usage() -> libc::rusage_info_v4 {
    let mut ri = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: the buffer is a `rusage_info_v4`, which the V4 flavor fills.
    unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            ri.as_mut_ptr().cast::<libc::rusage_info_t>(),
        );
        // Zeroed before, which is a valid one too.
        ri.assume_init()
    }
}

/// The calling thread's class of work: macOS may keep the lower ones on the
/// efficiency cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qos {
    Interactive = 0x21,
    Default = 0x15,
    Utility = 0x11,
}

pub fn set_qos(q: Qos) {
    // SAFETY: changes only the calling thread's QoS.
    unsafe { pthread_set_qos_class_self_np(q as u32, 0) };
}

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
}

/// A performance core's cycles a second, from a thread kept busy: cycles then
/// read as a share of such a core, as in Spike L. The best of five, as Spike
/// N's: an M1's core runs slower when others are busy too, and one reading of
/// 0.3 s, as Spike O's runs had, gave 2.4 to 3.2 GHz. Five still differ by a
/// few percent, so compare runs at one clock: every log has its own as `hz`.
pub fn busy_hz() -> f64 {
    std::thread::spawn(|| {
        set_qos(Qos::Interactive);
        let mut x = 0u64;
        let mut once = || {
            let (a, t) = (cycles(), Instant::now());
            while t.elapsed().as_millis() < 200 {
                x = std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
            }
            (cycles() - a) as f64 / t.elapsed().as_secs_f64()
        };
        (0..5).map(|_| once()).fold(0.0, f64::max)
    })
    .join()
    .unwrap_or(f64::NAN)
}

/// Time, and cycles as ms of a core, of one step.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cost {
    pub ms: f64,
    pub cpu_ms: f64,
}

pub fn of<T>(hz: f64, step: impl FnOnce() -> T) -> (T, Cost) {
    let (c, t) = (cycles(), now_ns());
    let out = step();
    let ms = ms_since(t);
    let cpu_ms = (cycles() - c) as f64 / hz * 1000.0;
    (out, Cost { ms, cpu_ms })
}
