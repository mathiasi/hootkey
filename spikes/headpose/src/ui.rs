// SPDX-License-Identifier: GPL-3.0-or-later
//! The spike's windows, on one thread: the dot to look at, a banner with
//! instructions, and the live preview. The preview's pixels live in this
//! process's memory only: they are drawn to the window and dropped with
//! the next frame, never saved.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateEllipticRgn, CreateFontW,
    CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_TOP, DT_WORDBREAK, DeleteObject, DrawTextW, Ellipse, EndPaint,
    EnumDisplayMonitors, FW_BOLD, FW_NORMAL, FillRect, GetMonitorInfoW, HBRUSH, HDC, HFONT,
    HGDIOBJ, HMONITOR, InvalidateRect, MONITORINFO, MONITORINFOEXW, PAINTSTRUCT, SRCCOPY,
    SelectObject, SetBkMode, SetTextColor, SetWindowRgn, StretchDIBits, TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, HWND_TOPMOST,
    MSG, PostThreadMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_DISPLAYCHANGE, WM_PAINT, WNDCLASSW,
    WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_SYSMENU,
    WS_VISIBLE,
};
use windows::core::{BOOL, PCWSTR, w};

const WM_APP_CMDS: u32 = WM_APP + 1;
pub const DOT: i32 = 44;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct MonitorInfo {
    /// Windows' display name, such as \\.\DISPLAY1.
    pub name: String,
    /// left, top, right, bottom in physical pixels of the virtual screen.
    pub rect: [i32; 4],
    pub primary: bool,
}

pub fn dpi_aware() {
    // SAFETY: once, before any window.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

unsafe extern "system" fn each(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
    // SAFETY: lp is the Vec passed below, alive for the enumeration.
    let v = unsafe { &mut *(lp.0 as *mut Vec<HMONITOR>) };
    v.push(h);
    BOOL(1)
}

/// The monitors, left to right by their place in Windows' arrangement.
pub fn monitors() -> Vec<MonitorInfo> {
    let mut hs: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `hs`.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut hs as isize)) };
    let mut out: Vec<MonitorInfo> = hs
        .into_iter()
        .filter_map(|h| {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            // SAFETY: a MONITORINFOEXW with its size set.
            let ok = unsafe { GetMonitorInfoW(h, &mut info.monitorInfo as *mut MONITORINFO) };
            if !ok.as_bool() {
                return None;
            }
            let r = info.monitorInfo.rcMonitor;
            let n = info.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
            Some(MonitorInfo {
                name: String::from_utf16_lossy(&info.szDevice[..n]),
                rect: [r.left, r.top, r.right, r.bottom],
                primary: info.monitorInfo.dwFlags & 1 != 0,
            })
        })
        .collect();
    out.sort_by_key(|m| (m.rect[0], m.rect[1]));
    out
}

/// One preview frame: BGR24, top-down, already mirrored and marked.
pub struct Preview {
    pub w: usize,
    pub h: usize,
    pub bgr: Vec<u8>,
    pub lines: Vec<String>,
}

pub enum Cmd {
    /// The dot's centre, in physical pixels of the virtual screen. Once it is
    /// painted, the window thread sends back the time DwmFlush returned (QPC
    /// µs), or what failed. When the panel lit isn't measured.
    Dot(i32, i32, Sender<Result<i64, String>>),
    HideDot,
    Banner {
        rect: [i32; 4],
        lines: Vec<String>,
    },
    HideBanner,
}

/// The newest preview not yet drawn; a newer one replaces it.
type Latest = Arc<Mutex<Option<Preview>>>;

#[derive(Default)]
struct State {
    dot: HWND,
    banner: HWND,
    preview: HWND,
    banner_lines: Vec<String>,
    frame: Option<Preview>,
    big: HFONT,
    small: HFONT,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    /// Whether the dot's last paint drew it; None until it paints.
    static PAINTED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Set when Windows tells the windows that the displays changed.
static DISPLAY_CHANGED: AtomicBool = AtomicBool::new(false);

/// Whether the displays changed since the windows started: a change that
/// was undone before the next look at the monitors still counts.
pub fn display_changed() -> bool {
    DISPLAY_CHANGED.load(Ordering::SeqCst)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DISPLAYCHANGE {
        DISPLAY_CHANGED.store(true, Ordering::SeqCst);
    }
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: our own window, painted between Begin and End.
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        STATE.with_borrow(|s| paint(s, hwnd, hdc));
        let _ = unsafe { EndPaint(hwnd, &ps) };
        return LRESULT(0);
    }
    // SAFETY: everything else goes on unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn client(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: our own window.
    let _ = unsafe { GetClientRect(hwnd, &mut r) };
    r
}

fn paint(s: &State, hwnd: HWND, hdc: HDC) {
    let r = client(hwnd);
    // SAFETY: GDI calls on this paint's DC; brushes are deleted after.
    unsafe {
        if hwnd == s.dot {
            // present_dot reads whether each step drew.
            let red = CreateSolidBrush(COLORREF(0x0000_20E0));
            let filled = !hdc.is_invalid() && !red.is_invalid() && FillRect(hdc, &r, red) != 0;
            if !red.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(red.0));
            }
            let white = CreateSolidBrush(COLORREF(0x00FF_FFFF));
            let mut centre = false;
            if filled && !white.is_invalid() {
                let old = SelectObject(hdc, HGDIOBJ(white.0));
                let c = DOT / 2;
                centre = Ellipse(hdc, c - 5, c - 5, c + 5, c + 5).as_bool();
                SelectObject(hdc, old);
            }
            if !white.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(white.0));
            }
            PAINTED.set(Some(filled && centre));
        } else if hwnd == s.banner {
            let bg = CreateSolidBrush(COLORREF(0x0030_2020));
            FillRect(hdc, &r, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00FF_FFFF));
            let old = SelectObject(hdc, HGDIOBJ(s.big.0));
            let mut y = 24;
            for line in &s.banner_lines {
                let mut t = wide(line);
                let mut lr = RECT {
                    left: 24,
                    top: y,
                    right: r.right - 24,
                    bottom: y + 60,
                };
                DrawTextW(
                    hdc,
                    &mut t,
                    &mut lr,
                    DT_CENTER | DT_TOP | DT_WORDBREAK | DT_NOPREFIX,
                );
                y += 60;
            }
            SelectObject(hdc, old);
        } else if hwnd == s.preview {
            let Some(f) = &s.frame else {
                let bg = CreateSolidBrush(COLORREF(0));
                FillRect(hdc, &r, bg);
                let _ = DeleteObject(HGDIOBJ(bg.0));
                return;
            };
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: f.w as i32,
                    biHeight: -(f.h as i32),
                    biPlanes: 1,
                    biBitCount: 24,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            StretchDIBits(
                hdc,
                0,
                0,
                r.right,
                r.bottom,
                0,
                0,
                f.w as i32,
                f.h as i32,
                Some(f.bgr.as_ptr().cast()),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x0000_FFFF));
            let old = SelectObject(hdc, HGDIOBJ(s.small.0));
            for (i, line) in f.lines.iter().enumerate() {
                let mut t = wide(line);
                let mut lr = RECT {
                    left: 8,
                    top: 6 + 20 * i as i32,
                    right: r.right,
                    bottom: 26 + 20 * i as i32,
                };
                DrawTextW(hdc, &mut t, &mut lr, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
            }
            SelectObject(hdc, old);
        }
    }
}

pub struct Ui {
    tx: Sender<Cmd>,
    latest: Latest,
    thread: u32,
}

impl Ui {
    /// Starts the window thread. The preview window opens only if asked.
    /// An error if a window couldn't be made.
    pub fn start(preview: bool) -> Result<Ui, String> {
        let (tx, rx) = channel();
        let (id_tx, id_rx) = channel();
        let latest: Latest = Arc::new(Mutex::new(None));
        let l = latest.clone();
        std::thread::spawn(move || ui_thread(rx, l, preview, id_tx));
        let thread = id_rx
            .recv()
            .map_err(|_| "the window thread ended before it started".to_string())??;
        Ok(Ui { tx, latest, thread })
    }

    fn wake(&self) {
        // SAFETY: a plain message to our own thread's queue.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_APP_CMDS, WPARAM(0), LPARAM(0)) };
    }

    pub fn send(&self, c: Cmd) {
        if self.tx.send(c).is_ok() {
            self.wake();
        }
    }

    /// Hands a frame to the preview, dropping any older one not yet drawn.
    pub fn preview(&self, p: Preview) {
        if let Ok(mut g) = self.latest.lock() {
            *g = Some(p);
        }
        self.wake();
    }

    /// Shows the dot, and gives the time DwmFlush returned after it was
    /// painted (QPC µs). When the panel lit isn't measured. An error if the
    /// paint or a call failed, or the window thread didn't answer within
    /// `timeout`.
    pub fn show_dot(&self, x: i32, y: i32, timeout: Duration) -> Result<i64, String> {
        let (atx, arx) = channel();
        self.send(Cmd::Dot(x, y, atx));
        match arx.recv_timeout(timeout) {
            Ok(r) => r.map_err(|e| format!("the dot at {x}, {y} wasn't shown: {e}")),
            Err(_) => Err(format!(
                "the dot at {x}, {y} wasn't shown within {} ms",
                timeout.as_millis()
            )),
        }
    }
}

fn font(height: i32, weight: i32) -> HFONT {
    // SAFETY: a plain font; it lives as long as the thread.
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            Default::default(),
            Default::default(),
            Default::default(),
            0,
            w!("Segoe UI"),
        )
    }
}

fn ui_thread(rx: Receiver<Cmd>, latest: Latest, preview: bool, id_tx: Sender<Result<u32, String>>) {
    if let Err(e) = ui_thread_inner(&rx, &latest, preview, &id_tx) {
        let _ = id_tx.send(Err(e));
    }
}

fn ui_thread_inner(
    rx: &Receiver<Cmd>,
    latest: &Latest,
    preview: bool,
    id_tx: &Sender<Result<u32, String>>,
) -> Result<(), String> {
    // SAFETY: Win32 calls on this thread's own windows.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).map_err(|e| format!("module: {e}"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: module.into(),
            lpszClassName: w!("HeadposeSpike"),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let dot = CreateWindowExW(
            ex,
            w!("HeadposeSpike"),
            w!("dot"),
            WS_POPUP,
            0,
            0,
            DOT,
            DOT,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| format!("dot window: {e}"))?;
        let rgn = CreateEllipticRgn(0, 0, DOT + 1, DOT + 1);
        SetWindowRgn(dot, Some(rgn), false);
        let banner = CreateWindowExW(
            ex,
            w!("HeadposeSpike"),
            w!("banner"),
            WS_POPUP,
            0,
            0,
            1000,
            300,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| format!("banner window: {e}"))?;
        let pv = if preview {
            CreateWindowExW(
                Default::default(),
                w!("HeadposeSpike"),
                w!("headpose preview: in memory only, never saved"),
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                60,
                60,
                646,
                510,
                None,
                None,
                Some(module.into()),
                None,
            )
            .map_err(|e| format!("preview window: {e}"))?
        } else {
            HWND::default()
        };
        STATE.with_borrow_mut(|s| {
            s.dot = dot;
            s.banner = banner;
            s.preview = pv;
            s.big = font(44, FW_BOLD.0 as i32);
            s.small = font(18, FW_NORMAL.0 as i32);
        });
        let _ = id_tx.send(Ok(GetCurrentThreadId()));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_APP_CMDS {
                while let Ok(c) = rx.try_recv() {
                    apply(c);
                }
                if let Some(p) = latest.lock().ok().and_then(|mut g| g.take()) {
                    show_preview(p);
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn show_preview(p: Preview) {
    let pv = STATE.with_borrow_mut(|s| {
        if !s.preview.is_invalid() {
            s.frame = Some(p);
        }
        s.preview
    });
    if !pv.is_invalid() {
        // SAFETY: our own window, on its thread; no borrow of STATE is held.
        let _ = unsafe { InvalidateRect(Some(pv), None, false) };
    }
}

fn apply(c: Cmd) {
    let flags = SWP_NOACTIVATE;
    // The handles are copied out and the borrow ends before any Win32 call:
    // some paint at once (UpdateWindow), and painting borrows STATE.
    let (dot, banner) = STATE.with_borrow(|s| (s.dot, s.banner));
    // SAFETY: our own windows, on their thread.
    unsafe {
        match c {
            Cmd::Dot(x, y, shown) => {
                let _ = shown.send(present_dot(dot, x, y));
            }
            Cmd::HideDot => {
                let _ = ShowWindow(dot, SW_HIDE);
            }
            Cmd::Banner { rect, lines } => {
                let n = lines.len() as i32;
                STATE.with_borrow_mut(|s| s.banner_lines = lines);
                let (w, h) = (1100, 60 * n + 48);
                let x = (rect[0] + rect[2]) / 2 - w / 2;
                let y = (rect[1] + rect[3]) / 2 - h / 2;
                let _ = SetWindowPos(banner, Some(HWND_TOPMOST), x, y, w, h, flags);
                let _ = ShowWindow(banner, SW_SHOWNOACTIVATE);
                let _ = InvalidateRect(Some(banner), None, true);
            }
            Cmd::HideBanner => {
                let _ = ShowWindow(banner, SW_HIDE);
            }
        }
    }
}

/// Moves and shows the dot, paints it now, and waits in DwmFlush for the
/// desktop's next composition. The time DwmFlush returned (QPC µs), or
/// what failed. Call with no borrow of STATE held.
fn present_dot(dot: HWND, x: i32, y: i32) -> Result<i64, String> {
    // SAFETY: our own window, on its thread.
    unsafe {
        SetWindowPos(
            dot,
            Some(HWND_TOPMOST),
            x - DOT / 2,
            y - DOT / 2,
            DOT,
            DOT,
            SWP_NOACTIVATE,
        )
        .map_err(|e| format!("SetWindowPos: {e}"))?;
        // Its result is whether the window was visible before, not an error.
        let _ = ShowWindow(dot, SW_SHOWNOACTIVATE);
        if !InvalidateRect(Some(dot), None, true).as_bool() {
            return Err("InvalidateRect failed".into());
        }
        // UpdateWindow sends WM_PAINT now, since the dot was just invalidated.
        PAINTED.set(None);
        if !UpdateWindow(dot).as_bool() {
            return Err("UpdateWindow failed".into());
        }
        match PAINTED.take() {
            Some(true) => {}
            Some(false) => return Err("the dot's paint failed".into()),
            None => return Err("the dot wasn't painted".into()),
        }
        DwmFlush().map_err(|e| format!("DwmFlush: {e}"))?;
    }
    Ok(crate::cycles::now_us())
}

/// A short beep, off this thread.
pub fn beep(freq: u32, ms: u32) {
    std::thread::spawn(move || {
        // SAFETY: a plain call; it blocks this helper thread only.
        let _ = unsafe { windows::Win32::System::Diagnostics::Debug::Beep(freq, ms) };
    });
}

/// Whether Esc is down now, wherever the focus is.
pub fn esc_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
    // SAFETY: a plain query.
    (unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } as u16 & 0x8000) != 0
}
