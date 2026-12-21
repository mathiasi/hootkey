// SPDX-License-Identifier: GPL-3.0-or-later
//! What is on the screen, from the window server, and the processes behind
//! it. None of this needs a permission: window titles would, and they are
//! never asked for.

#![allow(unsafe_code, reason = "the window list and process calls")]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use objc2_core_foundation::{
    CFArray, CFBoolean, CFBundle, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL,
    CFURLPathStyle,
};
use objc2_core_graphics::{
    CGEventSource, CGEventSourceStateID, CGEventType, CGSessionCopyCurrentDictionary,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowAlpha, kCGWindowBounds,
    kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID,
};

use crate::geom::ScreenRect;

/// The layer of normal windows.
pub const NORMAL_LAYER: i32 = 0;
/// The Dock's window, which covers the whole display it is on.
const DOCK_LAYER: i32 = 20;
/// The menu bar: one strip per display, the window server's own.
const MENU_BAR_LAYER: i32 = 24;
/// Open menus, from the menu bar or a context menu.
pub const MENU_LAYER: i32 = 101;
/// Mission Control's backdrop: a window of WindowManager's over each
/// display, at this layer, while windows below it show as thumbnails
/// (D-062, macOS 27).
pub const OVERVIEW_LAYER: i32 = 19;

/// Owners whose windows are never walked and never cover anything:
/// - Stage Manager's, and notification banners, which have no clickable
///   roles (M3 plan).
/// - ⌘⇧5's screenshot UI (D-062): `screencapture`'s see-through windows
///   over every display, at layer 1498, above our panels, whose
///   accessibility calls all fail at once; and `screencaptureui`'s toolbar,
///   at 1499, with the see-through window it keeps over one display, at
///   24, for up to 11 s after a shot.
const SKIPPED: [&str; 4] = [
    "WindowManager",
    "NotificationCenter",
    "screencapture",
    "screencaptureui",
];
/// Every Hootkey's executable, in its bundle and from cargo.
const HOOTKEY: &str = "hootkey";
/// The layer of Hootkey's hint panels, `NSScreenSaverWindowLevel`
/// (`hootkey-overlay`'s `make_panel`).
const PANEL_LAYER: i32 = 1000;

/// What a listed window is, which decides how it is walked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum What {
    /// A window of an app, matched to one of its `AXWindows`.
    Window,
    /// An open menu, at the menu layer.
    Menu,
    /// The menu bar of one display: the front app's menus and the status
    /// items, walked as one.
    MenuBar,
    /// The Dock, walked from its app.
    Dock,
}

/// One window, as the window server lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    /// The window server's number for it.
    pub id: u32,
    pub pid: i32,
    pub layer: i32,
    pub rect: ScreenRect,
    pub what: What,
}

fn number(d: &CFDictionary<CFString, CFType>, key: &CFString) -> Option<f64> {
    d.get(key)?.downcast_ref::<CFNumber>()?.as_f64()
}

/// The keys a listing reads, made once per listing: making them for each
/// window was half of a listing's CPU time.
struct Keys {
    id: &'static CFString,
    pid: &'static CFString,
    layer: &'static CFString,
    alpha: &'static CFString,
    bounds: &'static CFString,
    edges: [CFRetained<CFString>; 4],
}

impl Keys {
    fn new() -> Self {
        // SAFETY: CoreGraphics' documented window list keys, constant for
        // the process's life.
        let (id, pid, layer, alpha, bounds) = unsafe {
            (
                kCGWindowNumber,
                kCGWindowOwnerPID,
                kCGWindowLayer,
                kCGWindowAlpha,
                kCGWindowBounds,
            )
        };
        Self {
            id,
            pid,
            layer,
            alpha,
            bounds,
            edges: ["X", "Y", "Width", "Height"].map(CFString::from_static_str),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Executable names by process, so a listing at the hotkey asks the
/// system only about processes it hasn't seen.
static EXES: Mutex<Option<HashMap<i32, Arc<str>>>> = Mutex::new(None);

/// The executable's file name, such as `Google Chrome`: all that logs say
/// about an app.
pub fn exe_of(pid: i32) -> Arc<str> {
    if let Some(exe) = lock(&EXES).get_or_insert_default().get(&pid) {
        return exe.clone();
    }
    let exe: Arc<str> = match path_of(pid) {
        Some(path) => match path.rsplit('/').next() {
            Some(name) if !name.is_empty() => name.into(),
            _ => format!("pid {pid}").into(),
        },
        None => format!("pid {pid}").into(),
    };
    lock(&EXES).get_or_insert_default().insert(pid, exe.clone());
    exe
}

/// Forgets the names of processes not in `alive`.
pub fn forget_exes_except(alive: &dyn Fn(i32) -> bool) {
    if let Some(exes) = lock(&EXES).as_mut() {
        exes.retain(|&pid, _| alive(pid));
    }
}

/// The path of the process's executable.
pub fn path_of(pid: i32) -> Option<String> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast::<c_void>(),
            buffer.len() as u32,
        )
    };
    let len = usize::try_from(len).ok().filter(|&n| n > 0)?;
    Some(String::from_utf8_lossy(&buffer[..len]).into_owned())
}

/// The bundle a process runs from, such as `/Applications/Google
/// Chrome.app`: the innermost one, so a helper app is its own. Chrome runs
/// from a copy for its updater, a folder ending in `.app.bundle`, so any
/// folder holding `Contents/MacOS` counts.
fn bundle_path(path: &str) -> Option<&str> {
    let end = path.rfind("/Contents/MacOS/")?;
    (end > 0).then(|| &path[..end])
}

/// The bundle identifier of the app a process runs from, such as
/// `com.google.Chrome`.
pub fn bundle_id(pid: i32) -> Option<String> {
    let path = path_of(pid)?;
    let path = CFString::from_str(bundle_path(&path)?);
    let url =
        CFURL::with_file_system_path(None, Some(&path), CFURLPathStyle::CFURLPOSIXPathStyle, true)?;
    let bundle = CFBundle::new(None, Some(&url))?;
    Some(bundle.identifier()?.to_string())
}

/// The calling thread's CPU time so far; zero if it can't be read.
pub fn thread_cpu() -> Duration {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid timespec for the call to fill.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } != 0 {
        return Duration::ZERO;
    }
    Duration::new(
        u64::try_from(t.tv_sec).unwrap_or(0),
        u32::try_from(t.tv_nsec).unwrap_or(0),
    )
}

/// This process's CPU cycles and instructions so far, from the kernel's
/// counters; `None` if they can't be read. Idle is judged by cycles, as on
/// Windows: in step 5's runs the worker ran on efficiency cores, where its
/// CPU time was about 2.5 times its cycles at a performance core's pace.
pub fn process_cycles() -> Option<(u64, u64)> {
    let mut ri = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    let pid = libc::c_int::try_from(std::process::id()).ok()?;
    // SAFETY: the buffer is a `rusage_info_v4`, which the V4 flavor fills.
    let r = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            ri.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if r != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so it filled the struct, which was
    // zeroed before.
    let ri = unsafe { ri.assume_init() };
    Some((ri.ri_cycles, ri.ri_instructions))
}

/// Seconds since the last input of any kind, from the hardware or posted
/// by an app: about 2 µs of CPU. Posted keys that an event tap swallowed, as
/// Hootkey's does, weren't counted (M3 step 12).
pub fn seconds_since_input() -> f64 {
    /// `kCGAnyInputEventType`.
    const ANY_INPUT: u32 = !0;
    CGEventSource::seconds_since_last_event_type(
        CGEventSourceStateID::CombinedSessionState,
        CGEventType(ANY_INPUT),
    )
}

/// Whether the screen is locked: the session says so.
pub fn screen_locked() -> bool {
    let Some(d) = CGSessionCopyCurrentDictionary() else {
        return false;
    };
    // SAFETY: the session dictionary has CFString keys.
    let d: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(d) };
    let key = CFString::from_static_str("CGSSessionScreenIsLocked");
    d.get(&key).is_some_and(|v| {
        v.downcast_ref::<CFBoolean>()
            .is_some_and(CFBoolean::as_bool)
            || v.downcast_ref::<CFNumber>()
                .and_then(CFNumber::as_i64)
                .is_some_and(|n| n != 0)
    })
}

/// Whether a process runs from a bundle: only those can have status
/// items.
pub fn is_app(pid: i32) -> bool {
    path_of(pid).is_some_and(|p| bundle_path(&p).is_some())
}

/// Every process's ID.
pub fn processes() -> Vec<i32> {
    // SAFETY: a null buffer asks for the count only.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let Ok(n) = usize::try_from(n) else {
        return Vec::new();
    };
    // Room for some that start in between.
    let mut pids = vec![0i32; n + 64];
    let bytes = i32::try_from(pids.len() * size_of::<i32>()).unwrap_or(i32::MAX);
    // SAFETY: the buffer holds `bytes` bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
    pids.truncate(usize::try_from(n).unwrap_or(0));
    pids.retain(|&p| p > 0);
    pids
}

/// One listing of the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    /// As [`list`] gives them.
    pub windows: Vec<Listed>,
    /// The frames of Mission Control's backdrops, one per display it is
    /// up on; empty when it isn't.
    pub overviews: Vec<ScreenRect>,
}

/// The on-screen windows of other processes, topmost first, without the
/// desktop, windows with no alpha or below the normal layer, the skipped
/// owners' windows and other Hootkeys' hint panels.
pub fn list() -> Vec<Listed> {
    try_listing().map(|l| l.windows).unwrap_or_default()
}

/// [`list`], and where Mission Control is up, or `None` if the window
/// server gave no list. No list isn't no windows: the hints' snapshots
/// say so rather than compose an empty desktop (D-077).
pub fn try_listing() -> Option<Listing> {
    let option =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let list = CGWindowListCopyWindowInfo(option, 0)?;
    // SAFETY: the call documents an array of dictionaries with CFString
    // keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    let me = i32::try_from(std::process::id()).unwrap_or(-1);
    let keys = Keys::new();
    let mut out = Listing::default();
    let mut dock_seen = false;
    for d in list.iter() {
        // The layer first: most windows below the normal one go at that.
        let Some(layer) = number(&d, keys.layer).map(|l| l as i32) else {
            continue;
        };
        if layer < NORMAL_LAYER {
            continue;
        }
        let (Some(id), Some(pid)) = (number(&d, keys.id), number(&d, keys.pid)) else {
            continue;
        };
        let (id, pid) = (id as u32, pid as i32);
        if pid == me || number(&d, keys.alpha) == Some(0.0) {
            continue;
        }
        let Some(rect) = bounds(&d, &keys) else {
            continue;
        };
        let exe = exe_of(pid);
        if is_overview(layer, &exe) {
            out.overviews.push(rect);
        }
        let Some(what) = what_of(layer, &exe, &mut dock_seen) else {
            continue;
        };
        out.windows.push(Listed {
            id,
            pid,
            layer,
            rect,
            what,
        });
    }
    Some(out)
}

/// Whether a window is Mission Control's backdrop. It is still left out
/// as WindowManager's.
fn is_overview(layer: i32, exe: &str) -> bool {
    layer == OVERVIEW_LAYER && exe == "WindowManager"
}

/// What a listed window at `layer` of the executable `exe` is, or `None`
/// to leave it out. Only the first Dock window at the Dock's layer is the
/// Dock; `dock_seen` says whether a listing has had it.
///
/// Another Hootkey's hint panels are left out as our own are: one over each
/// display, see-through, ignoring the mouse, and always on screen. A test
/// build beside the daily Hootkey, with a config of its own and so a lock of
/// its own, listed the other's panels as windows over both displays on
/// 2026-12-21. Neither walked a window under them until the daily one quit,
/// and the test build's first two hotkeys found no hints at all.
fn what_of(layer: i32, exe: &str, dock_seen: &mut bool) -> Option<What> {
    Some(match (layer, exe) {
        (MENU_BAR_LAYER, "WindowServer") => What::MenuBar,
        (_, "WindowServer") => return None,
        (DOCK_LAYER, "Dock") if !*dock_seen => {
            *dock_seen = true;
            What::Dock
        }
        (_, "Dock") => return None,
        (_, exe) if SKIPPED.contains(&exe) => return None,
        (PANEL_LAYER, HOOTKEY) => return None,
        (MENU_LAYER, _) => What::Menu,
        _ => What::Window,
    })
}

fn bounds(d: &CFDictionary<CFString, CFType>, keys: &Keys) -> Option<ScreenRect> {
    let bounds = d.get(keys.bounds)?;
    let bounds = bounds.downcast_ref::<CFDictionary>()?;
    // SAFETY: the bounds are documented as a dictionary that
    // CGRectMakeWithDictionaryRepresentation reads: CFString keys.
    let bounds = unsafe { &*std::ptr::from_ref(bounds).cast::<CFDictionary<CFString, CFType>>() };
    let [x, y, width, height] = keys
        .edges
        .each_ref()
        .map(|k| number(bounds, k).unwrap_or(0.0));
    let r = super::ax::rect(x, y, width, height);
    (!r.is_empty()).then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a listing costs this thread, against the window server's call
    /// alone. A measurement: `scripts/mac-test.sh -p hootkey-a11y --
    /// --ignored --nocapture listing_cost`.
    #[test]
    #[ignore = "a measurement"]
    fn listing_cost() {
        let option =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let n = 300;
        let per = |f: &dyn Fn() -> usize| {
            let (cpu, t) = (thread_cpu(), std::time::Instant::now());
            let mut count = 0;
            for _ in 0..n {
                count += f();
            }
            (
                (thread_cpu() - cpu) / n,
                t.elapsed() / n,
                count / n as usize,
            )
        };
        for _ in 0..2 {
            let raw =
                per(&|| CGWindowListCopyWindowInfo(option, 0).map_or(0, |l| l.count() as usize));
            let ours = per(&|| list().len());
            println!(
                "call alone: {:?} cpu, {:?} wall, {} windows",
                raw.0, raw.1, raw.2
            );
            println!(
                "list(): {:?} cpu, {:?} wall, {} kept",
                ours.0, ours.1, ours.2
            );
        }
    }

    /// The windows ⌘⇧5 showed on 2026-12-09, by layer and owner (D-062),
    /// beside the ones that stay.
    #[test]
    fn the_screenshot_ui_is_left_out() {
        let what = |layer, exe| what_of(layer, exe, &mut false);
        assert_eq!(what(1498, "screencapture"), None);
        assert_eq!(what(1499, "screencaptureui"), None);
        assert_eq!(what(MENU_BAR_LAYER, "screencaptureui"), None);
        assert_eq!(what(19, "WindowManager"), None);
        // A system alert is walked and covers what is under it.
        assert_eq!(what(8, "UserNotificationCenter"), Some(What::Window));
        assert_eq!(what(NORMAL_LAYER, "Google Chrome"), Some(What::Window));
        assert_eq!(what(MENU_LAYER, "Google Chrome"), Some(What::Menu));
        assert_eq!(what(MENU_BAR_LAYER, "WindowServer"), Some(What::MenuBar));
    }

    /// A second Hootkey on 2026-12-21: its panel over each display, at the
    /// screen saver's layer, hid every window under it. Its other windows
    /// are an app's like any other, and another app's window at that layer
    /// still covers what is under it.
    #[test]
    fn another_hootkeys_hint_panels_are_left_out() {
        let what = |layer, exe| what_of(layer, exe, &mut false);
        assert_eq!(what(PANEL_LAYER, "hootkey"), None);
        assert_eq!(what(NORMAL_LAYER, "hootkey"), Some(What::Window));
        assert_eq!(what(MENU_LAYER, "hootkey"), Some(What::Menu));
        assert_eq!(what(PANEL_LAYER, "Some Overlay"), Some(What::Window));
    }

    /// Mission Control on 2026-12-09: WindowManager's backdrop over each
    /// display at 19, its Spaces strip at 14, and while choosing, a frame at
    /// 0 and a label at 2. Only the backdrops say it is up, and none is
    /// listed as a window.
    #[test]
    fn mission_controls_backdrop_is_seen_but_not_listed() {
        assert!(is_overview(19, "WindowManager"));
        for layer in [14, 2, NORMAL_LAYER] {
            assert!(!is_overview(layer, "WindowManager"));
        }
        assert!(!is_overview(19, "Google Chrome"));
        assert_eq!(what_of(19, "WindowManager", &mut false), None);
    }

    #[test]
    fn only_the_first_dock_window_is_the_dock() {
        let mut seen = false;
        assert_eq!(what_of(DOCK_LAYER, "Dock", &mut seen), Some(What::Dock));
        assert_eq!(what_of(DOCK_LAYER, "Dock", &mut seen), None);
        assert_eq!(what_of(NORMAL_LAYER, "Dock", &mut false), None);
    }

    #[test]
    fn the_innermost_bundle_is_the_app() {
        assert_eq!(
            bundle_path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            Some("/Applications/Google Chrome.app")
        );
        assert_eq!(
            bundle_path("/Applications/A.app/Contents/Library/LoginItems/B.app/Contents/MacOS/B"),
            Some("/Applications/A.app/Contents/Library/LoginItems/B.app")
        );
        assert_eq!(
            bundle_path(
                "/private/var/folders/x/X/com.google.Chrome.code_sign_clone/code_sign_clone.a/\
                 Google Chrome.app.bundle/Contents/MacOS/Google Chrome"
            ),
            Some(
                "/private/var/folders/x/X/com.google.Chrome.code_sign_clone/code_sign_clone.a/\
                 Google Chrome.app.bundle"
            )
        );
        assert_eq!(bundle_path("/usr/libexec/trustd"), None);
    }
}
