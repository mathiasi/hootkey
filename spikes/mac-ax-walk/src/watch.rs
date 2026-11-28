// SPDX-License-Identifier: GPL-3.0-or-later
//! What signals a change: re-walks the window in front, and counts the
//! notifications its app sent in between.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopSource, CFString, kCFRunLoopDefaultMode,
};

use crate::ax;
use crate::desk::{self, Window};
use crate::stats::{Log, p50, pct, quoted};
use crate::walk::{Item, Variant, find, walk};

const NOTIFICATIONS: &[&str] = &[
    "AXApplicationActivated",
    "AXCreated",
    "AXFocusedUIElementChanged",
    "AXFocusedWindowChanged",
    "AXLayoutChanged",
    // The next two are WebKit's and Chromium's own.
    "AXLayoutComplete",
    "AXLoadComplete",
    "AXMainWindowChanged",
    "AXMenuClosed",
    "AXMenuOpened",
    "AXMoved",
    "AXResized",
    "AXRowCollapsed",
    "AXRowCountChanged",
    "AXRowExpanded",
    "AXSelectedCellsChanged",
    "AXSelectedChildrenChanged",
    "AXSelectedRowsChanged",
    "AXSelectedTextChanged",
    "AXTitleChanged",
    "AXUIElementDestroyed",
    "AXValueChanged",
    "AXWindowCreated",
    "AXWindowDeminiaturized",
    "AXWindowMiniaturized",
    "AXWindowMoved",
    "AXWindowResized",
];

/// The layer of open menus.
const MENU_LAYER: i32 = 101;

type Counts = BTreeMap<String, usize>;

thread_local! {
    /// Notifications since the last tick. The observer's callback runs on
    /// the thread whose run loop it was added to, which is this one.
    static SEEN: RefCell<Counts> = const { RefCell::new(Counts::new()) };
}

unsafe extern "C-unwind" fn on_notification(
    _: NonNull<AXObserver>,
    _: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    _: *mut c_void,
) {
    // SAFETY: the system passes a valid string for the length of the call.
    let name = unsafe { name.as_ref() }.to_string();
    SEEN.with_borrow_mut(|seen| *seen.entry(name).or_default() += 1);
}

/// Notifications from one app, for as long as it lives.
struct Observer {
    pid: i32,
    source: CFRetained<CFRunLoopSource>,
    _observer: CFRetained<AXObserver>,
}

impl Observer {
    fn new(pid: i32) -> Result<Self, AXError> {
        let mut observer: *mut AXObserver = ptr::null_mut();
        // SAFETY: the callback matches the type and needs no context, and
        // `observer` outlives the call.
        let status =
            unsafe { AXObserver::create(pid, Some(on_notification), NonNull::from(&mut observer)) };
        if status != AXError::Success {
            return Err(status);
        }
        let observer = NonNull::new(observer).ok_or(AXError::Failure)?;
        // SAFETY: after success, the create call returns an owned observer.
        let observer = unsafe { CFRetained::from_raw(observer) };
        let app = ax::application(pid);
        let mut refused = Vec::new();
        for name in NOTIFICATIONS {
            // SAFETY: no context pointer is passed.
            let status = unsafe {
                observer.add_notification(&app, &CFString::from_static_str(name), ptr::null_mut())
            };
            if status != AXError::Success {
                refused.push(*name);
            }
        }
        println!("watching {}; refused: {refused:?}", desk::executable(pid));
        // SAFETY: the observer is alive.
        let source = unsafe { observer.run_loop_source() };
        if let Some(run_loop) = CFRunLoop::current() {
            // SAFETY: a constant of the system's.
            run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
        }
        Ok(Self {
            pid,
            source,
            _observer: observer,
        })
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        if let Some(run_loop) = CFRunLoop::current() {
            // SAFETY: a constant of the system's.
            run_loop.remove_source(Some(&self.source), unsafe { kCFRunLoopDefaultMode });
        }
    }
}

#[derive(Default)]
struct App {
    ticks: usize,
    changed: usize,
    changed_unsignalled: usize,
    walk_ms: Vec<f64>,
    /// Ticks in which each notification came: with a change, and without.
    with: Counts,
    without: Counts,
    menu_ticks: usize,
}

type Items = BTreeSet<(String, i32, i32, i32, i32)>;

fn key(items: &[Item]) -> Items {
    items
        .iter()
        .map(|i| {
            let r = i.shown;
            (i.role.clone(), r.left, r.top, r.right, r.bottom)
        })
        .collect()
}

pub fn run(length: Duration, interval: Duration, log: &mut Log) -> Result<(), String> {
    let start = Instant::now();
    let mut observer: Option<Observer> = None;
    let mut before: Option<(Window, Items)> = None;
    let mut apps: BTreeMap<String, App> = BTreeMap::new();
    while start.elapsed() < length {
        // SAFETY: a constant of the system's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        let end = Instant::now() + interval;
        // Without a source the run loop returns at once.
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            CFRunLoop::run_in_mode(mode, left.as_secs_f64(), false);
            if observer.is_none() {
                std::thread::sleep(left);
            }
        }
        let windows = desk::windows();
        let menus = windows.iter().filter(|w| w.layer == MENU_LAYER).count();
        let Some(front) = windows.into_iter().find(|w| w.layer == 0 && w.visible) else {
            continue;
        };
        if observer.as_ref().is_none_or(|o| o.pid != front.pid) {
            observer = Observer::new(front.pid)
                .inspect_err(|e| println!("{}: no observer, {}", front.app, e.0))
                .ok();
            SEEN.with_borrow_mut(Counts::clear);
            before = None;
        }
        let Some(root) = find(&front) else {
            before = None;
            continue;
        };
        let walked = walk(&root, front.rect, Variant::Visible);
        let items = key(&walked.items);
        // Those that came while walking belong to this tick too.
        let seen = SEEN.with_borrow_mut(std::mem::take);
        let previous = before.replace((front.clone(), items.clone()));
        // A window that moved or changed size takes all its elements along.
        let Some((_, old)) = previous.filter(|(w, _)| w.id == front.id && w.rect == front.rect)
        else {
            continue;
        };
        let differ = old.symmetric_difference(&items).count();
        let most = old.len().max(items.len());
        // As in Spike C: at least 10% of the elements, and at least 3.
        let changed = differ >= 3 && differ * 10 >= most;
        let app = apps.entry(front.app.clone()).or_default();
        app.ticks += 1;
        app.walk_ms.push(walked.ms);
        app.menu_ticks += usize::from(menus > 0);
        if changed {
            app.changed += 1;
            app.changed_unsignalled += usize::from(seen.is_empty());
        }
        let counts = if changed {
            &mut app.with
        } else {
            &mut app.without
        };
        for name in seen.keys() {
            *counts.entry(name.clone()).or_default() += 1;
        }
        let names: Vec<String> = seen
            .iter()
            .map(|(n, c)| format!("{}:{c}", quoted(n)))
            .collect();
        log.line(&format!(
            "\"t\":{:.2},\"app\":{},\"ms\":{:.1},\"items\":{},\"differ\":{differ},\
             \"changed\":{changed},\"menus\":{menus},\"seen\":{{{}}}",
            start.elapsed().as_secs_f64(),
            quoted(&front.app),
            walked.ms,
            items.len(),
            names.join(",")
        ));
    }
    for (name, a) in &apps {
        println!(
            "\n{name}: {} ticks, {} changed, {} of them without a notification; walk p50 {:.0}, \
             p95 {:.0} ms; a menu open in {} ticks",
            a.ticks,
            a.changed,
            a.changed_unsignalled,
            p50(&a.walk_ms),
            pct(&a.walk_ms, 95.0),
            a.menu_ticks
        );
        println!("  in changed ticks:   {:?}", a.with);
        println!("  in unchanged ticks: {:?}", a.without);
    }
    Ok(())
}
