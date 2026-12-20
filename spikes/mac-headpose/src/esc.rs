// SPDX-License-Identifier: GPL-3.0-or-later
//! Esc as a hotkey for as long as a pass runs. It needs no permission, and
//! the app in front doesn't get the key, so stopping a pass stops nothing
//! else.

use std::ffi::{c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::stage::on_main;

static PRESSED: AtomicBool = AtomicBool::new(false);

const ESC: u32 = 53;
/// `kEventClassKeyboard`, and `kEventHotKeyPressed` in it.
const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const HOT_KEY_PRESSED: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

type Handler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetEventDispatcherTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: Handler,
        types: c_ulong,
        list: *const EventType,
        data: *mut c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn RemoveEventHandler(handler: *mut c_void) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: HotKeyId,
        target: *mut c_void,
        options: u32,
        out: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(key: *mut c_void) -> i32;
    fn CreateEvent(
        allocator: *const c_void,
        class: u32,
        kind: u32,
        when: f64,
        attributes: u32,
        out: *mut *mut c_void,
    ) -> i32;
    fn GetMainEventQueue() -> *mut c_void;
    fn PostEventToQueue(queue: *mut c_void, event: *mut c_void, priority: i16) -> i32;
    fn ReleaseEvent(event: *mut c_void);
}

extern "C" fn pressed(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> i32 {
    PRESSED.store(true, Ordering::SeqCst);
    0
}

fn ok(what: &str, status: i32) -> Result<(), String> {
    match status {
        0 => Ok(()),
        s => Err(format!("{what}: error {s}")),
    }
}

/// Esc is ours until this is dropped.
pub struct Esc {
    handler: usize,
    key: usize,
}

impl Esc {
    pub fn take() -> Result<Self, String> {
        PRESSED.store(false, Ordering::SeqCst);
        on_main(|_| {
            let (mut handler, mut key) = (null_mut(), null_mut());
            let of = EventType {
                class: KEYBOARD,
                kind: HOT_KEY_PRESSED,
            };
            let id = HotKeyId {
                signature: u32::from_be_bytes(*b"hkhp"),
                id: 1,
            };
            // SAFETY: on the main thread, as Carbon's events ask; the list is
            // copied, and the handler is a plain function.
            unsafe {
                let target = GetEventDispatcherTarget();
                let r = InstallEventHandler(target, pressed, 1, &of, null_mut(), &mut handler);
                ok("Esc's handler", r)?;
                let r = RegisterEventHotKey(ESC, 0, id, target, 0, &mut key);
                if r != 0 {
                    RemoveEventHandler(handler);
                }
                ok("Esc as a hotkey", r)?;
            }
            Ok(Self {
                handler: handler as usize,
                key: key as usize,
            })
        })?
    }

    pub fn pressed(&self) -> bool {
        PRESSED.load(Ordering::SeqCst)
    }

    /// Sends this app alone the event that the key would, for the check.
    pub fn pretend(&self) -> Result<(), String> {
        on_main(|_| {
            let mut event = null_mut();
            // SAFETY: the event is ours and is released; the queue keeps its own.
            unsafe {
                let r = CreateEvent(null(), KEYBOARD, HOT_KEY_PRESSED, 0.0, 0, &mut event);
                ok("an event", r)?;
                let r = PostEventToQueue(GetMainEventQueue(), event, 1);
                ReleaseEvent(event);
                ok("the event queue", r)
            }
        })?
    }
}

impl Drop for Esc {
    fn drop(&mut self) {
        let (handler, key) = (self.handler, self.key);
        let _ = on_main(move |_| {
            // SAFETY: both came from `take`, and are given back once.
            unsafe {
                UnregisterEventHotKey(key as *mut c_void);
                RemoveEventHandler(handler as *mut c_void);
            }
        });
    }
}
