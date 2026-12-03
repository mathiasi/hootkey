// SPDX-License-Identifier: GPL-3.0-or-later
//! One window per monitor, on a thread of its own: topmost, click-through,
//! never activated, as Hootkey's overlay is. It draws the marker grid, and
//! green outlines where hints would go.
//!
//! It draws with `UpdateLayeredWindow` rather than DirectComposition: the
//! band is the window's, not its drawing's. To check that, it also makes
//! one small window with exactly Hootkey's overlay styles
//! (`WS_EX_NOREDIRECTIONBITMAP` included), which shows nothing, and the
//! log has the band of each.

use std::ffi::c_void;
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_TOPMOST, LWA_ALPHA, MSG,
    RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetLayeredWindowAttributes, SetPropW, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
    ULW_ALPHA, UpdateLayeredWindow, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::markers::{GREEN, MAGENTA, OFFSET, PITCH, SIZE};

const CLASS: PCWSTR = w!("UiaccessProbe.Overlay");
/// How often the thread looks for commands and expired outlines.
const TICK: Duration = Duration::from_millis(50);

pub enum Cmd {
    /// Outline these screen rectangles for this long.
    Outline(Vec<RECT>, Duration),
    Raise,
}

pub struct Overlay {
    tx: Sender<Cmd>,
    /// The marker windows, one per monitor, as numbers.
    pub windows: Vec<isize>,
    /// The window with Hootkey's overlay styles, if it could be made.
    pub hootkey_style: Option<isize>,
}

impl Overlay {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the default procedure for our own windows.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct Surface {
    hwnd: HWND,
    mem: HDC,
    bits: *mut u32,
    monitor: RECT,
}

impl Surface {
    fn w(&self) -> i32 {
        self.monitor.right - self.monitor.left
    }

    fn h(&self) -> i32 {
        self.monitor.bottom - self.monitor.top
    }

    fn px(&mut self) -> &mut [u32] {
        // SAFETY: the DIB section holds w × h pixels for as long as the
        // surface lives (it is never freed: the thread runs to the end).
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w() * self.h()) as usize) }
    }

    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, colour: u32) {
        let (w, h) = (self.w(), self.h());
        let (x0, y0, x1, y1) = (x0.max(0), y0.max(0), x1.min(w), y1.min(h));
        let px = self.px();
        for y in y0..y1 {
            for x in x0..x1 {
                px[(y * w + x) as usize] = colour;
            }
        }
    }

    fn draw(&mut self, outlines: &[RECT]) -> Result<(), String> {
        let (w, h) = (self.w(), self.h());
        self.px().fill(0);
        let mut y = OFFSET;
        while y < h {
            let mut x = OFFSET;
            while x < w {
                self.fill(x, y, x + SIZE, y + SIZE, MAGENTA);
                x += PITCH;
            }
            y += PITCH;
        }
        for r in outlines {
            let (l, t) = (r.left - self.monitor.left, r.top - self.monitor.top);
            let (rr, b) = (r.right - self.monitor.left, r.bottom - self.monitor.top);
            if rr <= 0 || b <= 0 || l >= w || t >= h {
                continue;
            }
            self.fill(l, t, rr, t + 2, GREEN);
            self.fill(l, b - 2, rr, b, GREEN);
            self.fill(l, t, l + 2, b, GREEN);
            self.fill(rr - 2, t, rr, b, GREEN);
        }
        let origin = POINT {
            x: self.monitor.left,
            y: self.monitor.top,
        };
        let size = SIZE { cx: w, cy: h };
        let zero = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: our window, and a memory DC holding a premultiplied
        // 32-bit DIB of the window's size.
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&origin),
                Some(&size),
                Some(self.mem),
                Some(&zero),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .map_err(|e| format!("UpdateLayeredWindow {:#x}", e.code().0))
    }
}

fn set_non_rude(hwnd: HWND) {
    // D-016: without it the shell may take a monitor-sized topmost window
    // for a full-screen app and turn on Do Not Disturb, which would hide
    // the very notifications this spike looks at.
    // SAFETY: our own window; the value is only a number.
    let _ = unsafe {
        SetPropW(
            hwnd,
            w!("NonRudeHWND"),
            Some(HANDLE(std::ptr::without_provenance_mut(1))),
        )
    };
}

fn raise(hwnd: HWND) {
    // SAFETY: plain call on our own window.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    };
}

fn create(ex: WINDOW_EX_STYLE, r: &RECT) -> Result<HWND, String> {
    // SAFETY: a window of our class, whose procedure lives as long as the
    // program.
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| format!("{:#x}", e.code().0))?;
        CreateWindowExW(
            ex,
            CLASS,
            w!("uiaccess spike"),
            WS_POPUP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(module.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW {:#x}", e.code().0))
}

fn surface(monitor: RECT) -> Result<Surface, String> {
    let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;
    let hwnd = create(ex, &monitor)?;
    set_non_rude(hwnd);
    let (w, h) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: a memory DC and a DIB selected into it, both kept for the
    // life of the thread.
    unsafe {
        let mem = CreateCompatibleDC(None);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| format!("CreateDIBSection {:#x}", e.code().0))?;
        SelectObject(mem, HGDIOBJ(dib.0));
        Ok(Surface {
            hwnd,
            mem,
            bits: bits.cast::<u32>(),
            monitor,
        })
    }
}

/// The small, empty window with Hootkey's overlay styles.
fn hootkey_style(monitor: &RECT) -> Result<HWND, String> {
    let ex = WS_EX_NOREDIRECTIONBITMAP
        | WS_EX_TOPMOST
        | WS_EX_TOOLWINDOW
        | WS_EX_NOACTIVATE
        | WS_EX_LAYERED
        | WS_EX_TRANSPARENT;
    let r = RECT {
        left: monitor.left,
        top: monitor.top,
        right: monitor.left + 64,
        bottom: monitor.top + 64,
    };
    let hwnd = create(ex, &r)?;
    set_non_rude(hwnd);
    // SAFETY: our window; as Hootkey's `set_opaque`.
    unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) }
        .map_err(|e| format!("SetLayeredWindowAttributes {:#x}", e.code().0))?;
    // SAFETY: plain call.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    raise(hwnd);
    Ok(hwnd)
}

/// The marker windows, the Hootkey-style window and any errors, as the
/// overlay thread reports them once its windows are shown.
type Ready = Result<(Vec<isize>, Option<isize>, Vec<String>), String>;

fn run(monitors: Vec<RECT>, rx: Receiver<Cmd>, ready: std::sync::mpsc::SyncSender<Ready>) {
    let class = WNDCLASSW {
        lpfnWndProc: Some(proc),
        // SAFETY: plain call.
        hInstance: unsafe { GetModuleHandleW(None) }.map(Into::into).unwrap_or_default(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    // SAFETY: the class and its strings outlive the call.
    unsafe { RegisterClassW(&class) };
    let mut surfaces = Vec::new();
    let mut errors = Vec::new();
    for m in &monitors {
        match surface(*m) {
            Ok(mut s) => {
                if let Err(e) = s.draw(&[]) {
                    errors.push(e);
                }
                // SAFETY: plain call.
                let _ = unsafe { ShowWindow(s.hwnd, SW_SHOWNOACTIVATE) };
                raise(s.hwnd);
                surfaces.push(s);
            }
            Err(e) => errors.push(e),
        }
    }
    let style = match monitors.first().map(hootkey_style) {
        Some(Ok(h)) => Some(h),
        Some(Err(e)) => {
            errors.push(e);
            None
        }
        None => None,
    };
    let _ = ready.send(Ok((
        surfaces.iter().map(|s| s.hwnd.0 as isize).collect(),
        style.map(|h| h.0 as isize),
        errors,
    )));

    // SAFETY: a thread timer, so the loop below wakes to read commands.
    unsafe { SetTimer(None, 0, TICK.as_millis() as u32, None) };
    let mut until: Option<Instant> = None;
    let mut msg = MSG::default();
    // SAFETY: the thread's own message loop.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // SAFETY: as above.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Outline(rects, how_long) => {
                    for s in &mut surfaces {
                        let _ = s.draw(&rects);
                    }
                    until = Some(Instant::now() + how_long);
                }
                Cmd::Raise => {
                    for s in &surfaces {
                        raise(s.hwnd);
                    }
                    if let Some(h) = style {
                        raise(h);
                    }
                }
            }
        }
        if until.is_some_and(|u| Instant::now() >= u) {
            until = None;
            for s in &mut surfaces {
                let _ = s.draw(&[]);
            }
        }
    }
}

/// Starts the overlay thread and waits until its windows are shown.
pub fn start(monitors: Vec<RECT>) -> Result<(Overlay, Vec<String>), String> {
    let (tx, rx) = channel();
    let (ready_tx, ready) = sync_channel(1);
    thread::Builder::new()
        .name("overlay".into())
        .spawn(move || run(monitors, rx, ready_tx))
        .map_err(|e| e.to_string())?;
    let (windows, hootkey_style, errors) = ready
        .recv_timeout(Duration::from_secs(10))
        .map_err(|e| e.to_string())??;
    Ok((
        Overlay {
            tx,
            windows,
            hootkey_style,
        },
        errors,
    ))
}
