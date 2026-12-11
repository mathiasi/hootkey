// SPDX-License-Identifier: GPL-3.0-or-later
//! The overlay windows, their threads' message loops and the window queries,
//! behind safe functions.

#![allow(unsafe_code, reason = "the overlay windows and their message loops")]

use std::iter::successors;

use hootkey_core::Monitor;
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_TRANSITIONS_FORCEDISABLED, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GW_HWNDPREV, GetClassNameW,
    GetForegroundWindow, GetMessageW, GetWindow, GetWindowRect, HWND_TOPMOST, IsWindowVisible,
    LWA_ALPHA, MSG, PostThreadMessageW, RegisterClassW, RemovePropW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetPropW, SetWindowPos,
    ShowWindow, TranslateMessage, WM_APP, WM_NCDESTROY, WM_QUIT, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use super::{os, wide};
use crate::OverlayError;

/// Posted to an overlay thread when commands are waiting on its channel.
const WM_APP_COMMANDS: u32 = WM_APP + 1;
const CLASS: PCWSTR = w!("HootkeyOverlay");
/// Tells the shell that a window covering a whole monitor isn't a
/// full-screen app, and not to guess either (the remarks for
/// `ITaskbarList2::MarkFullscreenWindow`). Set before the window is shown.
const NON_RUDE: PCWSTR = w!("NonRudeHWND");
/// Where a walk up the z-order ends in any case: it changes under the walk,
/// which could otherwise go round in circles.
const MAX_ABOVE: usize = 1000;

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        // SAFETY: our own window, whose property goes before it does.
        let _ = unsafe { RemovePropW(hwnd, NON_RUDE) };
    }
    // SAFETY: every message is forwarded unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn module() -> Result<HINSTANCE, OverlayError> {
    // SAFETY: plain query for this program's own module.
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) };
    module.map(Into::into).map_err(os("GetModuleHandleW"))
}

fn register_class(module: HINSTANCE) {
    let class = WNDCLASSW {
        lpfnWndProc: Some(overlay_proc),
        hInstance: module,
        lpszClassName: CLASS,
        ..Default::default()
    };
    // Fails harmlessly after the first monitor.
    // SAFETY: the class and the strings it points to outlive the call.
    unsafe { RegisterClassW(&class) };
}

/// An overlay's window, until it is dropped. It belongs to the thread that
/// made it.
pub struct Window(HWND);

impl Window {
    /// A window that exactly covers the monitor: topmost, click-through,
    /// never focused, and hidden until [`Window::set_shown`].
    pub fn new(m: &Monitor) -> Result<Self, OverlayError> {
        let module = module()?;
        register_class(module);
        let ex_style = WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT;
        // SAFETY: a window of the class above, whose procedure lives as long
        // as the program.
        let created = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS,
                w!("hootkey hints"),
                WS_POPUP,
                m.origin.x as i32,
                m.origin.y as i32,
                m.size_px.0 as i32,
                m.size_px.1 as i32,
                None,
                None,
                Some(module),
                None,
            )
        };
        let window = Self(created.map_err(os("CreateWindowExW"))?);
        window.set_non_rude();
        window.set_opaque()?;
        window.disable_transitions();
        Ok(window)
    }

    pub fn hwnd(&self) -> HWND {
        self.0
    }

    /// Without it, the shell may take the overlay for a full-screen app,
    /// which can turn on Do Not Disturb. Hints work without it, so a failure
    /// isn't worth stopping for.
    fn set_non_rude(&self) {
        let value = HANDLE(std::ptr::without_provenance_mut(1));
        // SAFETY: our own window; the value is only a number.
        let _ = unsafe { SetPropW(self.0, NON_RUDE, Some(value)) };
    }

    /// A layered window stays invisible until its attributes are set.
    fn set_opaque(&self) -> Result<(), OverlayError> {
        // SAFETY: our own layered window.
        unsafe { SetLayeredWindowAttributes(self.0, COLORREF(0), 255, LWA_ALPHA) }
            .map_err(os("SetLayeredWindowAttributes"))
    }

    /// No fade when a suspended overlay is shown.
    fn disable_transitions(&self) {
        let off = BOOL(1);
        let (value, size) = ((&raw const off).cast(), size_of_val(&off) as u32);
        // SAFETY: a BOOL of the size passed, which outlives the call.
        let _ =
            unsafe { DwmSetWindowAttribute(self.0, DWMWA_TRANSITIONS_FORCEDISABLED, value, size) };
    }

    /// Shows the window without taking the focus, or hides it.
    pub fn set_shown(&self, shown: bool) {
        let command = if shown { SW_SHOWNOACTIVATE } else { SW_HIDE };
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.0, command) };
    }

    /// Puts the window back on top, without taking the focus, if something
    /// is over a part of it: a taskbar goes above it when it gets the focus, and
    /// a menu or popup when it opens (D-023). Looking takes microseconds. A
    /// raise takes about a millisecond, and the frame on its way to the
    /// screen then comes 6–10 ms later.
    pub fn raise_if_covered(&self) {
        if self.is_covered() {
            self.raise();
        }
    }

    fn raise(&self) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        // SAFETY: our own window.
        let _ = unsafe { SetWindowPos(self.0, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }

    fn is_covered(&self) -> bool {
        rect_of(self.0).is_some_and(|own| {
            windows_above(self.0).any(|w| {
                is_visible(w) && rect_of(w).is_some_and(|r| overlap(&own, &r)) && !is_cloaked(w)
            })
        })
    }
}

/// The windows above `window`, from the nearest up.
fn windows_above(window: HWND) -> impl Iterator<Item = HWND> {
    // SAFETY: plain query, which fails at the topmost window, or if the
    // window is gone.
    let above = |w: &HWND| unsafe { GetWindow(*w, GW_HWNDPREV) }.ok();
    successors(above(&window), above).take(MAX_ABOVE)
}

fn is_visible(window: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindowVisible(window) }.as_bool()
}

/// Hidden by the compositor: on another virtual desktop, or a suspended app.
fn is_cloaked(window: HWND) -> bool {
    let mut value = 0u32;
    let (out, size) = ((&raw mut value).cast(), size_of_val(&value) as u32);
    // SAFETY: a u32 out-value of the size passed.
    let ok = unsafe { DwmGetWindowAttribute(window, DWMWA_CLOAKED, out, size) };
    ok.is_ok() && value != 0
}

fn rect_of(window: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: a valid out-pointer; it fails if the window is gone.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    Some(rect)
}

fn overlap(a: &RECT, b: &RECT) -> bool {
    a.left.max(b.left) < a.right.min(b.right) && a.top.max(b.top) < a.bottom.min(b.bottom)
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: our own window, on the thread that made it: a `Window` is
        // not `Send`.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

pub fn thread_id() -> u32 {
    // SAFETY: plain query.
    unsafe { GetCurrentThreadId() }
}

fn post(tid: u32, msg: u32) -> Result<(), String> {
    // SAFETY: a message without pointers; it fails if the thread is gone.
    unsafe { PostThreadMessageW(tid, msg, WPARAM(0), LPARAM(0)) }
        .map_err(|e| format!("PostThreadMessageW: {e}"))
}

/// Has that thread's [`message_loop`] look at its commands; an error if it
/// can't be told, such as when it has gone.
pub fn wake(tid: u32) -> Result<(), String> {
    post(tid, WM_APP_COMMANDS)
}

/// Ends that thread's [`message_loop`].
pub fn quit(tid: u32) {
    let _ = post(tid, WM_QUIT);
}

/// This thread's message loop, until [`quit`]. `on_wake` runs for each
/// [`wake`].
pub fn message_loop(mut on_wake: impl FnMut()) {
    let mut msg = MSG::default();
    // SAFETY: a valid out-pointer.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        if msg.hwnd.is_invalid() && msg.message == WM_APP_COMMANDS {
            on_wake();
            continue;
        }
        // SAFETY: the message GetMessageW just gave.
        let _ = unsafe { TranslateMessage(&msg) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&msg) };
    }
}

/// The foreground window's rectangle and class.
pub fn foreground() -> Option<(RECT, String)> {
    // SAFETY: plain query.
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }
    let rect = rect_of(window)?;
    let mut class = [0u16; 64];
    // SAFETY: the buffer outlives the call.
    let n = unsafe { GetClassNameW(window, &mut class) };
    Some((rect, wide(&class[..n.max(0) as usize])))
}

/// The monitor's effective DPI, or 96 if Windows won't say.
pub fn dpi(monitor: HMONITOR) -> u32 {
    let (mut x, mut y) = (96, 96);
    // SAFETY: valid out-pointers.
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x
}

/// Makes the process per-monitor DPI aware (v2), for a program without the
/// manifest that says so. Call it before anything else in this module.
pub fn set_dpi_aware() {
    // SAFETY: plain call, which fails if the awareness is already set.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

#[cfg(test)]
mod tests {
    use hootkey_core::{GlobalPoint, MonitorId};

    use super::*;

    /// Never shown.
    fn window() -> Window {
        Window::new(&Monitor {
            id: MonitorId(1),
            name: "test".into(),
            size_px: (100, 100),
            scale: 1.0,
            origin: GlobalPoint::new(0.0, 0.0),
            px_per_global: 1.0,
            primary: true,
        })
        .unwrap()
    }

    fn is_above(a: &Window, b: &Window) -> bool {
        windows_above(b.0).any(|w| w == a.0)
    }

    #[test]
    fn a_raised_window_is_above_a_newer_one() {
        let (older, newer) = (window(), window());
        assert!(is_above(&newer, &older));
        older.raise();
        assert!(is_above(&older, &newer));
        assert!(!is_above(&newer, &older));
    }

    #[test]
    fn only_windows_that_share_pixels_overlap() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let monitor = rect(0, 0, 2560, 1440);
        assert!(overlap(&monitor, &rect(0, 1392, 2560, 1440)));
        assert!(overlap(&rect(100, 100, 200, 200), &monitor));
        // The taskbars of the monitors next to it.
        assert!(!overlap(&monitor, &rect(-2560, 1392, 0, 1440)));
        assert!(!overlap(&monitor, &rect(2560, 1392, 5120, 1440)));
        // An empty window.
        assert!(!overlap(&monitor, &rect(50, 50, 50, 50)));
    }
}
