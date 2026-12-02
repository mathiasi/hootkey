// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's own Win32 calls, behind safe functions.

#![allow(
    unsafe_code,
    reason = "the app window, its message loop and a few Win32 calls"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentThreadId, GetProcessTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CWPSTRUCT, CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    EVENT_SYSTEM_FOREGROUND, FindWindowW, GetMessageW, HHOOK, KillTimer, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, SW_SHOWNORMAL, SetTimer, SetWindowsHookExW, TranslateMessage,
    WH_CALLWNDPROC, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_ENDSESSION, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, Owned, PCWSTR, h, w};

/// Posted when hook events or tray commands are waiting.
const WM_APP_WAKE: u32 = WM_APP + 1;
/// Sent by `hootkey quit`.
const WM_APP_QUIT: u32 = WM_APP + 2;
const CLASS: PCWSTR = w!("HootkeyApp");

/// What the app window is told. [`super::on_message`] handles it.
#[derive(Clone, Copy, Debug)]
pub enum Message {
    /// Hook events or tray commands are waiting.
    Wake,
    /// From `hootkey quit`.
    Quit,
    Timer(usize),
    /// The displays or their scale changed.
    Displays,
    /// Windows asked to end the session, and whether it does.
    EndSession(bool),
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let message = match msg {
        WM_APP_WAKE => Message::Wake,
        WM_APP_QUIT => Message::Quit,
        WM_TIMER => Message::Timer(wparam.0),
        WM_DISPLAYCHANGE | WM_DPICHANGED => Message::Displays,
        WM_ENDSESSION => Message::EndSession(wparam.0 != 0),
        // SAFETY: everything else gets the default handling.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    };
    super::on_message(AppWindow(hwnd.0 as isize), message);
    LRESULT(0)
}

/// The app's hidden window, by its handle's value: plain data, so it is
/// `Send`. Calls on a window that is gone just fail.
#[derive(Clone, Copy, Debug)]
pub struct AppWindow(isize);

impl AppWindow {
    /// Before there is one.
    pub const NONE: Self = Self(0);

    /// Makes the window, on this thread. It is never shown; it is top-level
    /// so that it gets `WM_DISPLAYCHANGE`.
    pub fn create() -> Result<Self, String> {
        // SAFETY: plain query for this program's own module.
        let module = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        // SAFETY: the class and the strings it points to outlive the call.
        unsafe { RegisterClassW(&class) };
        // SAFETY: a window of the class above, whose procedure lives as long
        // as the program.
        let created = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                CLASS,
                w!("Hootkey"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module.into()),
                None,
            )
        };
        created
            .map(|h| Self(h.0 as isize))
            .map_err(|e| e.to_string())
    }

    /// The window of the Hootkey that is running, if one is.
    pub fn find() -> Option<Self> {
        // SAFETY: plain query.
        let found = unsafe { FindWindowW(CLASS, PCWSTR::null()) };
        found.ok().map(|h| Self(h.0 as isize))
    }

    fn hwnd(self) -> Option<HWND> {
        Some(HWND(self.0 as *mut _))
    }

    fn post(self, msg: u32) -> bool {
        // SAFETY: a message without pointers.
        unsafe { PostMessageW(self.hwnd(), msg, WPARAM(0), LPARAM(0)) }.is_ok()
    }

    /// Posts a [`Message::Wake`].
    pub fn wake(self) {
        self.post(WM_APP_WAKE);
    }

    /// Posts a [`Message::Quit`]. False if it couldn't.
    pub fn quit(self) -> bool {
        self.post(WM_APP_QUIT)
    }

    /// Sends [`Message::Timer`] every `ms` from now on, starting over if the
    /// timer already runs.
    pub fn set_timer(self, id: usize, ms: u32) {
        // SAFETY: a timer without a callback.
        unsafe { SetTimer(self.hwnd(), id, ms, None) };
    }

    pub fn kill_timer(self, id: usize) {
        // SAFETY: plain call; it fails if there is no such timer.
        let _ = unsafe { KillTimer(self.hwnd(), id) };
    }
}

/// What reached this thread's windows: for the idle cost, since another
/// app's events can wake this thread (docs/PLAN.md, M2 step 1).
#[derive(Debug, Default)]
pub struct Traffic {
    /// Messages from this thread's queue, by message.
    pub posted: HashMap<u32, u32>,
    /// Messages other threads sent to this thread's windows, by message.
    pub sent: HashMap<u32, u32>,
    /// Foreground changes from [`watch_foreground`].
    pub foreground: u32,
}

thread_local! {
    static TRAFFIC: RefCell<Traffic> = RefCell::new(Traffic::default());
}

fn note(f: impl FnOnce(&mut Traffic)) {
    TRAFFIC.with(|t| f(&mut t.borrow_mut()));
}

/// What reached this thread's windows since the last call.
pub fn take_traffic() -> Traffic {
    TRAFFIC.with(|t| std::mem::take(&mut *t.borrow_mut()))
}

unsafe extern "system" fn on_sent(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // wparam is nonzero when this thread sent it.
    if code >= 0 && wparam.0 == 0 {
        // SAFETY: for WH_CALLWNDPROC with code >= 0, lparam points at a
        // CWPSTRUCT that is valid for this call.
        let message = unsafe { &*(lparam.0 as *const CWPSTRUCT) }.message;
        note(|t| *t.sent.entry(message).or_default() += 1);
    }
    // SAFETY: passing the message on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Counts in [`Traffic`] what other threads send this thread's windows,
/// until it is dropped, on this thread.
pub fn watch_sent() -> Option<Owned<HHOOK>> {
    // SAFETY: plain query.
    let thread = unsafe { GetCurrentThreadId() };
    // SAFETY: a hook on this thread only, whose procedure is in this
    // program and lives as long as it.
    let hook = unsafe { SetWindowsHookExW(WH_CALLWNDPROC, Some(on_sent), None, thread) }.ok()?;
    // SAFETY: the hook just installed, which nothing else removes.
    Some(unsafe { Owned::new(hook) })
}

/// This thread's message loop, until [`end_message_loop`].
pub fn message_loop() {
    let mut msg = MSG::default();
    // SAFETY: a valid out-pointer.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        note(|t| *t.posted.entry(msg.message).or_default() += 1);
        // SAFETY: the message GetMessageW just gave.
        let _ = unsafe { TranslateMessage(&msg) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&msg) };
    }
}

/// Ends this thread's message loop.
pub fn end_message_loop() {
    // SAFETY: plain call.
    unsafe { PostQuitMessage(0) };
}

extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    note(|t| t.foreground += 1);
    super::on_foreground();
}

/// Has [`super::on_foreground`] run on this thread, through its message
/// loop, when another app comes to the front. Until it is dropped, on this
/// thread.
pub fn watch_foreground() -> Owned<HWINEVENTHOOK> {
    let event = EVENT_SYSTEM_FOREGROUND;
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    // SAFETY: the callback lives as long as the program.
    let hook = unsafe { SetWinEventHook(event, event, None, Some(on_foreground), 0, 0, flags) };
    // SAFETY: the hook just set, which nothing else removes. An invalid one
    // is left alone.
    unsafe { Owned::new(hook) }
}

/// Held while this is the only Hootkey running.
pub struct Instance {
    _mutex: Owned<HANDLE>,
}

/// `None` if another Hootkey is running in this session.
pub fn single_instance() -> Option<Option<Instance>> {
    // SAFETY: plain creation call.
    let created = unsafe { CreateMutexW(None, false, w!("Local\\Hootkey.SingleInstance")) };
    let Ok(mutex) = created else {
        return Some(None);
    };
    // SAFETY: plain query, right after the call that set it.
    let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: the handle just made, which nothing else closes.
    let mutex = unsafe { Owned::new(mutex) };
    (!taken).then_some(Some(Instance { _mutex: mutex }))
}

/// The executables this process was started under, nearest first, up to
/// `depth`: see [`crate::exits::started_under`].
pub fn started_under(depth: usize) -> Vec<String> {
    let all = processes();
    crate::exits::started_under(
        std::process::id(),
        depth,
        |pid| all.get(&pid).cloned(),
        process_started,
    )
}

/// Every process now: its parent's ID and its executable's name, by ID.
fn processes() -> HashMap<u32, (u32, String)> {
    let mut all = HashMap::new();
    // SAFETY: plain call.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return all;
    };
    // SAFETY: the handle just made, which nothing else closes.
    let snapshot = unsafe { Owned::new(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: the snapshot, and an entry whose size is set.
    let mut more = unsafe { Process32FirstW(*snapshot, &mut entry) }.is_ok();
    while more {
        let name = &entry.szExeFile;
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let exe = String::from_utf16_lossy(&name[..len]);
        all.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
        // SAFETY: as above.
        more = unsafe { Process32NextW(*snapshot, &mut entry) }.is_ok();
    }
    all
}

/// When a process started, in 100 ns steps, if this process may ask.
fn process_started(pid: u32) -> Option<u64> {
    // SAFETY: plain call.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: the handle just opened, which nothing else closes.
    let process = unsafe { Owned::new(process) };
    let mut created = FILETIME::default();
    let [mut exited, mut kernel, mut user] = [FILETIME::default(); 3];
    // SAFETY: an open process, and four valid out-pointers.
    unsafe { GetProcessTimes(*process, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Writes go to the terminal Hootkey was started from, if any: a release
/// build has no console of its own.
pub fn attach_console() {
    // SAFETY: plain query.
    let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if !stdout.is_ok_and(|h| !h.is_invalid()) {
        // SAFETY: plain call, which fails harmlessly without a parent console.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

/// True if the shell could open it.
fn shell_open(file: &HSTRING, parameters: Option<&HSTRING>) -> bool {
    let none = PCWSTR::null();
    let parameters = parameters.map_or(none, |p| PCWSTR(p.as_ptr()));
    // SAFETY: the strings outlive the call.
    let r = unsafe { ShellExecuteW(None, w!("open"), file, parameters, none, SW_SHOWNORMAL) };
    r.0 as isize > 32
}

/// Opens a file or folder the way Explorer would. A `.toml` file may have
/// no app for it, so a file falls back to Notepad.
pub fn open(path: &Path, is_file: bool) {
    let target = HSTRING::from(path.as_os_str());
    if !shell_open(&target, None) && is_file {
        shell_open(h!("notepad.exe"), Some(&target));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_test_was_started_under_something() {
        // cargo, or the shell that ran the test binary.
        let under = super::started_under(4);
        assert!(!under.is_empty());
        assert!(
            under
                .iter()
                .all(|exe| exe.to_ascii_lowercase().ends_with(".exe")),
            "{under:?}"
        );
    }
}
