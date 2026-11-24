// SPDX-License-Identifier: GPL-3.0-or-later
//! The WinEvent listener: an out-of-context `SetWinEventHook` on a thread of
//! its own, which tells the worker which top-level window each event came
//! from. Out-of-context events arrive through this thread's message loop.

#![allow(
    unsafe_code,
    reason = "the WinEvent hook, its callback and its message loop"
)]

use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use hootkey_core::Timestamp;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

use super::Msg;
use super::desk::{self, Key};
use crate::A11yError;

// WinEvent IDs (winuser.h).
pub const SYSTEM_FOREGROUND: u32 = 0x0003;
pub const SYSTEM_MENUPOPUPSTART: u32 = 0x0006;
pub const SYSTEM_MENUPOPUPEND: u32 = 0x0007;
pub const SYSTEM_CAPTURESTART: u32 = 0x0008;
pub const SYSTEM_CAPTUREEND: u32 = 0x0009;
pub const SYSTEM_MOVESIZEEND: u32 = 0x000B;
pub const SYSTEM_MINIMIZESTART: u32 = 0x0016;
pub const SYSTEM_MINIMIZEEND: u32 = 0x0017;
pub const OBJECT_SHOW: u32 = 0x8002;
pub const OBJECT_HIDE: u32 = 0x8003;
pub const OBJECT_DESTROY: u32 = 0x8001;
pub const OBJECT_FOCUS: u32 = 0x8005;
pub const OBJECT_LOCATIONCHANGE: u32 = 0x800B;
pub const OBJECT_CLOAKED: u32 = 0x8017;
pub const OBJECT_UNCLOAKED: u32 = 0x8018;

/// The hooked ranges: the system events from foreground to minimise end,
/// and the object events from create to uncloaked. UIA's own event and
/// property IDs (0x4E00.., 0x7500..) are left out.
const RANGES: [(u32, u32); 2] = [
    (SYSTEM_FOREGROUND, SYSTEM_MINIMIZEEND),
    (0x8000, OBJECT_UNCLOAKED),
];

const OBJID_WINDOW: i32 = 0;
const OBJID_CARET: i32 = -8;
const OBJID_CURSOR: i32 = -9;
const CHILDID_SELF: i32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawEvent {
    pub event: u32,
    /// The top-level window the event's window belongs to.
    pub root: Key,
    /// The event is about the top-level window itself, not something in it.
    pub top_level: bool,
    pub at: Timestamp,
}

/// Where the callback sends events; it has no context pointer of its own.
static SINK: Mutex<Option<Sender<Msg>>> = Mutex::new(None);

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Capture changes on every click, and the caret and cursor move all the
    // time; none of them changes what can be clicked.
    if matches!(event, SYSTEM_CAPTURESTART | SYSTEM_CAPTUREEND)
        || matches!(id_object, OBJID_CARET | OBJID_CURSOR)
    {
        return;
    }
    let Some(root) = desk::root_of(hwnd) else {
        return;
    };
    let e = RawEvent {
        event,
        root: desk::key(root),
        top_level: root == hwnd && id_object == OBJID_WINDOW && id_child == CHILDID_SELF,
        at: Timestamp::now(),
    };
    if let Some(tx) = SINK.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        let _ = tx.send(Msg::Event(e));
    }
}

pub struct Listener {
    tid: u32,
    handle: Option<JoinHandle<()>>,
}

impl Listener {
    /// Starts the listener; only one can run per process.
    pub fn start(tx: Sender<Msg>) -> Result<Self, A11yError> {
        {
            let mut sink = SINK.lock().unwrap_or_else(PoisonError::into_inner);
            if sink.is_some() {
                return Err(A11yError::Os(
                    "the WinEvent listener is already running".into(),
                ));
            }
            *sink = Some(tx);
        }
        let (ready_tx, ready_rx) = channel();
        let handle = thread::spawn(move || {
            // SAFETY: out-of-context hooks, then this thread's message loop,
            // where their events are delivered. They are removed when the
            // loop ends.
            unsafe {
                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                let hooks: Vec<HWINEVENTHOOK> = RANGES
                    .iter()
                    .map(|&(min, max)| SetWinEventHook(min, max, None, Some(on_event), 0, 0, flags))
                    .collect();
                if hooks.iter().any(HWINEVENTHOOK::is_invalid) {
                    for h in hooks.into_iter().filter(|h| !h.is_invalid()) {
                        let _ = UnhookWinEvent(h);
                    }
                    let _ = ready_tx.send(Err(()));
                    return;
                }
                let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                for h in hooks {
                    let _ = UnhookWinEvent(h);
                }
            }
        });
        match ready_rx.recv() {
            Ok(Ok(tid)) => Ok(Self {
                tid,
                handle: Some(handle),
            }),
            _ => {
                clear_sink();
                let _ = handle.join();
                Err(A11yError::Os("SetWinEventHook failed".into()))
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: ends that thread's message loop, which unhooks.
            let _ = unsafe { PostThreadMessageW(self.tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = handle.join();
            clear_sink();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

fn clear_sink() {
    *SINK.lock().unwrap_or_else(PoisonError::into_inner) = None;
}
