// SPDX-License-Identifier: GPL-3.0-or-later
//! `SIGTERM`, from `hootkey quit`, and `SIGINT`, from Ctrl+C in a terminal,
//! as events on a dispatch queue. On the main queue the app then quits as
//! its menu would: tap removed, panels emptied, `run.json` closed.

#![allow(unsafe_code, reason = "signal(2) and dispatch signal sources")]

use std::ffi::{c_int, c_void};
use std::io;

use dispatch2::{_dispatch_source_type_signal, DispatchObject, DispatchQueue, DispatchSource};

/// The signals that quit Hootkey.
pub const QUIT: [c_int; 2] = [libc::SIGTERM, libc::SIGINT];

type Handler = dyn Fn(c_int) + Send + Sync;

/// What each source's event handler is given.
struct Context {
    signal: c_int,
    handler: &'static Handler,
}

/// Calls `handler` on `queue` for each of `signals` that arrives; signals
/// that arrive close together may come as one call. Those signals then no
/// longer end the process by themselves. The sources last as long as the
/// process. `handler` must not panic: that would abort the process.
pub fn on_signals(
    signals: &[c_int],
    queue: &DispatchQueue,
    handler: impl Fn(c_int) + Send + Sync + 'static,
) -> io::Result<()> {
    let handler: &'static Handler = Box::leak(Box::new(handler));
    for &signal in signals {
        let number = usize::try_from(signal).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: the signal type, given a signal number and no mask, as
        // that type asks.
        let source = unsafe {
            DispatchSource::new(
                (&raw const _dispatch_source_type_signal).cast_mut(),
                number,
                0,
                Some(queue),
            )
        };
        let context = Box::into_raw(Box::new(Context { signal, handler }));
        // SAFETY: the context is a `Context` that is never freed, and
        // `on_signal` reads it as one.
        unsafe { source.set_context(context.cast()) };
        source.set_event_handler_f(on_signal);
        source.activate();
        // Never cancelled, so it lasts as long as the process.
        std::mem::forget(source);
        // SAFETY: plain call. An ignored signal no longer ends the process,
        // and the source still sees it.
        if unsafe { libc::signal(signal, libc::SIG_IGN) } == libc::SIG_ERR {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

extern "C" fn on_signal(context: *mut c_void) {
    // SAFETY: the context `on_signals` set, which is never freed.
    let context = unsafe { &*context.cast::<Context>() };
    (context.handler)(context.signal);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_signal_reaches_the_handler_and_the_process_lives_on() {
        // SIGUSR2, not SIGTERM: an ignored signal stays ignored in child
        // processes, and the instance tests' children need SIGTERM.
        let queue = DispatchQueue::new("hootkey-test-signals", None);
        let (sent, received) = mpsc::channel();
        on_signals(&[libc::SIGUSR2], &queue, move |signal| {
            let _ = sent.send(signal);
        })
        .unwrap();
        // SAFETY: plain calls, sending the signal to this process.
        unsafe { libc::kill(libc::getpid(), libc::SIGUSR2) };
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)),
            Ok(libc::SIGUSR2)
        );
    }
}
