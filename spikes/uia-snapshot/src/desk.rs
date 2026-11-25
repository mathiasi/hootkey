// SPDX-License-Identifier: GPL-3.0-or-later
//! Top-level windows in z-order, and the occlusion check: is a point on the
//! window it belongs to, or covered by another one?

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WindowFromPoint,
};
use windows::core::PWSTR;

pub fn dpi_aware() {
    // SAFETY: plain call before any window or UIA object exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

#[derive(Clone, Debug)]
pub struct Win {
    pub hwnd: HWND,
    /// 0 is the topmost.
    pub z: usize,
    /// The executable's file name, e.g. `chrome.exe`. Never the title.
    pub exe: String,
    pub class: String,
    pub rect: RECT,
    pub ex_style: u32,
}

pub fn exe_of(hwnd: HWND) -> String {
    let mut pid = 0u32;
    // SAFETY: valid HWND and out-pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    // SAFETY: opening a process for a name query only; the handle is closed below.
    let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return format!("pid {pid}");
    };
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer and its length outlive the call.
    let ok = unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok();
    // SAFETY: the handle opened above.
    let _ = unsafe { CloseHandle(h) };
    if !ok {
        return format!("pid {pid}");
    }
    let path = wide(&buf[..len as usize]);
    path.rsplit('\\').next().unwrap_or(&path).to_string()
}

pub fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer outlives the call.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    wide(&buf[..n.max(0) as usize])
}

fn cloaked(hwnd: HWND) -> bool {
    let mut v = 0u32;
    // SAFETY: a u32 out-value of the size passed.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut v).cast(),
            size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && v != 0
}

/// Visible, not minimised, not cloaked top-level windows with an area, in
/// z-order, topmost first.
pub fn top_level_windows() -> Vec<Win> {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
        // SAFETY: lp is the &mut Vec passed below, alive for EnumWindows.
        let out = unsafe { &mut *(lp.0 as *mut Vec<HWND>) };
        out.push(hwnd);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback only uses `all` during the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut all as isize)) };
    let mut out = Vec::new();
    for hwnd in all {
        // SAFETY: plain queries on a window EnumWindows just returned.
        let (visible, iconic) = unsafe { (IsWindowVisible(hwnd).as_bool(), IsIconic(hwnd).as_bool()) };
        if !visible || iconic || cloaked(hwnd) {
            continue;
        }
        let mut rect = RECT::default();
        // SAFETY: valid out-pointer.
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err()
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            continue;
        }
        // SAFETY: plain query.
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        out.push(Win {
            hwnd,
            z: out.len(),
            exe: exe_of(hwnd),
            class: class_of(hwnd),
            rect,
            ex_style,
        });
    }
    out
}

/// The monitor a point is on, by device name, or `None` off-screen.
pub fn monitor_at(x: i32, y: i32) -> Option<String> {
    // SAFETY: plain query.
    let m: HMONITOR = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) };
    if m.is_invalid() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize is set for the EX variant; valid out-pointer.
    unsafe { GetMonitorInfoW(m, (&raw mut info).cast()) }
        .as_bool()
        .then(|| wide(&info.szDevice))
}

/// True if the top-level window under `(x, y)` is `owner`.
pub fn visible_on(owner: HWND, x: i32, y: i32) -> bool {
    // SAFETY: plain queries.
    unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) == owner }
}

/// The top-level window an event's `hwnd` belongs to.
pub fn root_of(hwnd: HWND) -> HWND {
    if hwnd.is_invalid() {
        return hwnd;
    }
    // SAFETY: plain query; a stale HWND just returns null.
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}
