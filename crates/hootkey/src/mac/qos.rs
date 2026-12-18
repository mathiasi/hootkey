// SPDX-License-Identifier: GPL-3.0-or-later
//! The quality of service of vision's worker (M3.md, "Capture and power on
//! the Mac"): utility in the background, so that it stays on the efficiency
//! cores, and user-interactive from the hotkey until the engine has what the
//! worker found, so that the hotkey's tiles can get a performance core.
//!
//! The hotkey's thread raises it with an override, since the worker may be
//! in the middle of a read and can't raise itself. About 0.5 µs to start one
//! and as much to end it.

#![allow(
    unsafe_code,
    reason = "pthread's calls for a thread's quality of service"
)]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hootkey_engine::vision::{RaiseWorker, Raised};

// libSystem's.
unsafe extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
    fn pthread_override_qos_class_start_np(
        thread: libc::pthread_t,
        class: u32,
        relative_priority: i32,
    ) -> *mut c_void;
    fn pthread_override_qos_class_end_np(started: *mut c_void) -> i32;
}

/// `QOS_CLASS_UTILITY`.
const UTILITY: u32 = 0x11;
/// `QOS_CLASS_USER_INTERACTIVE`.
const USER_INTERACTIVE: u32 = 0x21;

/// For `hootkey_engine::vision::Options`: what its worker runs first, and
/// what raises it.
pub fn vision_worker() -> (Box<dyn FnOnce() + Send>, RaiseWorker) {
    // The worker's `pthread_t`, or 0 before it runs.
    let worker = Arc::new(AtomicUsize::new(0));
    let kept = worker.clone();
    let on_start = move || {
        // SAFETY: sets this thread's own class; no pointers.
        let error = unsafe { pthread_set_qos_class_self_np(UTILITY, 0) };
        if error != 0 {
            tracing::warn!(error, "can't lower the vision worker's quality of service");
        }
        // SAFETY: a plain query.
        kept.store(unsafe { libc::pthread_self() }, Ordering::Release);
    };
    let raise = move || -> Raised { Box::new(Override::start(worker.load(Ordering::Acquire))) };
    (Box::new(on_start), Box::new(raise))
}

/// A thread's class raised to user-interactive, until dropped. Nothing if
/// there is no thread yet, or macOS gave no override: then the worker does
/// the hotkey's reads at its own class.
struct Override(Option<NonNull<c_void>>);

// SAFETY: macOS lets any thread end an override; the pointer is used for
// nothing else.
unsafe impl Send for Override {}

impl Override {
    /// `worker` is what `on_start` kept: 0, or the vision worker.
    fn start(worker: libc::pthread_t) -> Self {
        if worker == 0 {
            return Self(None);
        }
        // SAFETY: the worker is alive. `Options::raise_worker` isn't called
        // once the thread may be gone, and it isn't joined before that.
        let started = unsafe { pthread_override_qos_class_start_np(worker, USER_INTERACTIVE, 0) };
        Self(NonNull::new(started))
    }
}

impl Drop for Override {
    fn drop(&mut self) {
        if let Some(started) = self.0.take() {
            // SAFETY: from the start call, and ended only here. The worker is
            // still alive: no raise lasts once it may be gone.
            unsafe { pthread_override_qos_class_end_np(started.as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::thread;

    use super::*;

    /// The scheduler's base priority of a thread of this process, by its
    /// system-wide ID.
    fn base_priority(thread_id: u64) -> i32 {
        /// `PROC_PIDTHREADID64INFO`, which the libc crate doesn't have.
        const THREAD_INFO_BY_ID: i32 = 15;
        // SAFETY: a struct of plain numbers.
        let mut info: libc::proc_threadinfo = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info) as i32;
        // SAFETY: the buffer is as long as the size passed.
        let n = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                THREAD_INFO_BY_ID,
                thread_id,
                (&raw mut info).cast(),
                size,
            )
        };
        assert_eq!(n, size, "no info about the thread");
        info.pth_priority
    }

    #[test]
    fn the_worker_is_low_until_raised_and_again_after() {
        let (on_start, raise) = vision_worker();
        // Nothing to raise yet.
        drop(raise());

        let (ready, started) = channel();
        let (stop, stopped) = channel::<()>();
        let worker = thread::spawn(move || {
            on_start();
            let mut id = 0;
            // SAFETY: an out-value, and 0 for this thread.
            unsafe { libc::pthread_threadid_np(0, &raw mut id) };
            ready.send(id).unwrap();
            let _ = stopped.recv();
        });
        let id = started.recv().unwrap();

        let mut own = 0;
        // SAFETY: as above.
        unsafe { libc::pthread_threadid_np(0, &raw mut own) };
        let low = base_priority(id);
        assert!(low < base_priority(own), "{low} is no lower than usual");
        let first = raise();
        let raised = base_priority(id);
        assert!(raised > low, "{low}, raised {raised}");
        // A newer hotkey's begins before the older one's goes.
        let second = raise();
        drop(first);
        assert_eq!(base_priority(id), raised);
        // Another thread ends it, as the engine's may.
        thread::spawn(move || drop(second)).join().unwrap();
        assert_eq!(base_priority(id), low);

        drop(stop);
        worker.join().unwrap();
    }
}
