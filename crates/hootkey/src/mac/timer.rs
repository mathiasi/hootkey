// SPDX-License-Identifier: GPL-3.0-or-later
//! A repeating timer on a dispatch queue: the app's once-a-second checks.

#![allow(unsafe_code, reason = "dispatch timer sources")]

use std::ffi::c_void;
use std::time::Duration;

use dispatch2::{
    _dispatch_source_type_timer, DispatchObject, DispatchQueue, DispatchSource, DispatchTime,
};

type Handler = dyn Fn() + Send + Sync;

/// Calls `handler` on `queue` every `interval`, the first time one interval
/// from now, for as long as the process runs. macOS may run it up to a
/// tenth of the interval late, which lets it group wake-ups.
pub fn every(
    interval: Duration,
    queue: &DispatchQueue,
    handler: impl Fn() + Send + Sync + 'static,
) {
    let handler: &'static Handler = Box::leak(Box::new(handler));
    let nanos = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
    // SAFETY: the timer type, which takes no handle and no mask.
    let source = unsafe {
        DispatchSource::new(
            (&raw const _dispatch_source_type_timer).cast_mut(),
            0,
            0,
            Some(queue),
        )
    };
    let start = DispatchTime::NOW.time(i64::try_from(nanos).unwrap_or(i64::MAX));
    source.set_timer(start, nanos, nanos / 10);
    let context: *const Handler = handler;
    // SAFETY: the context is a `&'static Handler`, boxed once more so that
    // it is a thin pointer, never freed, and `on_timer` reads it as one.
    unsafe { source.set_context(Box::into_raw(Box::new(context)).cast()) };
    source.set_event_handler_f(on_timer);
    source.activate();
    // Never cancelled, so it lasts as long as the process.
    std::mem::forget(source);
}

extern "C" fn on_timer(context: *mut c_void) {
    // SAFETY: the context `every` set: a pointer to a `*const Handler`
    // that points at a leaked handler. Neither is ever freed.
    let handler = unsafe { &**context.cast::<*const Handler>() };
    handler();
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_timer_repeats() {
        let queue = DispatchQueue::new("hootkey-test-timer", None);
        let (sent, received) = mpsc::channel();
        let started = Instant::now();
        every(Duration::from_millis(20), &queue, move || {
            let _ = sent.send(Instant::now());
        });
        let ticks: Vec<Instant> = (0..3)
            .map(|_| received.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        assert!(
            ticks[0] - started >= Duration::from_millis(15),
            "not at once"
        );
        assert!(ticks[2] > ticks[1] && ticks[1] > ticks[0]);
    }
}
