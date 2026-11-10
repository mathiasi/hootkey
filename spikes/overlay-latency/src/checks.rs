// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike A's pass/fail checks beyond latency. Both candidates run them
//! through [`Overlays`]:
//!
//! - **click-through:** a click under the visible overlay reaches the window beneath
//! - **menus:** a classic Win32 menu, Notepad's menu and an Edge `<select>`
//!   stay open while the hints show and hide, and the foreground window stays
//! - **click accuracy:** where clicks sent three ways actually land, on every monitor
//!   (no overlay involved)
//!
//! Every check moves the mouse and clicks, so it needs the machine hands off.

use std::mem::ManuallyDrop;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Expanded, IUIAutomation, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, TreeScope_Descendants, UIA_CONTROLTYPE_ID,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_MenuItemControlTypeId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateMenu, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, EnumWindows, FindWindowW, GUI_INMENUMODE, GUITHREADINFO, GetClassNameW,
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetMenuItemRect, GetMessageW,
    GetSystemMetrics, GetWindowTextW, IsWindowVisible, LWA_ALPHA, MF_POPUP, MF_STRING, MSG,
    PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursorPos,
    GA_ROOT, GetAncestor, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetLayeredWindowAttributes, SetWindowPos, TranslateMessage, WINDOW_EX_STYLE, WindowFromPoint,
    WM_CLOSE, WM_DESTROY,
    WM_LBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::common::{Monitor, wide};
use crate::input;

/// A candidate's overlays, one per monitor, as the checks drive them.
pub trait Overlays {
    /// Draws the hints for `trigger` on every monitor and makes them visible.
    fn show(&mut self, trigger: u64) -> Result<(), String>;
    /// Takes the hints down again.
    fn hide(&mut self);
}

/// Dispatches this thread's messages for `ms` milliseconds.
pub fn pump(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    let mut msg = MSG::default();
    while Instant::now() < end {
        // SAFETY: a PeekMessage loop over this thread's own queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    // SAFETY: well-formed mouse INPUTs.
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
}

/// `SetCursorPos`, then a left click wherever the cursor is.
pub fn click_setcursorpos(x: i32, y: i32) {
    // SAFETY: plain call.
    let _ = unsafe { SetCursorPos(x, y) };
    send(&[
        mouse(MOUSEEVENTF_LEFTDOWN, 0, 0),
        mouse(MOUSEEVENTF_LEFTUP, 0, 0),
    ]);
}

/// One `SendInput`: an absolute move normalised to the whole virtual desktop,
/// then a left click.
pub fn click_virtualdesk(x: i32, y: i32) {
    // SAFETY: plain metric queries.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    // Windows maps n to floor(n * size / 65536); round up so that lands on the pixel.
    let norm = |p: i32, origin: i32, size: i32| {
        ((i64::from(p - origin) * 65536 + i64::from(size) - 1) / i64::from(size)) as i32
    };
    send(&[
        mouse(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            norm(x, vx, vw),
            norm(y, vy, vh),
        ),
        mouse(MOUSEEVENTF_LEFTDOWN, 0, 0),
        mouse(MOUSEEVENTF_LEFTUP, 0, 0),
    ]);
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    // SAFETY: valid out-pointer.
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer outlives the call.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    wide(&buf[..n.max(0) as usize])
}

// ---------------------------------------------------------------------------
// Target windows: record where left clicks land, in screen pixels.

/// (window, screen x, screen y) per WM_LBUTTONDOWN on a target window.
static CLICKS: Mutex<Vec<(isize, i32, i32)>> = Mutex::new(Vec::new());

unsafe extern "system" fn target_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_LBUTTONDOWN {
        let mut p = POINT {
            x: i32::from(lp.0 as u16 as i16),
            y: i32::from((lp.0 >> 16) as u16 as i16),
        };
        // SAFETY: our own window; valid out-pointer.
        let _ = unsafe { ClientToScreen(hwnd, &mut p) };
        if let Ok(mut c) = CLICKS.lock() {
            c.push((hwnd.0 as isize, p.x, p.y));
        }
        return LRESULT(0);
    }
    // SAFETY: forwarding unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

struct Target(HWND);

impl Target {
    /// A normal window (`overlay_like` false) or a topmost, faint, borderless
    /// one covering a whole monitor (`overlay_like` true).
    fn new(x: i32, y: i32, w: i32, h: i32, overlay_like: bool) -> Result<Self, String> {
        // SAFETY: registering a class and creating a window with valid arguments.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(target_proc),
                hInstance: module.into(),
                lpszClassName: w!("HootkeySpikeATarget"),
                ..Default::default()
            });
            let (ex, style) = if overlay_like {
                (
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                    WS_POPUP | WS_VISIBLE,
                )
            } else {
                (WINDOW_EX_STYLE(0), WS_OVERLAPPEDWINDOW | WS_VISIBLE)
            };
            let hwnd = CreateWindowExW(
                ex,
                w!("HootkeySpikeATarget"),
                w!("hootkey click target"),
                style,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(module.into()),
                None,
            )
            .map_err(|e| format!("target window: {e}"))?;
            if overlay_like {
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 60, LWA_ALPHA)
                    .map_err(|e| format!("target alpha: {e}"))?;
            }
            Ok(Self(hwnd))
        }
    }

    fn clicks(&self) -> Vec<(i32, i32)> {
        CLICKS.lock().map_or(Vec::new(), |c| {
            c.iter()
                .filter(|(h, ..)| *h == self.0.0 as isize)
                .map(|&(_, x, y)| (x, y))
                .collect()
        })
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        // SAFETY: our own window, on the thread that made it.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn clear_clicks() {
    if let Ok(mut c) = CLICKS.lock() {
        c.clear();
    }
}

// ---------------------------------------------------------------------------
// Click-through.

/// Shows the hints, clicks the middle of a normal window under them on
/// every monitor, and checks each click arrived there.
pub fn click_through(monitors: &[Monitor], ov: &mut dyn Overlays) -> Result<bool, String> {
    let targets: Vec<Target> = monitors
        .iter()
        .map(|m| Target::new(m.x + m.w / 2 - 200, m.y + m.h / 2 - 150, 400, 300, false))
        .collect::<Result<_, _>>()?;
    pump(500);
    ov.show(1)?;
    pump(400);
    let saved = cursor();
    println!("\n### Click-through\n");
    println!("| Monitor | Window at the click point | Clicks received | Result |");
    println!("| --- | --- | --- | --- |");
    let mut all = true;
    for (m, t) in monitors.iter().zip(&targets) {
        let (x, y) = (m.x + m.w / 2, m.y + m.h / 2);
        // SAFETY: plain query.
        let at = class_of(unsafe { WindowFromPoint(POINT { x, y }) });
        clear_clicks();
        click_setcursorpos(x, y);
        pump(250);
        let n = t.clicks().len();
        all &= n == 1;
        println!(
            "| {} | {at} | {n} | {} |",
            m.name,
            if n == 1 { "pass" } else { "FAIL" }
        );
    }
    ov.hide();
    pump(300);
    // SAFETY: plain call.
    let _ = unsafe { SetCursorPos(saved.x, saved.y) };
    Ok(all)
}

// ---------------------------------------------------------------------------
// Menus.

unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: ends this window's own thread loop.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // SAFETY: forwarding unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// A window with a classic Win32 menu bar, on a thread of its own so its
/// menu loop doesn't block ours. Returns the window, its menu and its thread.
fn spawn_menu_window(x: i32, y: i32) -> Result<(HWND, isize, u32), String> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        // SAFETY: creating a menu and a window with valid arguments, then this
        // thread's message loop.
        let made = unsafe {
            (|| -> windows::core::Result<(HWND, isize)> {
                let module = GetModuleHandleW(PCWSTR::null())?;
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(menu_proc),
                    hInstance: module.into(),
                    lpszClassName: w!("HootkeySpikeAMenu"),
                    ..Default::default()
                });
                let bar = CreateMenu()?;
                let file = CreatePopupMenu()?;
                AppendMenuW(file, MF_STRING, 1, w!("First item"))?;
                AppendMenuW(file, MF_STRING, 2, w!("Second item"))?;
                AppendMenuW(bar, MF_POPUP, file.0 as usize, w!("File"))?;
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("HootkeySpikeAMenu"),
                    w!("hootkey menu check"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    x,
                    y,
                    600,
                    400,
                    None,
                    Some(bar),
                    Some(module.into()),
                    None,
                )?;
                Ok((hwnd, bar.0 as isize))
            })()
        };
        match made {
            Ok((hwnd, bar)) => {
                // SAFETY: plain query.
                let tid = unsafe { GetCurrentThreadId() };
                let _ = tx.send(Ok((hwnd.0 as isize, bar, tid)));
                let mut msg = MSG::default();
                // SAFETY: this thread's message loop.
                unsafe {
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            Err(e) => drop(tx.send(Err(format!("menu window: {e}")))),
        }
    });
    let (hwnd, bar, tid) = rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "menu window thread died".to_string())??;
    Ok((HWND(hwnd as *mut _), bar, tid))
}

fn in_menu_mode(tid: u32) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: cbSize is set; valid out-pointer.
    unsafe { GetGUIThreadInfo(tid, &mut info) }.is_ok() && info.flags.contains(GUI_INMENUMODE)
}

fn uia() -> Result<IUIAutomation, String> {
    // SAFETY: COM init for this thread (repeat calls are harmless), then
    // creating the in-process UI Automation client.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("UI Automation: {e}"))
    }
}

fn variant_i4(n: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { lVal: n },
            }),
        },
    }
}

fn name_of(el: &IUIAutomationElement) -> String {
    // SAFETY: UI Automation call on a live element.
    unsafe { el.CurrentName() }.map_or(String::new(), |b| b.to_string())
}

/// The first descendant of `hwnd` of control type `ct` (and called `name`,
/// if given), retrying for up to `wait`: Chromium builds its accessibility
/// tree on first request.
fn find_element(
    ua: &IUIAutomation,
    hwnd: HWND,
    ct: UIA_CONTROLTYPE_ID,
    name: Option<&str>,
    wait: Duration,
) -> Result<IUIAutomationElement, String> {
    let start = Instant::now();
    // SAFETY: UI Automation calls on a valid HWND with a valid condition.
    unsafe {
        let cond = ua
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &variant_i4(ct.0))
            .map_err(|e| format!("condition: {e}"))?;
        loop {
            if let Ok(root) = ua.ElementFromHandle(hwnd)
                && let Ok(all) = root.FindAll(TreeScope_Descendants, &cond)
            {
                for i in 0..all.Length().unwrap_or(0) {
                    if let Ok(el) = all.GetElement(i)
                        && name.is_none_or(|n| name_of(&el) == n)
                    {
                        return Ok(el);
                    }
                }
            }
            if start.elapsed() > wait {
                return Err(format!(
                    "no element of control type {}{} found",
                    ct.0,
                    name.map_or(String::new(), |n| format!(" named \"{n}\""))
                ));
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
}

fn expand_pattern(el: &IUIAutomationElement) -> Option<IUIAutomationExpandCollapsePattern> {
    // SAFETY: UI Automation call on a live element.
    unsafe { el.GetCurrentPatternAs(UIA_ExpandCollapsePatternId) }.ok()
}

fn expanded(el: &IUIAutomationElement) -> bool {
    // SAFETY: UI Automation call on a live pattern.
    expand_pattern(el).is_some_and(|p| {
        unsafe { p.CurrentExpandCollapseState() }.is_ok_and(|s| s == ExpandCollapseState_Expanded)
    })
}

/// Puts `hwnd` on top of the normal windows without activating it, so a
/// click on one of its elements lands on it.
fn raise(hwnd: HWND) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    // SAFETY: z-order changes on a valid top-level window.
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
    }
}

/// Raises `owner`, clicks the middle of `el`, and if that didn't expand it,
/// expands it through UI Automation. Returns how it was opened.
fn open_element(owner: HWND, el: &IUIAutomationElement) -> Result<&'static str, String> {
    raise(owner);
    pump(300);
    // SAFETY: UI Automation call on a live element.
    let r = unsafe { el.CurrentBoundingRectangle() }.map_err(|e| format!("bounds: {e}"))?;
    let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    // SAFETY: plain queries.
    let under = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    if under != owner {
        eprintln!(
            "warning: the click point ({x}, {y}) is on a {} window, not the target",
            class_of(under)
        );
    }
    click_setcursorpos(x, y);
    pump(800);
    if expanded(el) {
        return Ok("click");
    }
    let p = expand_pattern(el).ok_or("no expand/collapse pattern")?;
    // SAFETY: UI Automation call on a live pattern.
    unsafe { p.Expand() }.map_err(|e| format!("Expand: {e}"))?;
    pump(800);
    Ok("UIA Expand")
}

/// Visible top-level windows whose title contains `needle`.
fn find_window_titled(needle: &str) -> Option<HWND> {
    struct Search<'a> {
        needle: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> windows::core::BOOL {
        // SAFETY: lp is the &mut Search passed below, alive for EnumWindows.
        let s = unsafe { &mut *(lp.0 as *mut Search) };
        let mut buf = [0u16; 256];
        // SAFETY: valid HWND from EnumWindows; the buffer outlives the call.
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        // SAFETY: plain query.
        if unsafe { IsWindowVisible(hwnd) }.as_bool()
            && wide(&buf[..n.max(0) as usize]).contains(s.needle)
        {
            s.found = Some(hwnd);
            return false.into();
        }
        true.into()
    }
    let mut s = Search {
        needle,
        found: None,
    };
    // SAFETY: the callback only uses `s` during the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut s as isize)) };
    s.found
}

fn wait_for_window(needle: &str, wait: Duration) -> Option<HWND> {
    let start = Instant::now();
    while start.elapsed() < wait {
        if let Some(h) = find_window_titled(needle) {
            return Some(h);
        }
        thread::sleep(Duration::from_millis(200));
    }
    None
}

/// One row of the menu table: open, check, show and hide the hints, check again.
fn menu_row(
    name: &str,
    ov: &mut dyn Overlays,
    trigger: u64,
    is_open: &dyn Fn() -> bool,
) -> Result<bool, String> {
    let open_before = is_open();
    // SAFETY: plain query.
    let fg = unsafe { GetForegroundWindow() };
    ov.show(trigger)?;
    pump(250);
    let open_shown = is_open();
    ov.hide();
    pump(300);
    let open_after = is_open();
    // SAFETY: plain query.
    let same_fg = unsafe { GetForegroundWindow() } == fg;
    let pass = open_before && open_shown && open_after && same_fg;
    let yn = |b: bool| if b { "yes" } else { "no" };
    println!(
        "| {name} | {} | {} | {} | {} | {} |",
        yn(open_before),
        yn(open_shown),
        yn(open_after),
        yn(same_fg),
        if !open_before {
            "not opened"
        } else if pass {
            "pass"
        } else {
            "FAIL"
        }
    );
    Ok(pass)
}

/// Where Edge lives, if installed.
fn edge_exe() -> Option<std::path::PathBuf> {
    [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ]
    .iter()
    .map(std::path::PathBuf::from)
    .find(|p| p.exists())
}

/// Opens a menu or dropdown in each target, then shows and hides the hints.
/// Notepad's menu is only used when `notepad` is true; it opens the menu of
/// the Notepad window that is already open, or a new one. The Edge check
/// runs a separate Edge with a throwaway profile on `select_page`.
pub fn menus(
    monitors: &[Monitor],
    ov: &mut dyn Overlays,
    notepad: bool,
    select_page: &Path,
) -> Result<bool, String> {
    let ua = uia()?;
    let saved = cursor();
    let m0 = monitors.first().ok_or("no monitor")?;
    let (cx, cy) = (m0.x + m0.w / 2, m0.y + m0.h / 2);
    println!("\n### Menus and dropdowns\n");
    println!("| Target | Open before | Open while shown | Open after hide | Same foreground | Result |");
    println!("| --- | --- | --- | --- | --- | --- |");
    let mut all = true;

    // 1. A classic Win32 menu.
    let (hwnd, bar, tid) = spawn_menu_window(cx - 300, cy - 200)?;
    pump(400);
    click_setcursorpos(cx, cy); // activate it
    pump(300);
    let mut r = RECT::default();
    // SAFETY: the menu window and its menu bar, alive until WM_CLOSE below.
    unsafe {
        GetMenuItemRect(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::HMENU(bar as *mut _),
            0,
            &mut r,
        )
    }
    .map_err(|e| format!("menu item rect: {e}"))?;
    click_setcursorpos((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    pump(400);
    all &= menu_row("Win32 menu (test window)", ov, 1, &|| in_menu_mode(tid))?;
    input::press(VK_ESCAPE);
    input::press(VK_ESCAPE);
    pump(200);
    // SAFETY: posting to the test window; its thread ends on WM_DESTROY.
    let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    pump(300);

    // 2. Notepad's menu bar (WinUI in current Notepad).
    if notepad {
        // SAFETY: plain query.
        let mut np = unsafe { FindWindowW(w!("Notepad"), PCWSTR::null()) }.ok();
        let mut launched: Option<Child> = None;
        if np.is_none() {
            launched = Command::new("notepad.exe").spawn().ok();
            let start = Instant::now();
            while np.is_none() && start.elapsed() < Duration::from_secs(10) {
                thread::sleep(Duration::from_millis(200));
                // SAFETY: plain query.
                np = unsafe { FindWindowW(w!("Notepad"), PCWSTR::null()) }.ok();
            }
        }
        match np {
            Some(np) => {
                let menu = find_element(
                    &ua,
                    np,
                    UIA_MenuItemControlTypeId,
                    None,
                    Duration::from_secs(5),
                )?;
                let how = open_element(np, &menu)?;
                let label = format!("Notepad menu \"{}\" (opened by {how})", name_of(&menu));
                all &= menu_row(&label, ov, 2, &|| expanded(&menu))?;
                input::press(VK_ESCAPE);
                pump(200);
                if launched.is_some() {
                    // SAFETY: the Notepad window this check opened.
                    let _ = unsafe { PostMessageW(Some(np), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
            }
            None => println!("| Notepad menu | – | – | – | – | no Notepad window |"),
        }
    }

    // 3. An Edge <select> dropdown, in a separate Edge with a throwaway profile.
    match edge_exe() {
        Some(edge) => {
            let profile = std::env::temp_dir().join("hootkey-spike-a-edge-inprivate");
            let page = std::fs::canonicalize(select_page)
                .map_err(|e| format!("{}: {e}", select_page.display()))?;
            let url = format!(
                "file:///{}",
                page.display()
                    .to_string()
                    .trim_start_matches(r"\\?\")
                    .replace('\\', "/")
            );
            // InPrivate, so the throwaway profile is never signed in or synced.
            let _child = Command::new(&edge)
                .arg(format!("--user-data-dir={}", profile.display()))
                .args([
                    "--inprivate",
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-sync",
                    &url,
                ])
                .spawn()
                .map_err(|e| format!("starting Edge: {e}"))?;
            let win = wait_for_window("hootkey select check", Duration::from_secs(20))
                .ok_or("the Edge window did not appear")?;
            pump(1500);
            let combo = find_element(
                &ua,
                win,
                UIA_ComboBoxControlTypeId,
                Some("hootkey dropdown"),
                Duration::from_secs(8),
            )?;
            let how = open_element(win, &combo)?;
            all &= menu_row(&format!("Edge `<select>` (opened by {how})"), ov, 3, &|| {
                expanded(&combo)
            })?;
            input::press(VK_ESCAPE);
            pump(200);
            // SAFETY: the Edge window this check opened; its profile is ours.
            let _ = unsafe { PostMessageW(Some(win), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        None => println!("| Edge `<select>` | – | – | – | – | Edge not found |"),
    }

    // SAFETY: plain call.
    let _ = unsafe { SetCursorPos(saved.x, saved.y) };
    Ok(all)
}

// ---------------------------------------------------------------------------
// Click accuracy.

/// 20 points per monitor, a 5 x 4 grid reaching into the corners.
fn grid(m: &Monitor) -> Vec<(i32, i32)> {
    let xs = [0.02, 0.26, 0.5, 0.74, 0.98];
    let ys = [0.03, 0.35, 0.65, 0.97];
    ys.iter()
        .flat_map(|fy| {
            xs.iter().map(move |fx| {
                (
                    m.x + (fx * f64::from(m.w - 1)).round() as i32,
                    m.y + (fy * f64::from(m.h - 1)).round() as i32,
                )
            })
        })
        .collect()
}

/// A named way of clicking at a screen point.
pub type ClickMethod<'a> = (&'a str, &'a mut dyn FnMut(i32, i32));

/// Clicks 20 points per monitor with each method and reports where they
/// landed. A click counts as a hit within 1 px, so inside a 3 x 3 px target.
pub fn click_accuracy(monitors: &[Monitor], methods: &mut [ClickMethod]) -> Result<bool, String> {
    let targets: Vec<Target> = monitors
        .iter()
        .map(|m| Target::new(m.x, m.y, m.w, m.h, true))
        .collect::<Result<_, _>>()?;
    pump(500);
    let saved = cursor();
    println!("\n### Click accuracy\n");
    println!("| Method | Monitor | Hits (of 20) | Max error | Worst click: wanted → landed |");
    println!("| --- | --- | --- | --- | --- |");
    let mut all = true;
    for (name, click) in methods.iter_mut() {
        for (m, t) in monitors.iter().zip(&targets) {
            let (mut hits, mut worst) = (0, (0, (0, 0), None));
            for (x, y) in grid(m) {
                clear_clicks();
                (*click)(x, y);
                pump(80);
                let landed = t.clicks().first().copied().or_else(|| {
                    // Landed on another monitor's target, or nowhere we watch.
                    CLICKS.lock().ok().and_then(|c| c.first().map(|&(_, x, y)| (x, y)))
                });
                let err = landed.map_or(i32::MAX, |(lx, ly)| (lx - x).abs().max((ly - y).abs()));
                if err <= 1 {
                    hits += 1;
                }
                if err > worst.0 {
                    worst = (err, (x, y), landed);
                }
            }
            all &= hits == 20;
            let max = if worst.0 == i32::MAX {
                "no click seen".to_string()
            } else {
                format!("{} px", worst.0)
            };
            let detail = if worst.0 == 0 {
                "–".to_string()
            } else {
                format!(
                    "({}, {}) → {}",
                    worst.1.0,
                    worst.1.1,
                    worst
                        .2
                        .map_or("nothing".to_string(), |(x, y)| format!("({x}, {y})"))
                )
            };
            println!("| {name} | {} | {hits} | {max} | {detail} |", m.name);
        }
    }
    drop(targets);
    pump(100);
    // SAFETY: plain call.
    let _ = unsafe { SetCursorPos(saved.x, saved.y) };
    Ok(all)
}
