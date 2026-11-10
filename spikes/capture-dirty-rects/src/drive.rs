// SPDX-License-Identifier: GPL-3.0-or-later
//! Drives a scenario while the recorder runs, so runs don't depend on what a
//! person does. Browser scenarios open `scenarios/scenario.html` in Edge (app
//! mode, throwaway profile) on one monitor; the page animates itself.
//! `dragging` moves a window of our own across every monitor.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetWindowTextW,
    HWND_TOP, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, PostMessageW, RegisterClassW,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, TranslateMessage,
    WINDOW_EX_STYLE, WM_CLOSE, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::log::OutputInfo;

const EDGE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
const SETTLE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    Scrolling,
    Typing,
    Video,
    Blank,
    Dragging,
    /// Run by `switch::Switcher` from the recorder, not by `start`.
    DesktopSwitch,
}

impl Scenario {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "scrolling" => Self::Scrolling,
            "typing" => Self::Typing,
            "video" => Self::Video,
            "blank" => Self::Blank,
            "dragging" => Self::Dragging,
            "desktop-switch" => Self::DesktopSwitch,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Scrolling => "scrolling",
            Self::Typing => "typing",
            Self::Video => "video",
            Self::Blank => "blank",
            Self::Dragging => "dragging",
            Self::DesktopSwitch => "desktop-switch",
        }
    }
}

pub enum Running {
    Browser {
        child: Child,
        hwnd: HWND,
    },
    Dragging {
        stop: Arc<AtomicBool>,
        thread: JoinHandle<()>,
    },
}

/// Starts `scenario` and returns once it is on screen and settled, with the
/// window's desktop rect (physical px) when it stays in one place.
pub fn start(
    scenario: Scenario,
    target: &OutputInfo,
    outputs: &[OutputInfo],
    page: &Path,
) -> Result<(Running, Option<[i32; 4]>), String> {
    if scenario == Scenario::Dragging {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let span = span(outputs);
        let thread = thread::spawn(move || drag_window(&span, &flag));
        thread::sleep(SETTLE);
        return Ok((Running::Dragging { stop, thread }, None));
    }

    // 80% x 85% of the target monitor, centred.
    let (w, h) = (target.w * 4 / 5, target.h * 85 / 100);
    let (x, y) = (target.x + (target.w - w) / 2, target.y + (target.h - h) / 2);

    let page = std::path::absolute(page).map_err(|e| format!("{}: {e}", page.display()))?;
    if !page.exists() {
        return Err(format!("scenario page not found: {}", page.display()));
    }
    let url = format!(
        "file:///{}#{}",
        page.display().to_string().replace('\\', "/"),
        scenario.name()
    );
    let profile: PathBuf = std::env::temp_dir().join("hootkey-scenario-edge");
    let child = Command::new(EDGE)
        .arg(format!("--user-data-dir={}", profile.display()))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-background-networking",
            "--disable-component-update",
        ])
        .arg(format!("--app={url}"))
        .arg(format!("--window-position={x},{y}"))
        .arg(format!("--window-size={w},{h}"))
        .spawn()
        .map_err(|e| format!("starting Edge ({EDGE}): {e}"))?;

    let title = format!("hootkey-scenario-{}", scenario.name());
    let hwnd = find_window(&title, Duration::from_secs(20))
        .ok_or(format!("no window titled '{title}' appeared"))?;
    // Chromium positions in DIPs; set the exact physical rect ourselves.
    // SAFETY: hwnd is a live top-level window.
    unsafe { SetWindowPos(hwnd, Some(HWND_TOP), x, y, w, h, SWP_SHOWWINDOW) }
        .map_err(|e| format!("placing the scenario window: {e}"))?;
    thread::sleep(SETTLE);

    let mut r = RECT::default();
    // SAFETY: r is a RECT-sized out-buffer.
    let bounds = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast(),
            size_of::<RECT>() as u32,
        )
    };
    let rect = bounds
        .ok()
        .map(|()| [r.left, r.top, r.right, r.bottom])
        .unwrap_or([x, y, x + w, y + h]);
    Ok((Running::Browser { child, hwnd }, Some(rect)))
}

pub fn stop(running: Running) {
    match running {
        Running::Browser { mut child, hwnd } => {
            // SAFETY: posting to a window we found; harmless if it is already gone.
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            let _ = child.kill();
        }
        Running::Dragging { stop, thread } => {
            stop.store(true, Ordering::Release);
            let _ = thread.join();
        }
    }
}

struct Search {
    title: Vec<u16>,
    found: Option<HWND>,
}

unsafe extern "system" fn match_title(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Search passed to EnumWindows below, alive for the call.
    let search = unsafe { &mut *(lparam.0 as *mut Search) };
    let mut buf = [0u16; 256];
    // SAFETY: hwnd comes from EnumWindows; buf is a valid out-buffer.
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    // SAFETY: plain query on a window handle from EnumWindows.
    if buf[..len] == search.title[..] && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        search.found = Some(hwnd);
        return BOOL(0);
    }
    BOOL(1)
}

fn find_window(title: &str, timeout: Duration) -> Option<HWND> {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        let mut search = Search {
            title: title.encode_utf16().collect(),
            found: None,
        };
        // SAFETY: the callback only touches `search`, which outlives the call. EnumWindows
        // reports an error when the callback stops early, which is how a match ends it.
        let _ = unsafe { EnumWindows(Some(match_title), LPARAM(&raw mut search as isize)) };
        if search.found.is_some() {
            return search.found;
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

/// The horizontal extent of all monitors, and the lowest top / highest bottom
/// every monitor shares, so the window stays on screen the whole way.
struct Span {
    left: i32,
    right: i32,
    top: i32,
}

fn span(outputs: &[OutputInfo]) -> Span {
    Span {
        left: outputs.iter().map(|o| o.x).min().unwrap_or(0),
        right: outputs.iter().map(|o| o.x + o.w).max().unwrap_or(1920),
        top: outputs.iter().map(|o| o.y).max().unwrap_or(0),
    }
}

unsafe extern "system" fn probe_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwarding our own window's messages unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Moves an 900x600 window from the leftmost to the rightmost monitor and
/// back, one sweep every 6 s, until `stop` is set.
fn drag_window(span: &Span, stop: &AtomicBool) {
    const W: i32 = 900;
    const H: i32 = 600;
    // SAFETY: standard window-class registration and creation on this thread; the
    // window is destroyed on this thread before it returns.
    unsafe {
        let Ok(module) = GetModuleHandleW(PCWSTR::null()) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(probe_proc),
            hInstance: module.into(),
            lpszClassName: w!("HootkeyDragProbe"),
            hbrBackground: CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00F0_D8B0)),
            ..Default::default()
        };
        RegisterClassW(&class);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("HootkeyDragProbe"),
            w!("hootkey-scenario-dragging"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            span.left + 50,
            span.top + 200,
            W,
            H,
            None,
            None,
            Some(module.into()),
            None,
        ) else {
            return;
        };

        let start = Instant::now();
        let travel = f64::from(span.right - span.left - W - 100);
        let mut msg = MSG::default();
        while !stop.load(Ordering::Acquire) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Triangle wave: 3 s left to right, 3 s back.
            let phase = (start.elapsed().as_secs_f64() / 3.0) % 2.0;
            let f = if phase < 1.0 { phase } else { 2.0 - phase };
            let x = span.left + 50 + (travel * f) as i32;
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                span.top + 200,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            thread::sleep(Duration::from_millis(16));
        }
        let _ = DestroyWindow(hwnd);
    }
}
