// SPDX-License-Identifier: GPL-3.0-or-later
//! Monitors, and the top-level windows a hint could be on, chosen as
//! `hootkey-a11y`'s `desk::list` chooses them (its module is private).

use std::ffi::c_void;

use hootkey_a11y::geom::ScreenRect;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
    IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, Owned, PWSTR};

use crate::model::{MonitorInfo, arr};

pub fn dpi_aware() {
    // SAFETY: plain call before any window or UIA object exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

/// Every monitor, left to right.
pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the &mut Vec passed below, alive for the call.
        let all = unsafe { &mut *(lp.0 as *mut Vec<HMONITOR>) };
        all.push(m);
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only uses `handles` during the call.
    let _ =
        unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut handles as isize)) };
    let mut out: Vec<MonitorInfo> = handles
        .into_iter()
        .filter_map(|h| {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: cbSize is set; a valid out-pointer.
            if !unsafe { GetMonitorInfoW(h, &mut info) }.as_bool() {
                return None;
            }
            let (mut x, mut y) = (96u32, 96u32);
            // SAFETY: out-pointers valid for the call.
            let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
            let r = info.rcMonitor;
            Some(MonitorInfo {
                rect: arr(&ScreenRect::new(r.left, r.top, r.right, r.bottom)),
                dpi: x,
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            })
        })
        .collect();
    out.sort_by_key(|m| (m.rect[0], m.rect[1]));
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Win {
    pub hwnd: isize,
    pub rect: ScreenRect,
}

impl Win {
    pub fn h(&self) -> HWND {
        HWND(self.hwnd as *mut c_void)
    }
}

fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    let size = size_of_val(&v) as u32;
    // SAFETY: a u32 out-value of the size passed.
    let ok = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut v).cast(), size) };
    ok.is_ok() && v != 0
}

/// DWM's frame bounds: without the invisible resize borders.
fn frame(h: HWND) -> Option<ScreenRect> {
    let mut r = RECT::default();
    let size = size_of_val(&r) as u32;
    // SAFETY: a RECT out-value of the size passed.
    let dwm =
        unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size) };
    // SAFETY: a valid out-pointer.
    if dwm.is_err() && unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return None;
    }
    let rect = ScreenRect::new(r.left, r.top, r.right, r.bottom);
    (!rect.is_empty()).then_some(rect)
}

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: a valid out-pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// Shown, not minimised, not ours, not transparent to the mouse, not
/// cloaked, with an area: topmost first.
pub fn list() -> Vec<Win> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the &mut Vec passed below, alive for EnumWindows.
        let all = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
        all.push(h);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    // SAFETY: the callback only uses `all` during the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut all as isize)) };
    let own = std::process::id();
    let click_through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
    all.into_iter()
        .filter(|&h| {
            // SAFETY: plain queries; a window that is gone answers false or 0.
            let (shown, iconic, ex) = unsafe {
                (
                    IsWindowVisible(h).as_bool(),
                    IsIconic(h).as_bool(),
                    GetWindowLongPtrW(h, GWL_EXSTYLE) as u32,
                )
            };
            shown
                && !iconic
                && pid_of(h) != own
                && ex & click_through != click_through
                && !cloaked(h)
        })
        .filter_map(|h| {
            frame(h).map(|rect| Win {
                hwnd: h.0 as isize,
                rect,
            })
        })
        .collect()
}

/// The foreground window's top-level window, by handle.
pub fn foreground() -> Option<isize> {
    // SAFETY: plain queries.
    let h = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
    (!h.is_invalid()).then_some(h.0 as isize)
}

pub fn is_hung(h: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsHungAppWindow(h) }.as_bool()
}

pub fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer outlives the call.
    let n = unsafe { GetClassNameW(h, &mut buf) };
    wide(&buf[..usize::try_from(n).unwrap_or(0)])
}

/// The executable's file name, e.g. `chrome.exe`. Never the window title.
pub fn exe_of(h: HWND) -> String {
    let pid = pid_of(h);
    // SAFETY: plain call.
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return "?".into();
    };
    // SAFETY: the handle just opened, which nothing else closes.
    let process: Owned<HANDLE> = unsafe { Owned::new(process) };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let out = PWSTR(buf.as_mut_ptr());
    // SAFETY: the buffer and its length outlive the call.
    if unsafe { QueryFullProcessImageNameW(*process, PROCESS_NAME_WIN32, out, &mut len) }.is_err() {
        return "?".into();
    }
    let path = wide(&buf[..(len as usize).min(buf.len())]);
    path.rsplit('\\').next().unwrap_or(&path).to_string()
}
