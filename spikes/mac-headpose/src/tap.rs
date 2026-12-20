// SPDX-License-Identifier: GPL-3.0-or-later
//! The keyboard tap that `scroll` holds its keys with, and the Accessibility
//! permission it and the scrolling need. It looks at every key, as Hootkey
//! does, and passes on all but the few that [`Keys`] keeps.

use std::cell::OnceCell;
use std::ffi::c_void;
use std::process::Command;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFMachPort, CFRetained, CFRunLoop, CFString, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType, CGPreflightPostEventAccess,
};

use crate::keys::{Keys, What};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const CFDictionary) -> u8;
    static kAXTrustedCheckOptionPrompt: *const CFString;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// Whether a password field has the keyboard, so that no tap gets its keys.
pub fn secure_input() -> bool {
    // SAFETY: takes nothing and reads a flag.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

static END: AtomicBool = AtomicBool::new(false);

extern "C" fn end(_: libc::c_int) {
    END.store(true, Ordering::Relaxed);
}

/// Has `kill` end the trial as its keys do, with the camera closed properly.
pub fn end_on_sigterm() {
    let end: extern "C" fn(libc::c_int) = end;
    // SAFETY: the handler only stores into an atomic.
    unsafe { libc::signal(libc::SIGTERM, end as libc::sighandler_t) };
}

pub fn told_to_end() -> bool {
    END.load(Ordering::Relaxed)
}

/// Whether this app may control the whole Mac, under Privacy & Security. On
/// macOS 27.3 someone can also allow it for some apps only. The first answer
/// is then yes too, and a tap can be made, but no key ever reaches it.
pub fn allowed() -> bool {
    // SAFETY: takes nothing and reads a permission.
    unsafe { AXIsProcessTrusted() != 0 && CGPreflightPostEventAccess() }
}

/// Has macOS ask for it if it's missing, and waits for the switch. True if it
/// was there from the start. If not, this process should end and a new one
/// start: what a running one is told may be old.
pub fn ask(patience: Duration) -> Result<bool, String> {
    if allowed() {
        return Ok(true);
    }
    // SAFETY: a CFString constant that lives as long as the process; and the
    // options hold what the call reads, the prompt key with a CFBoolean.
    unsafe {
        let prompt = kAXTrustedCheckOptionPrompt
            .as_ref()
            .ok_or("no such option")?;
        let options =
            CFDictionary::<CFString, CFBoolean>::from_slices(&[prompt], &[CFBoolean::new(true)]);
        AXIsProcessTrustedWithOptions(ptr::from_ref(options.as_opaque()));
    }
    println!("waiting for mac-headpose to be allowed to control the whole Mac");
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let began = Instant::now();
    while began.elapsed() < patience {
        thread::sleep(Duration::from_millis(1000));
        // A new process each time, whose answer is fresh.
        let new = Command::new(&me).arg("allowed").status();
        if new.map_err(|e| e.to_string())?.success() {
            return Ok(false);
        }
    }
    Err("mac-headpose wasn't allowed to control the whole Mac".into())
}

/// What the tap's thread, the one that scrolls and the camera's share.
#[derive(Debug, Default)]
pub struct Shared {
    keys: Mutex<Keys>,
    pub done: AtomicBool,
    /// Some key came through, so the tap works. Not which.
    pub heard: AtomicBool,
}

impl Shared {
    pub fn keys(&self) -> MutexGuard<'_, Keys> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Context {
    shared: Arc<Shared>,
    port: OnceCell<CFRetained<CFMachPort>>,
}

/// Taps the keyboard on a thread of its own until `done`.
pub fn start(shared: Arc<Shared>) -> Result<JoinHandle<()>, String> {
    let (ready, up) = mpsc::channel();
    let thread = thread::spawn(move || {
        let ctx = Context {
            shared,
            port: OnceCell::new(),
        };
        run(&ctx, &ready);
    });
    up.recv().map_err(|_| "the tap's thread died")??;
    Ok(thread)
}

fn run(ctx: &Context, ready: &mpsc::Sender<Result<(), String>>) {
    let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0);
    let info = ptr::from_ref(ctx).cast_mut().cast::<c_void>();
    // SAFETY: the callback has the tap callback's type, and `info` points at
    // `ctx`, which outlives the tap: it's gone before this returns.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(callback),
            info,
        )
    };
    let Some(port) = port else {
        let _ = ready.send(Err("macOS gives no keyboard tap".into()));
        return;
    };
    let (Some(source), Some(run_loop)) = (
        CFMachPort::new_run_loop_source(None, Some(&port), 0),
        CFRunLoop::current(),
    ) else {
        port.invalidate();
        let _ = ready.send(Err("no run loop for the tap".into()));
        return;
    };
    // SAFETY: a constant of Core Foundation's.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    let _ = ctx.port.set(port.clone());
    CGEvent::tap_enable(&port, true);
    let _ = ready.send(Ok(()));
    while !ctx.shared.done.load(Ordering::Relaxed) {
        CFRunLoop::run_in_mode(mode, 0.1, false);
    }
    CGEvent::tap_enable(&port, false);
    run_loop.remove_source(Some(&source), mode);
    port.invalidate();
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the Context the tap was made with. It's alive until
    // the tap is gone, and only this thread uses it.
    let ctx = unsafe { &*info.cast::<Context>() };
    let what = match kind {
        CGEventType::KeyDown => What::Down,
        CGEventType::KeyUp => What::Up,
        CGEventType::FlagsChanged => What::Modifiers,
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput => {
            // Keys may have come up unseen meanwhile.
            ctx.shared.keys().forget();
            if let Some(port) = ctx.port.get() {
                CGEvent::tap_enable(port, true);
            }
            return event.as_ptr();
        }
        _ => return event.as_ptr(),
    };
    // SAFETY: the event is valid for the length of the call.
    let e = Some(unsafe { event.as_ref() });
    let code = CGEvent::integer_value_field(e, CGEventField::KeyboardEventKeycode);
    let flags = CGEvent::flags(e).0;
    ctx.shared.heard.store(true, Ordering::Relaxed);
    if ctx.shared.keys().on(what, code as u16, flags) {
        ptr::null_mut()
    } else {
        event.as_ptr()
    }
}
