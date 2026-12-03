// SPDX-License-Identifier: GPL-3.0-or-later
//! Every top-level window, as `FindWindowEx` lists them (which, unlike
//! `EnumWindows`, includes the shell's windows in higher bands), with the
//! band from the undocumented `GetWindowBand`.
//!
//! Executable names and classes only: never titles.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GWL_EXSTYLE, GetClassNameW, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOPMOST,
};
use windows::core::{BOOL, PCWSTR, PWSTR, s, w};

/// The bands Windows puts windows in (`ZBID_*`), for reading the log.
pub fn band_name(band: u32) -> &'static str {
    match band {
        0 => "default",
        1 => "desktop",
        2 => "uiaccess",
        3 => "immersive_ihm",
        4 => "immersive_notification",
        5 => "immersive_appchrome",
        6 => "immersive_mogo",
        7 => "immersive_edgy",
        8 => "immersive_inactivemobody",
        9 => "immersive_inactivedock",
        10 => "immersive_activemobody",
        11 => "immersive_activedock",
        12 => "immersive_background",
        13 => "immersive_search",
        14 => "genuine_windows",
        15 => "immersive_restricted",
        16 => "system_tools",
        17 => "lock",
        18 => "abovelock_ux",
        _ => "other",
    }
}

type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut u32) -> BOOL;

fn get_window_band() -> Option<GetWindowBandFn> {
    static F: OnceLock<Option<GetWindowBandFn>> = OnceLock::new();
    *F.get_or_init(|| {
        // SAFETY: user32 is loaded in every GUI process; the export, where
        // it exists, has this signature.
        unsafe {
            let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
            let f = GetProcAddress(user32, s!("GetWindowBand"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                GetWindowBandFn,
            >(f))
        }
    })
}

pub fn band(hwnd: HWND) -> Option<u32> {
    let f = get_window_band()?;
    let mut band = 0u32;
    // SAFETY: a window handle (a stale one only fails) and a place for the
    // answer.
    unsafe { f(hwnd, &mut band) }.as_bool().then_some(band)
}

pub fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: the buffer's length is passed with it.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: plain call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// The file name of a process's executable, such as `explorer.exe`.
pub fn exe_of_pid(pid: u32) -> String {
    // SAFETY: plain calls; the handle is closed below.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "?".into();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        if ok.is_err() {
            return "?".into();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().unwrap_or("?").to_string()
    }
}

pub fn cloaked(hwnd: HWND) -> bool {
    let mut v = 0u32;
    // SAFETY: a u32 for DWMWA_CLOAKED.
    let r = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut v).cast::<c_void>(), 4)
    };
    r.is_ok() && v != 0
}

/// DWM's frame bounds, or the window rectangle if DWM has none.
pub fn rect(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: a RECT for DWMWA_EXTENDED_FRAME_BOUNDS.
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut r).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() {
        // SAFETY: plain call.
        let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    }
    r
}

pub fn topmost(hwnd: HWND) -> bool {
    // SAFETY: plain call.
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    ex & WS_EX_TOPMOST.0 != 0
}

pub fn visible(hwnd: HWND) -> bool {
    // SAFETY: plain call.
    unsafe { IsWindowVisible(hwnd) }.as_bool()
}

#[derive(Clone, Debug)]
pub struct Win {
    pub hwnd: HWND,
    pub pid: u32,
    pub exe: String,
    pub class: String,
    pub band: Option<u32>,
    pub visible: bool,
    pub cloaked: bool,
    pub topmost: bool,
    pub rect: RECT,
    /// `EnumWindows` lists it too.
    pub in_enum: bool,
}

impl Win {
    pub fn width(&self) -> i32 {
        self.rect.right - self.rect.left
    }

    pub fn height(&self) -> i32 {
        self.rect.bottom - self.rect.top
    }

    /// Shown, not cloaked, with an area.
    pub fn seen(&self) -> bool {
        self.visible && !self.cloaked && self.width() > 0 && self.height() > 0
    }
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the set passed by `enum_set`, alive for the call.
    let set = unsafe { &mut *(lparam.0 as *mut HashSet<isize>) };
    set.insert(hwnd.0 as isize);
    BOOL(1)
}

/// The windows `EnumWindows` lists.
pub fn enum_set() -> HashSet<isize> {
    let mut set = HashSet::new();
    // SAFETY: the callback only touches the set, which outlives the call.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM((&raw mut set) as isize)) };
    set
}

/// Top-level window handles, topmost first, as `FindWindowEx` gives them.
pub fn handles() -> Vec<HWND> {
    let mut out = Vec::new();
    let mut after: Option<HWND> = None;
    loop {
        // SAFETY: plain call; a null result ends the list.
        let next = unsafe { FindWindowExW(None, after, PCWSTR::null(), PCWSTR::null()) };
        match next {
            Ok(h) if !h.is_invalid() => {
                out.push(h);
                after = Some(h);
            }
            _ => break,
        }
        if out.len() > 20_000 {
            break;
        }
    }
    out
}

/// Every top-level window with what the spike logs about it. Executable
/// names are cached by process ID across calls.
pub struct Desk {
    exes: HashMap<u32, String>,
}

impl Desk {
    pub fn new() -> Self {
        Self {
            exes: HashMap::new(),
        }
    }

    pub fn exe(&mut self, pid: u32) -> String {
        self.exes
            .entry(pid)
            .or_insert_with(|| exe_of_pid(pid))
            .clone()
    }

    pub fn window(&mut self, hwnd: HWND, enumerated: &HashSet<isize>) -> Win {
        let pid = pid_of(hwnd);
        Win {
            hwnd,
            pid,
            exe: self.exe(pid),
            class: class_of(hwnd),
            band: band(hwnd),
            visible: visible(hwnd),
            cloaked: cloaked(hwnd),
            topmost: topmost(hwnd),
            rect: rect(hwnd),
            in_enum: enumerated.contains(&(hwnd.0 as isize)),
        }
    }

    /// Only the shown, uncloaked ones are described in full.
    pub fn all_seen(&mut self) -> Vec<Win> {
        let enumerated = enum_set();
        handles()
            .into_iter()
            .filter(|&h| visible(h) && !cloaked(h))
            .map(|h| self.window(h, &enumerated))
            .filter(Win::seen)
            .collect()
    }
}

impl Default for Desk {
    fn default() -> Self {
        Self::new()
    }
}
