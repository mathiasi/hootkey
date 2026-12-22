// SPDX-License-Identifier: GPL-3.0-or-later
//! The listener thread: one `AXObserver` per app, on the thread's own run
//! loop, telling the worker which app sent what. A notification names an
//! element, not its window, and asking for the window would cost a message
//! to the app each time (M3 plan), so only the app is passed on. How far
//! each try at watching an app came goes to the worker too, which decides
//! when to try again ([`crate::watch`]).

#![allow(
    unsafe_code,
    reason = "AXObserver calls, their callback, and a run loop source"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use hootkey_core::Timestamp;
use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopMode, CFRunLoopRunResult, CFRunLoopSource,
    CFRunLoopSourceContext, CFString, kCFRunLoopDefaultMode,
};

use super::Msg;
use super::ax::{self, Element, SendElement};
use crate::A11yError;
use crate::watch::{Answer, Answers, Try, Watched};

/// Notification kinds as the scheduler takes them: codes like WinEvents'.
/// What happens to windows and apps is below 0x8000; what happens inside
/// them from 0x8000, and `AXTitleChanged` is 0x800C, a rename to D-026.
pub mod kind {
    pub const APP_ACTIVATED: u32 = 0x0003;
    pub const MENU_OPENED: u32 = 0x0006;
    pub const MENU_CLOSED: u32 = 0x0007;
    pub const MINIATURIZED: u32 = 0x0016;
    pub const DEMINIATURIZED: u32 = 0x0017;
    pub const FOCUSED_WINDOW: u32 = 0x0019;
    pub const MAIN_WINDOW: u32 = 0x001A;
    pub const WINDOW_CREATED: u32 = 0x001B;
    pub const WINDOW_MOVED: u32 = 0x001C;
    pub const WINDOW_RESIZED: u32 = 0x001D;
    pub const CREATED: u32 = 0x001E;
    pub const DESTROYED: u32 = 0x8001;
    pub const ROW_COUNT: u32 = 0x8004;
    pub const FOCUS: u32 = 0x8005;
    pub const TITLE: u32 = 0x800C;
    pub const VALUE: u32 = 0x800E;
    pub const LAYOUT_COMPLETE: u32 = 0x8015;
    pub const LOAD_COMPLETE: u32 = 0x8016;

    /// Kinds about what is inside a window, which want a walk.
    pub fn is_content(kind: u32) -> bool {
        kind >= 0x8000
    }
}

/// The notifications asked for: D-030's useful ones, the window and menu
/// ones, and what tells which app is in front. `AXLoadComplete` is
/// WebKit's and Chromium's, for pages. `AXCreated` comes for windows and
/// sheets, whose other notifications come with it, and for popovers, which
/// may raise no other: about 0.5 s after one shows, once it has settled.
/// Real apps sent 14 in 3 minutes, all beside an `AXWindowCreated`
/// (2026-12-15).
pub const NOTIFICATIONS: [(&str, u32); 18] = [
    ("AXApplicationActivated", kind::APP_ACTIVATED),
    ("AXMenuOpened", kind::MENU_OPENED),
    ("AXMenuClosed", kind::MENU_CLOSED),
    ("AXWindowMiniaturized", kind::MINIATURIZED),
    ("AXWindowDeminiaturized", kind::DEMINIATURIZED),
    ("AXFocusedWindowChanged", kind::FOCUSED_WINDOW),
    ("AXMainWindowChanged", kind::MAIN_WINDOW),
    ("AXWindowCreated", kind::WINDOW_CREATED),
    ("AXWindowMoved", kind::WINDOW_MOVED),
    ("AXWindowResized", kind::WINDOW_RESIZED),
    ("AXCreated", kind::CREATED),
    ("AXUIElementDestroyed", kind::DESTROYED),
    ("AXRowCountChanged", kind::ROW_COUNT),
    ("AXFocusedUIElementChanged", kind::FOCUS),
    ("AXTitleChanged", kind::TITLE),
    ("AXValueChanged", kind::VALUE),
    ("AXLayoutComplete", kind::LAYOUT_COMPLETE),
    ("AXLoadComplete", kind::LOAD_COMPLETE),
];

/// Passes of the run loop between two tries at watching an app, at most.
const DELIVER_MAX: usize = 1000;

/// The name of a kind, for logs and to ask for it.
pub fn name_of(kind: u32) -> &'static str {
    NOTIFICATIONS
        .iter()
        .find(|(_, k)| *k == kind)
        .map_or("?", |(n, _)| n)
}

/// What an app is watched for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Everything: an app with windows on screen.
    All,
    /// Its menus opening and closing, and the windows and focus its
    /// status items' menus bring, which may not be menus to accessibility:
    /// Control Center's raise no `AXMenuOpened`, and some apps' are
    /// popovers. An app with status items, or that shows their menus, and no
    /// window.
    Menus,
}

impl Scope {
    fn wants(self, kind: u32) -> bool {
        self == Scope::All
            || matches!(
                kind,
                kind::MENU_OPENED
                    | kind::MENU_CLOSED
                    | kind::WINDOW_CREATED
                    | kind::CREATED
                    | kind::FOCUSED_WINDOW
                    | kind::FOCUS
            )
    }
}

/// One notification, for the worker.
#[derive(Debug)]
pub struct Notice {
    pub pid: i32,
    pub kind: u32,
    pub at: Timestamp,
    /// The menu, for `AXMenuOpened`: an open menu's window is found by it.
    pub menu: Option<SendElement>,
}

enum Cmd {
    Watch(Try<Scope>),
    Unwatch(i32),
    Stop,
}

/// What wakes the listener's run loop from another thread.
struct Wake {
    run_loop: CFRetained<CFRunLoop>,
    source: CFRetained<CFRunLoopSource>,
}

// SAFETY: CFRunLoopSourceSignal and CFRunLoopWakeUp may be called from any
// thread, and retain and release of CF objects are thread-safe. Nothing
// else is called through these from another thread.
unsafe impl Send for Wake {}
// SAFETY: as above.
unsafe impl Sync for Wake {}

impl Wake {
    fn signal(&self) {
        // A signalled source stays signalled until its run loop handles
        // it, so a wake while the loop isn't running isn't lost.
        self.source.signal();
        self.run_loop.wake_up();
    }
}

/// Tells the listener which apps to watch. Cheap to clone.
#[derive(Clone)]
pub struct Watcher {
    tx: Sender<Cmd>,
    wake: Arc<Wake>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Watcher")
    }
}

impl Watcher {
    /// The worker gets a [`Msg::Watched`] back once it was tried.
    pub fn watch(&self, t: Try<Scope>) {
        if self.tx.send(Cmd::Watch(t)).is_ok() {
            self.wake.signal();
        }
    }

    pub fn unwatch(&self, pid: i32) {
        if self.tx.send(Cmd::Unwatch(pid)).is_ok() {
            self.wake.signal();
        }
    }
}

pub struct Listener {
    watcher: Watcher,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listener")
    }
}

impl Listener {
    /// `menu_opened` is set as soon as an app says a menu opened, so the
    /// worker's walk of a window can stop for it.
    pub fn start(to_worker: Sender<Msg>, menu_opened: Arc<AtomicBool>) -> Result<Self, A11yError> {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel();
        let thread = thread::Builder::new()
            .name("hootkey-a11y-ax".into())
            .spawn(move || listen(&rx, to_worker, menu_opened, &ready_tx))
            .map_err(|e| A11yError::Os(format!("spawning the listener: {e}")))?;
        match ready_rx.recv() {
            Ok(Some(wake)) => Ok(Self {
                watcher: Watcher {
                    tx,
                    wake: Arc::new(wake),
                },
                thread: Some(thread),
            }),
            _ => {
                let _ = thread.join();
                Err(A11yError::Os("the listener has no run loop".into()))
            }
        }
    }

    pub fn watcher(&self) -> Watcher {
        self.watcher.clone()
    }

    pub fn stop(&mut self) {
        if self.watcher.tx.send(Cmd::Stop).is_ok() {
            self.watcher.wake.signal();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop();
    }
}

thread_local! {
    /// Where the callbacks send what they hear. They run on the listener
    /// thread, whose run loop holds the observers' sources.
    static SINK: RefCell<Option<Sender<Msg>>> = const { RefCell::new(None) };
    static MENU_OPENED: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// The observers' callback. `refcon` is the app's process ID.
unsafe extern "C-unwind" fn on_notification(
    _: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    refcon: *mut c_void,
) {
    let at = Timestamp::now();
    // SAFETY: the system passes a valid string for the length of the call.
    let name = unsafe { name.as_ref() }.to_string();
    let Some(&(_, kind)) = NOTIFICATIONS.iter().find(|(n, _)| *n == name) else {
        return;
    };
    let pid = i32::try_from(refcon.addr()).unwrap_or(-1);
    if kind == kind::MENU_OPENED {
        MENU_OPENED.with_borrow(|flag| {
            if let Some(flag) = flag {
                flag.store(true, Ordering::Relaxed);
            }
        });
    }
    let menu = (kind == kind::MENU_OPENED).then(|| {
        // SAFETY: the element is valid for the call; retaining it keeps it
        // alive after.
        SendElement(unsafe { CFRetained::retain(element) })
    });
    SINK.with_borrow(|sink| {
        if let Some(tx) = sink {
            let _ = tx.send(Msg::Notice(Notice {
                pid,
                kind,
                at,
                menu,
            }));
        }
    });
}

/// The wake source's callback: makes the run loop return, so the listener
/// reads its commands.
unsafe extern "C-unwind" fn on_wake(_: *mut c_void) {
    if let Some(run_loop) = CFRunLoop::current() {
        run_loop.stop();
    }
}

/// Notifications from one app, for as long as it is watched.
struct Observer {
    app: Element,
    observer: CFRetained<AXObserver>,
    source: CFRetained<CFRunLoopSource>,
    answers: Answers<u32>,
}

/// What an app's reply to one `add_notification` means.
fn answer(status: AXError) -> Answer {
    match status {
        // The second when the app got to an earlier message that timed out
        // here.
        AXError::Success | AXError::NotificationAlreadyRegistered => Answer::Added,
        AXError::NotificationUnsupported => Answer::Unsupported,
        // A timeout, or no accessibility in that process, which fails at
        // once: one still launching, or that isn't an app (D-062).
        AXError::CannotComplete => Answer::Silent,
        // `NotImplemented` too: apps have given it for calls that worked
        // (Spike H), so it isn't taken for a no.
        _ => Answer::Failed,
    }
}

impl Observer {
    /// Hears nothing until [`ask`](Self::ask).
    fn new(pid: i32, run_loop: &CFRunLoop) -> Result<Self, AXError> {
        let mut observer: *mut AXObserver = ptr::null_mut();
        // SAFETY: the callback has the documented type, and `observer`
        // outlives the call.
        let status =
            unsafe { AXObserver::create(pid, Some(on_notification), NonNull::from(&mut observer)) };
        if status != AXError::Success {
            return Err(status);
        }
        let observer = NonNull::new(observer).ok_or(AXError::Failure)?;
        // SAFETY: after success, the create call returns an owned observer.
        let observer = unsafe { CFRetained::from_raw(observer) };
        // SAFETY: the observer is alive.
        let source = unsafe { observer.run_loop_source() };
        // SAFETY: a constant of the system's.
        run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
        Ok(Self {
            app: ax::application(pid),
            observer,
            source,
            answers: Answers::default(),
        })
    }

    /// Asks the app for what it doesn't send yet of what `t` wants. Also
    /// returns the last error that another try may get past, for logs.
    fn ask(&mut self, t: Try<Scope>) -> (Watched, Option<AXError>) {
        let refcon = ptr::without_provenance_mut::<c_void>(usize::try_from(t.pid).unwrap_or(0));
        let wanted = NOTIFICATIONS
            .into_iter()
            .map(|(_, kind)| kind)
            .filter(|&kind| t.scope.wants(kind));
        let mut error = None;
        let how = self.answers.ask(wanted, t.misses, |kind| {
            let name = CFString::from_static_str(name_of(kind));
            // SAFETY: the refcon is a plain number that the callback reads
            // as one, never as a pointer.
            let status = unsafe { self.observer.add_notification(&self.app, &name, refcon) };
            let answer = answer(status);
            if matches!(answer, Answer::Silent | Answer::Failed) {
                error = Some(status);
            }
            answer
        });
        (how, error)
    }

    fn remove(self, run_loop: &CFRunLoop) {
        // SAFETY: a constant of the system's.
        run_loop.remove_source(Some(&self.source), unsafe { kCFRunLoopDefaultMode });
    }
}

/// Tries to watch an app. An observer that got nothing is dropped with its
/// answers, so the next try starts from a new one; one that got something
/// stays while the rest is asked for.
fn watch(observers: &mut HashMap<i32, Observer>, t: Try<Scope>, run_loop: &CFRunLoop) -> Watched {
    let observer = match observers.remove(&t.pid) {
        Some(o) => Ok(o),
        None => Observer::new(t.pid, run_loop),
    };
    let (how, error) = match observer {
        Ok(mut o) => {
            let (how, error) = o.ask(t);
            if how > Watched::NotYet {
                observers.insert(t.pid, o);
            } else {
                o.remove(run_loop);
            }
            (how, error)
        }
        Err(e) => (Watched::NotYet, Some(e)),
    };
    if how != Watched::Full {
        tracing::debug!(
            exe = %super::desk::exe_of(t.pid),
            scope = ?t.scope,
            watched = ?how,
            error = error.map_or(0, ax::code),
            misses = t.misses,
            "app not watched in full"
        );
    }
    how
}

/// Hands on the notifications that came while an app was asked, so that
/// several apps that hang hold up the others' for one timeout, not one each.
/// The wake source may be heard here too. Its command is in the channel by
/// then, and [`listen`] reads that to the end before it waits.
fn deliver(mode: Option<&CFRunLoopMode>) {
    let mut empty = 0;
    for _ in 0..DELIVER_MAX {
        // One pass, which takes one message at most. A pass can also find
        // nothing because it took the loop's own wake-up, so only the
        // second in a row says that nothing is left.
        match CFRunLoop::run_in_mode(mode, 0.0, true) {
            CFRunLoopRunResult::Finished => return,
            CFRunLoopRunResult::TimedOut => empty += 1,
            _ => empty = 0,
        }
        if empty == 2 {
            return;
        }
    }
}

fn listen(
    rx: &Receiver<Cmd>,
    to_worker: Sender<Msg>,
    menu_opened: Arc<AtomicBool>,
    ready: &Sender<Option<Wake>>,
) {
    let Some(run_loop) = CFRunLoop::current() else {
        let _ = ready.send(None);
        return;
    };
    let mut context = CFRunLoopSourceContext {
        version: 0,
        info: ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
        equal: None,
        hash: None,
        schedule: None,
        cancel: None,
        perform: Some(on_wake),
    };
    // SAFETY: the context is a valid version 0 context, which the call
    // copies.
    let Some(source) = (unsafe { CFRunLoopSource::new(None, 0, &raw mut context) }) else {
        let _ = ready.send(None);
        return;
    };
    // SAFETY: a constant of the system's.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    SINK.set(Some(to_worker.clone()));
    MENU_OPENED.set(Some(menu_opened));
    let _ = ready.send(Some(Wake {
        run_loop: run_loop.clone(),
        source,
    }));

    let mut observers: HashMap<i32, Observer> = HashMap::new();
    loop {
        for cmd in rx.try_iter() {
            match cmd {
                Cmd::Stop => {
                    for (_, o) in observers.drain() {
                        o.remove(&run_loop);
                    }
                    return;
                }
                Cmd::Unwatch(pid) => {
                    if let Some(o) = observers.remove(&pid) {
                        o.remove(&run_loop);
                    }
                }
                Cmd::Watch(t) => {
                    let how = watch(&mut observers, t, &run_loop);
                    let _ = to_worker.send(Msg::Watched(t, how));
                    if how != Watched::Full {
                        deliver(mode);
                    }
                }
            }
        }
        // Until the wake source says there are commands.
        CFRunLoop::run_in_mode(mode, 1e9, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_distinct_and_titles_are_renames() {
        for (i, (_, a)) in NOTIFICATIONS.iter().enumerate() {
            for (_, b) in &NOTIFICATIONS[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(kind::TITLE, 0x800C);
        assert!(kind::is_content(kind::VALUE));
        assert!(!kind::is_content(kind::WINDOW_MOVED));
        // A popover's notice brings a listing, not a walk of every window.
        assert!(!kind::is_content(kind::CREATED));
    }

    #[test]
    fn a_timeout_is_told_from_a_notification_the_app_does_not_have() {
        assert_eq!(answer(AXError::Success), Answer::Added);
        assert_eq!(
            answer(AXError::NotificationAlreadyRegistered),
            Answer::Added
        );
        assert_eq!(answer(AXError::CannotComplete), Answer::Silent);
        assert_eq!(
            answer(AXError::NotificationUnsupported),
            Answer::Unsupported
        );
        assert_eq!(answer(AXError::NotImplemented), Answer::Failed);
        assert_eq!(answer(AXError::InvalidUIElement), Answer::Failed);
    }

    #[test]
    fn status_item_owners_hear_only_their_menus() {
        assert!(Scope::Menus.wants(kind::MENU_OPENED));
        assert!(Scope::Menus.wants(kind::WINDOW_CREATED));
        assert!(Scope::Menus.wants(kind::CREATED));
        assert!(!Scope::Menus.wants(kind::VALUE));
        assert!(Scope::All.wants(kind::VALUE));
    }
}
