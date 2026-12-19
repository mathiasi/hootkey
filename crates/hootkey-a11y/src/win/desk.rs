// SPDX-License-Identifier: GPL-3.0-or-later
//! Top-level windows in z-order, and which one is under a point.

#![allow(unsafe_code, reason = "Win32 window queries")]

use std::ffi::c_void;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, USER_DEFAULT_SCREEN_DPI, WS_EX_LAYERED, WS_EX_TRANSPARENT,
    WindowFromPoint,
};
use windows::core::{BOOL, Owned, PWSTR};

use crate::compose::{WindowNow, is_desktop_class};
use crate::geom::ScreenRect;

/// A top-level window, by its handle's value: plain data, so it is `Send`.
pub type Key = isize;

pub fn hwnd(k: Key) -> HWND {
    HWND(k as *mut c_void)
}

/// The scale of the display a window is on, as the window sees it: 1.5 at
/// 150%. 1 for one that has just gone.
pub fn scale(window: HWND) -> f64 {
    // SAFETY: a query by handle, 0 for one that isn't a window.
    match unsafe { GetDpiForWindow(window) } {
        0 => 1.0,
        dpi => f64::from(dpi) / f64::from(USER_DEFAULT_SCREEN_DPI),
    }
}

pub fn key(h: HWND) -> Key {
    h.0 as isize
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    let size = size_of_val(&v) as u32;
    // SAFETY: a u32 out-value of the size passed.
    let ok = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut v).cast(), size) };
    ok.is_ok() && v != 0
}

/// The window's visible frame: without the invisible resize borders that
/// `GetWindowRect` includes on Windows 10 and 11.
fn frame(h: HWND) -> Option<ScreenRect> {
    let mut r = RECT::default();
    let size = size_of_val(&r) as u32;
    let bounds = DWMWA_EXTENDED_FRAME_BOUNDS;
    // SAFETY: a RECT out-value of the size passed.
    let dwm = unsafe { DwmGetWindowAttribute(h, bounds, (&raw mut r).cast(), size) };
    // SAFETY: a valid out-pointer.
    if dwm.is_err() && unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return None;
    }
    let rect = ScreenRect::new(r.left, r.top, r.right, r.bottom);
    (!rect.is_empty()).then_some(rect)
}

pub fn window_rect(k: Key) -> Option<ScreenRect> {
    frame(hwnd(k))
}

/// A window's frame from DWM only, without [`frame`]'s fallback to
/// `GetWindowRect`, whose invisible resize borders make it another size:
/// two reads compared must be of one kind.
pub fn dwm_frame(k: Key) -> Option<ScreenRect> {
    let mut r = RECT::default();
    let size = size_of_val(&r) as u32;
    // SAFETY: a RECT out-value of the size passed.
    unsafe {
        DwmGetWindowAttribute(
            hwnd(k),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size,
        )
    }
    .ok()?;
    let rect = ScreenRect::new(r.left, r.top, r.right, r.bottom);
    (!rect.is_empty()).then_some(rect)
}

fn is_shown(h: HWND) -> bool {
    // SAFETY: plain query; a window that is gone answers false.
    unsafe { IsWindowVisible(h) }.as_bool()
}

fn is_minimised(h: HWND) -> bool {
    // SAFETY: plain query; a window that is gone answers false.
    unsafe { IsIconic(h) }.as_bool()
}

fn ex_style(h: HWND) -> u32 {
    // SAFETY: plain query; a window that is gone answers 0.
    unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 }
}

/// The process a window belongs to, or 0 if the window is gone.
fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: a valid out-pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// Every top-level window, topmost first, or why there is no list.
fn all_windows() -> windows::core::Result<Vec<HWND>> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the &mut Vec passed below, alive for EnumWindows.
        let all = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
        all.push(h);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    // SAFETY: the callback only uses `all` during the call.
    unsafe { EnumWindows(Some(each), LPARAM(&raw mut all as isize)) }?;
    Ok(all)
}

/// The top-level windows a hint could be on, topmost first: shown, not
/// minimised, not cloaked (another virtual desktop, a suspended app), with
/// an area, not ours, and not transparent to the mouse (layered and
/// `WS_EX_TRANSPARENT`, as our own overlays are).
pub fn list() -> Vec<WindowNow<Key>> {
    try_list().unwrap_or_default()
}

/// [`list`], or why Windows gave no list. Our callback never stops the
/// enumeration, so an error is its own, and the windows listed before it
/// are thrown away: a short list would read as fewer gaps (D-077).
pub fn try_list() -> windows::core::Result<Vec<WindowNow<Key>>> {
    let own = std::process::id();
    let mut out = Vec::new();
    for h in all_windows()? {
        if !listable(h, own) {
            continue;
        }
        if let Some(rect) = frame(h) {
            let key = key(h);
            let desktop = is_desktop_class(&class_of(key));
            out.push(WindowNow { key, rect, desktop });
        }
    }
    Ok(out)
}

/// What [`list`] asks of a window, but its area.
fn listable(h: HWND, own: u32) -> bool {
    let click_through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    is_shown(h)
        && !is_minimised(h)
        && pid_of(h) != own
        && ex_style(h) & click_through != click_through
        && !cloaked(h)
}

/// Whether the next [`list`] would take this window, area aside.
pub fn is_listable(k: Key) -> bool {
    listable(hwnd(k), std::process::id())
}

/// The top-level window under a point (`WindowFromPoint`, which skips
/// windows that are transparent to the mouse).
pub fn root_at(x: i32, y: i32) -> Key {
    // SAFETY: plain queries.
    key(unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) })
}

pub fn foreground() -> Option<Key> {
    // SAFETY: plain queries.
    let h = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
    (!h.is_invalid()).then(|| key(h))
}

/// The top-level window an event's window belongs to.
pub fn root_of(h: HWND) -> Option<HWND> {
    if h.is_invalid() {
        return None;
    }
    // SAFETY: plain query; a stale handle gives null.
    let root = unsafe { GetAncestor(h, GA_ROOT) };
    (!root.is_invalid()).then_some(root)
}

pub fn exists(k: Key) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindow(Some(hwnd(k))) }.as_bool()
}

/// Windows' own test: the window's thread hasn't taken messages for 5 s.
pub fn is_hung(k: Key) -> bool {
    // SAFETY: plain query.
    unsafe { IsHungAppWindow(hwnd(k)) }.as_bool()
}

pub fn class_of(k: Key) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer outlives the call.
    let n = unsafe { GetClassNameW(hwnd(k), &mut buf) };
    wide(&buf[..usize::try_from(n).unwrap_or(0)])
}

/// A process, opened for a name query only.
fn open_process(pid: u32) -> Option<Owned<HANDLE>> {
    // SAFETY: plain call.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: the handle just opened, which nothing else closes.
    Some(unsafe { Owned::new(process) })
}

/// The full path of a process's executable.
fn image_path(process: &Owned<HANDLE>) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let out = PWSTR(buf.as_mut_ptr());
    // SAFETY: the buffer and its length outlive the call.
    unsafe { QueryFullProcessImageNameW(**process, PROCESS_NAME_WIN32, out, &mut len) }.ok()?;
    Some(wide(&buf[..(len as usize).min(buf.len())]))
}

/// The executable's file name, e.g. `chrome.exe`. Never the window title.
pub fn exe_of(k: Key) -> String {
    let path = open_process(pid_of(hwnd(k))).and_then(|process| image_path(&process));
    let Some(path) = path else {
        return String::from("?");
    };
    path.rsplit('\\').next().unwrap_or(&path).to_string()
}
