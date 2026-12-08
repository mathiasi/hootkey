// SPDX-License-Identifier: GPL-3.0-or-later
//! The WinEvent listener: an out-of-context `SetWinEventHook` on a thread of
//! its own, which tells the worker which top-level window each event came
//! from. Out-of-context events arrive through this thread's message loop.

#![allow(unsafe_code, reason = "the WinEvent hooks and their message loop")]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hootkey_core::Timestamp;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostThreadMessageW, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};
use windows::core::Owned;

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

/// What a provider's worker tells its listener about the windows, and what
/// the listener counts for the worker's log. Each provider has its own.
#[derive(Debug, Default)]
pub struct Filter {
    /// The windows that can be walked now, from the newest listing; `None`
    /// before the first.
    seen: Mutex<Option<HashSet<Key>>>,
    /// Events held back since [`Filter::take_held`].
    held: AtomicU32,
}

impl Filter {
    /// The windows the newest listing found can be walked.
    pub fn set_seen(&self, seen: HashSet<Key>) {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(seen);
    }

    /// How many events were held back since the last call.
    pub fn take_held(&self) -> u32 {
        self.held.swap(0, Ordering::Relaxed)
    }
}

/// Where a listener's events go, and its provider's filter.
struct Sink {
    tx: Sender<Msg>,
    filter: Arc<Filter>,
}

/// How often a window that can't be seen gets one of its content events
/// through: enough for a walk when it shows again. A minimized Task Manager
/// raised 150 a second, and passing each one on cost 0.4% of a core.
const UNSEEN_EVERY: Duration = Duration::from_secs(1);

thread_local! {
    /// The sink of the listener whose thread this is. The callback has no
    /// context pointer, but out-of-context events arrive on the thread that
    /// set the hook, so each listener finds its own here. Nothing is shared
    /// between listeners: a provider can start while the one before is
    /// still ending (D-059).
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
    /// When each unseen window last got an event through.
    static PASSED: RefCell<HashMap<Key, Timestamp>> = RefCell::new(HashMap::new());
}

/// Whether to hold `e` back: an event about something inside a window that
/// can't be seen, which already got one through less than [`UNSEEN_EVERY`]
/// ago. System events, and events about a top-level window itself, can
/// change what can be seen, so they always go through.
fn hold_back(
    e: &RawEvent,
    seen: Option<&HashSet<Key>>,
    passed: &mut HashMap<Key, Timestamp>,
) -> bool {
    if e.top_level || e.event < 0x8000 || seen.is_none_or(|s| s.contains(&e.root)) {
        return false;
    }
    if passed.len() > 4096 {
        passed.clear();
    }
    match passed.get(&e.root) {
        Some(&t) if e.at < t.saturating_add(UNSEEN_EVERY) => true,
        _ => {
            passed.insert(e.root, e.at);
            false
        }
    }
}

extern "system" fn on_event(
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
    SINK.with_borrow(|sink| {
        let Some(Sink { tx, filter }) = sink else {
            return;
        };
        let held = {
            let seen = filter.seen.lock().unwrap_or_else(PoisonError::into_inner);
            PASSED.with(|p| hold_back(&e, seen.as_ref(), &mut p.borrow_mut()))
        };
        if held {
            filter.held.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let _ = tx.send(Msg::Event(e));
    });
}

/// Hooks a range of events, out of context and without our own. The events
/// arrive through this thread's message loop until the hook is dropped, on
/// this thread.
fn hook((min, max): (u32, u32)) -> Option<Owned<HWINEVENTHOOK>> {
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    // SAFETY: the callback lives as long as the program.
    let hook = unsafe { SetWinEventHook(min, max, None, Some(on_event), 0, 0, flags) };
    // SAFETY: the hook just set, which nothing else removes.
    (!hook.is_invalid()).then(|| unsafe { Owned::new(hook) })
}

/// This thread's message loop, until `WM_QUIT`.
fn message_loop() {
    let mut msg = MSG::default();
    // SAFETY: a valid out-pointer.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // SAFETY: the message GetMessageW just gave.
        let _ = unsafe { TranslateMessage(&msg) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&msg) };
    }
}

fn thread_id() -> u32 {
    // SAFETY: plain query.
    unsafe { GetCurrentThreadId() }
}

/// Ends that thread's message loop.
fn post_quit(tid: u32) {
    // SAFETY: plain call, which fails if the thread is gone.
    let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
}

pub struct Listener {
    tid: u32,
    handle: Option<JoinHandle<()>>,
}

impl Listener {
    /// Starts a listener on a thread of its own, which sends its events to
    /// `tx` and holds some back as `filter` says. Any number can run.
    pub fn start(tx: Sender<Msg>, filter: Arc<Filter>) -> Result<Self, A11yError> {
        let (ready_tx, ready_rx) = channel();
        let handle = thread::Builder::new()
            .name("hootkey-events".into())
            .spawn(move || {
                // Before the hooks: their events come through this thread.
                SINK.set(Some(Sink { tx, filter }));
                // Removed when the loop ends, or at once if one of them fails.
                let hooks: Option<Vec<_>> = RANGES.into_iter().map(hook).collect();
                let Some(_hooks) = hooks else {
                    let _ = ready_tx.send(Err(()));
                    return;
                };
                let _ = ready_tx.send(Ok(thread_id()));
                message_loop();
            })
            .map_err(|e| A11yError::Os(format!("spawning the listener: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(tid)) => Ok(Self {
                tid,
                handle: Some(handle),
            }),
            _ => {
                let _ = handle.join();
                Err(A11yError::Os("SetWinEventHook failed".into()))
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // Its hooks and its sink go with it.
            post_quit(self.tid);
            let _ = handle.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn event(event: u32, root: Key, top_level: bool, ms: u64) -> RawEvent {
        RawEvent {
            event,
            root,
            top_level,
            at: Timestamp(ms * MS),
        }
    }

    #[test]
    fn an_unseen_window_gets_one_content_event_through_a_second() {
        let seen: HashSet<Key> = [1].into();
        let mut passed = HashMap::new();
        let held: Vec<bool> = [0, 10, 500, 999, 1000, 1500, 2000]
            .iter()
            .map(|&ms| hold_back(&event(0x800C, 2, false, ms), Some(&seen), &mut passed))
            .collect();
        assert_eq!(held, [false, true, true, true, false, true, false]);
    }

    #[test]
    fn a_seen_window_gets_everything_through() {
        let seen: HashSet<Key> = [1].into();
        let mut passed = HashMap::new();
        for ms in 0..100 {
            assert!(!hold_back(
                &event(0x800C, 1, false, ms),
                Some(&seen),
                &mut passed
            ));
        }
    }

    #[test]
    fn what_can_change_what_is_seen_always_gets_through() {
        let seen: HashSet<Key> = [1].into();
        let mut passed = HashMap::new();
        assert!(!hold_back(
            &event(0x800C, 2, false, 0),
            Some(&seen),
            &mut passed
        ));
        // A show of the window itself, and a system event.
        assert!(!hold_back(
            &event(OBJECT_SHOW, 2, true, 1),
            Some(&seen),
            &mut passed
        ));
        assert!(!hold_back(
            &event(SYSTEM_MINIMIZEEND, 2, false, 2),
            Some(&seen),
            &mut passed
        ));
        assert!(hold_back(
            &event(OBJECT_SHOW, 2, false, 3),
            Some(&seen),
            &mut passed
        ));
    }

    #[test]
    fn before_the_first_listing_everything_gets_through() {
        let mut passed = HashMap::new();
        for ms in 0..100 {
            assert!(!hold_back(&event(0x800C, 2, false, ms), None, &mut passed));
        }
    }
}
