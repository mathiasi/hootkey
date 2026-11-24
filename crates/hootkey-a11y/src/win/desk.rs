// SPDX-License-Identifier: GPL-3.0-or-later
//! Top-level windows in z-order, and which one is under a point.

#![allow(unsafe_code, reason = "Win32 window queries")]

use std::ffi::c_void;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, WS_EX_LAYERED, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::{BOOL, PWSTR};

use crate::compose::WindowNow;
use crate::geom::ScreenRect;

/// A top-level window, by its handle's value: plain data, so it is `Send`.
pub type Key = isize;

pub fn hwnd(k: Key) -> HWND {
    HWND(k as *mut c_void)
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
    // SAFETY: a u32 out-value of the size passed.
    let ok = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            (&raw mut v).cast(),
            size_of::<u32>() as u32,
        )
    };
    ok.is_ok() && v != 0
}

/// The window's visible frame: without the invisible resize borders that
/// `GetWindowRect` includes on Windows 10 and 11.
fn frame(h: HWND) -> Option<ScreenRect> {
    let mut r = RECT::default();
    // SAFETY: a RECT out-value of the size passed.
    let dwm = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size_of::<RECT>() as u32,
        )
    };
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

/// The top-level windows a hint could be on, topmost first: shown, not
/// minimised, not cloaked (another virtual desktop, a suspended app), with
/// an area, not ours, and not transparent to the mouse (layered and
/// `WS_EX_TRANSPARENT`, as our own overlays are).
pub fn list() -> Vec<WindowNow<Key>> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the &mut Vec passed below, alive for EnumWindows.
        let all = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
        all.push(h);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    // SAFETY: the callback only uses `all` during the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut all as isize)) };

    // SAFETY: plain query.
    let own = unsafe { GetCurrentProcessId() };
    let click_through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    let mut out = Vec::new();
    for h in all {
        // SAFETY: plain queries on a window EnumWindows just returned; a
        // window that is gone by now answers false or 0.
        let (shown, minimised, ex_style, pid) = unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            (
                IsWindowVisible(h).as_bool(),
                IsIconic(h).as_bool(),
                GetWindowLongPtrW(h, GWL_EXSTYLE) as u32,
                pid,
            )
        };
        if !shown || minimised || pid == own || ex_style & click_through == click_through {
            continue;
        }
        if cloaked(h) {
            continue;
        }
        if let Some(rect) = frame(h) {
            out.push(WindowNow { key: key(h), rect });
        }
    }
    out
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

/// The executable's file name, e.g. `chrome.exe`. Never the window title.
pub fn exe_of(k: Key) -> String {
    let mut pid = 0u32;
    // SAFETY: valid out-pointer.
    unsafe { GetWindowThreadProcessId(hwnd(k), Some(&mut pid)) };
    // SAFETY: opening a process for a name query only; closed below.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return String::from("?");
    };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer and its length outlive the call.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_ok();
    // SAFETY: the handle opened above.
    let _ = unsafe { CloseHandle(process) };
    if !ok {
        return String::from("?");
    }
    let path = wide(&buf[..(len as usize).min(buf.len())]);
    path.rsplit('\\').next().unwrap_or(&path).to_string()
}
