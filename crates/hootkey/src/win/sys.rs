// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's own Win32 calls, behind safe functions.

#![allow(
    unsafe_code,
    reason = "the app window, its message loop and a few Win32 calls"
)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_INFORMATION_CLASS,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel, TokenUIAccess,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Diagnostics::Debug::Beep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
    UnregisterPowerSettingNotification,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSRegisterSessionNotification, WTSSessionInfoEx, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::SystemServices::GUID_POWER_SAVING_STATUS;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, OpenProcessToken,
    SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CWPSTRUCT, CallNextHookEx, ChangeWindowMessageFilterEx, CreateWindowExW,
    DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, EVENT_SYSTEM_FOREGROUND,
    FindWindowW, GetMessageW, HHOOK, KillTimer, MSG, MSGFLT_ALLOW, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSMICON, SW_SHOWNORMAL, SetTimer, SetWindowsHookExW, TranslateMessage,
    WH_CALLWNDPROC, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_DISPLAYCHANGE,
    WM_DPICHANGED, WM_ENDSESSION, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_TIMER,
    WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP, WTS_SESSION_LOCK,
    WTS_SESSION_UNLOCK,
};
use windows::core::{HSTRING, Owned, PCWSTR, PWSTR, h, w};

/// Posted when hook events or tray commands are waiting.
const WM_APP_WAKE: u32 = WM_APP + 1;
/// Sent by `hootkey quit`.
const WM_APP_QUIT: u32 = WM_APP + 2;
/// Posted by the watchdog: answer when you get to it.
const WM_APP_BEAT: u32 = WM_APP + 3;
/// Sent by `hootkey stall`, with the `stall` feature.
#[cfg(feature = "stall")]
const WM_APP_STALL: u32 = WM_APP + 4;
/// Sent by `hootkey lose-device`, with the `device-loss` feature.
#[cfg(feature = "device-loss")]
const WM_APP_LOSE_DEVICE: u32 = WM_APP + 5;
const CLASS: PCWSTR = w!("HootkeyApp");

/// What the app window is told. [`super::on_message`] handles it.
#[derive(Clone, Copy, Debug)]
pub enum Message {
    /// Hook events or tray commands are waiting.
    Wake,
    /// From `hootkey quit`.
    Quit,
    /// The watchdog asks the main thread to answer ([`super::watched`]).
    Beat,
    /// From `hootkey stall`, with the `stall` feature: hold the main thread.
    #[cfg(feature = "stall")]
    Stall,
    /// From `hootkey lose-device`, with the `device-loss` feature: lose the
    /// overlays' GPU devices.
    #[cfg(feature = "device-loss")]
    LoseDevice,
    Timer(usize),
    /// The displays or their scale changed.
    Displays,
    /// Windows asked to end the session, and whether it does.
    EndSession(bool),
    /// Battery saver turned on or off, after [`AppWindow::watch_battery_saver`].
    /// The first comes right after it, with the state then.
    BatterySaver(bool),
    /// Light or dark mode changed.
    Colours,
    /// The session locked (true) or unlocked, after
    /// [`AppWindow::watch_session`].
    Locked(bool),
    /// The computer is going to sleep (true), or woke: `PBT_APMSUSPEND`,
    /// then `PBT_APMRESUMEAUTOMATIC` or `PBT_APMRESUMESUSPEND`. Windows
    /// gives about 2 s after the first before it sleeps.
    Asleep(bool),
}

/// Battery saver's state, if `lparam` of a `PBT_POWERSETTINGCHANGE` is
/// about it.
///
/// # Safety
///
/// `lparam` must be the `POWERBROADCAST_SETTING` of a
/// `PBT_POWERSETTINGCHANGE`, valid for this call.
unsafe fn battery_saver(lparam: LPARAM) -> Option<bool> {
    let setting = lparam.0 as *const POWERBROADCAST_SETTING;
    // SAFETY: as the caller promises.
    let header = unsafe { setting.as_ref() }?;
    if header.PowerSetting != GUID_POWER_SAVING_STATUS || header.DataLength < 4 {
        return None;
    }
    // SAFETY: the setting is valid for this call, as the caller promises, with
    // `DataLength` bytes from `Data` on, at least 4 here. The pointer comes
    // from `setting`, as one from `header` may reach only `Data`'s declared
    // byte. It may not be aligned for a u32.
    let on = unsafe { (&raw const (*setting).Data).cast::<u32>().read_unaligned() };
    Some(on != 0)
}

/// Whether a `WM_SETTINGCHANGE` is about light and dark mode.
///
/// # Safety
///
/// `lparam` must be a `WM_SETTINGCHANGE`'s: null, or a string valid for this
/// call.
unsafe fn colours_changed(lparam: LPARAM) -> bool {
    let area = PCWSTR(lparam.0 as *const u16);
    // SAFETY: as the caller promises; null is checked first.
    !area.is_null()
        && unsafe { area.as_wide() }
            .iter()
            .copied()
            .eq("ImmersiveColorSet".encode_utf16())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let message = match msg {
        WM_APP_WAKE => Message::Wake,
        WM_APP_QUIT => Message::Quit,
        WM_APP_BEAT => Message::Beat,
        #[cfg(feature = "stall")]
        WM_APP_STALL => Message::Stall,
        #[cfg(feature = "device-loss")]
        WM_APP_LOSE_DEVICE => Message::LoseDevice,
        WM_TIMER => Message::Timer(wparam.0),
        WM_DISPLAYCHANGE | WM_DPICHANGED => Message::Displays,
        WM_ENDSESSION => Message::EndSession(wparam.0 != 0),
        WM_WTSSESSION_CHANGE if wparam.0 == WTS_SESSION_LOCK as usize => Message::Locked(true),
        WM_WTSSESSION_CHANGE if wparam.0 == WTS_SESSION_UNLOCK as usize => Message::Locked(false),
        // SAFETY: for this message, lparam is null or a string valid for the
        // call.
        WM_SETTINGCHANGE if unsafe { colours_changed(lparam) } => Message::Colours,
        WM_POWERBROADCAST if wparam.0 == PBT_APMSUSPEND as usize => Message::Asleep(true),
        WM_POWERBROADCAST
            if wparam.0 == PBT_APMRESUMEAUTOMATIC as usize
                || wparam.0 == PBT_APMRESUMESUSPEND as usize =>
        {
            Message::Asleep(false)
        }
        WM_POWERBROADCAST if wparam.0 == PBT_POWERSETTINGCHANGE as usize => {
            // SAFETY: for this message and event, lparam is a
            // POWERBROADCAST_SETTING valid for the call.
            match unsafe { battery_saver(lparam) } {
                Some(on) => Message::BatterySaver(on),
                // SAFETY: the default handling.
                None => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        // SAFETY: everything else gets the default handling.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    };
    super::on_message(AppWindow(hwnd.0 as isize), message);
    // A power broadcast handled returns TRUE.
    LRESULT(isize::from(msg == WM_POWERBROADCAST))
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

    fn handle(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    fn hwnd(self) -> Option<HWND> {
        Some(self.handle())
    }

    fn post(self, msg: u32) -> Result<(), String> {
        // SAFETY: a message without pointers.
        unsafe { PostMessageW(self.hwnd(), msg, WPARAM(0), LPARAM(0)) }.map_err(|e| e.to_string())
    }

    /// Posts a [`Message::Wake`].
    pub fn wake(self) {
        let _ = self.post(WM_APP_WAKE);
    }

    /// Posts a [`Message::Quit`]. Windows refuses it from a process at a
    /// lower integrity level, unless that Hootkey let it through with
    /// [`AppWindow::let_quit_through`].
    pub fn quit(self) -> Result<(), String> {
        self.post(WM_APP_QUIT)
    }

    /// Posts a [`Message::Beat`].
    pub fn beat(self) {
        let _ = self.post(WM_APP_BEAT);
    }

    /// Posts a [`Message::Stall`], as [`AppWindow::quit`] posts its message.
    #[cfg(feature = "stall")]
    pub fn stall(self) -> Result<(), String> {
        self.post(WM_APP_STALL)
    }

    /// Posts a [`Message::LoseDevice`], as [`AppWindow::quit`] posts its
    /// message.
    #[cfg(feature = "device-loss")]
    pub fn lose_device(self) -> Result<(), String> {
        self.post(WM_APP_LOSE_DEVICE)
    }

    /// Lets `hootkey quit` through from a lower integrity level (UIPI), for
    /// a Hootkey that runs above medium: with `uiAccess` (D-048), or as
    /// administrator. The test features' messages too, in a build with them.
    pub fn let_quit_through(self) -> Result<(), String> {
        #[cfg(feature = "device-loss")]
        let_through(self.0, WM_APP_LOSE_DEVICE)?;
        #[cfg(feature = "stall")]
        let_through(self.0, WM_APP_STALL)?;
        let_through(self.0, WM_APP_QUIT)
    }

    /// Has [`Message::Locked`] sent when the session locks or unlocks,
    /// until the watch is dropped.
    pub fn watch_session(self) -> Result<SessionWatch, String> {
        // SAFETY: plain call; this window lives until the message loop
        // ends, after the watch is dropped.
        unsafe { WTSRegisterSessionNotification(self.handle(), NOTIFY_FOR_THIS_SESSION) }
            .map_err(|e| e.to_string())?;
        Ok(SessionWatch(self))
    }

    /// Sends [`Message::Timer`] every `ms` from now on, starting over if the
    /// timer already runs.
    pub fn set_timer(self, id: usize, ms: u32) {
        let _ = self.try_set_timer(id, ms);
    }

    /// [`AppWindow::set_timer`], or why Windows refused it: for work that
    /// only its timer moves on.
    pub fn try_set_timer(self, id: usize, ms: u32) -> Result<(), String> {
        // SAFETY: a timer without a callback.
        if unsafe { SetTimer(self.hwnd(), id, ms, None) } == 0 {
            return Err(windows::core::Error::from_thread().to_string());
        }
        Ok(())
    }

    pub fn kill_timer(self, id: usize) {
        // SAFETY: plain call; it fails if there is no such timer.
        let _ = unsafe { KillTimer(self.hwnd(), id) };
    }

    /// Has [`Message::BatterySaver`] sent when battery saver turns on or
    /// off, until the watch is dropped. An event, so nothing is polled.
    pub fn watch_battery_saver(self) -> Result<PowerWatch, String> {
        let window = HANDLE(self.0 as *mut _);
        // SAFETY: this window lives until the message loop ends, after the
        // watch is dropped.
        let handle = unsafe {
            RegisterPowerSettingNotification(
                window,
                &GUID_POWER_SAVING_STATUS,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
        }
        .map_err(|e| e.to_string())?;
        Ok(PowerWatch(handle))
    }
}

/// A power setting's notifications, until dropped.
#[derive(Debug)]
pub struct PowerWatch(HPOWERNOTIFY);

impl Drop for PowerWatch {
    fn drop(&mut self) {
        // SAFETY: the handle registered, which nothing else unregisters.
        let _ = unsafe { UnregisterPowerSettingNotification(self.0) };
    }
}

/// The session's lock and unlock notifications, until dropped.
#[derive(Debug)]
pub struct SessionWatch(AppWindow);

impl Drop for SessionWatch {
    fn drop(&mut self) {
        // SAFETY: plain call, for the window registered.
        let _ = unsafe { WTSUnRegisterSessionNotification(self.0.handle()) };
    }
}

/// Whether this session is locked now, as Windows says: `None` if it can't
/// say, such as before Remote Desktop Services has started at sign-in.
/// [`AppWindow::watch_session`] reports changes; this is for the state
/// before it, or without it.
pub fn session_locked() -> Option<bool> {
    let mut buffer = PWSTR::null();
    let mut bytes = 0_u32;
    // SAFETY: valid out-pointers. On success the buffer is Windows' own,
    // freed below.
    unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &raw mut buffer,
            &raw mut bytes,
        )
    }
    .ok()?;
    let info = buffer.0.cast::<WTSINFOEXW>();
    let whole = bytes as usize >= size_of::<WTSINFOEXW>();
    // SAFETY: the buffer holds a WTSINFOEXW of `bytes` bytes, checked
    // first, and level 1 is the union's arm when `Level` says 1. Only the
    // flags are read, never the user's or domain's names.
    let flags =
        unsafe { (whole && (*info).Level == 1).then(|| (*info).Data.WTSInfoExLevel1.SessionFlags) };
    // SAFETY: the buffer WTSQuerySessionInformationW allocated, freed once.
    unsafe { WTSFreeMemory(buffer.0.cast()) };
    lock_state(flags?)
}

/// `WTSINFOEX_LEVEL1_W`'s `SessionFlags` as locked or not. Windows 7 had
/// the two the wrong way round; Hootkey's manifest asks for 10 or later.
fn lock_state(flags: i32) -> Option<bool> {
    match u32::try_from(flags).ok()? {
        WTS_SESSIONSTATE_LOCK => Some(true),
        WTS_SESSIONSTATE_UNLOCK => Some(false),
        _ => None,
    }
}

/// Lets `msg` reach `window`, one of this process's, from processes at a
/// lower integrity level (UIPI). Only for a Hootkey above medium.
pub fn let_through(window: isize, msg: u32) -> Result<(), String> {
    let window = HWND(window as *mut _);
    // SAFETY: plain call; it fails for a window that is gone or another
    // process's.
    unsafe { ChangeWindowMessageFilterEx(window, msg, MSGFLT_ALLOW, None) }
        .map_err(|e| e.to_string())
}

/// Medium integrity, as `SECURITY_MANDATORY_MEDIUM_RID`: what Hootkey's
/// default build runs at.
const MEDIUM: u32 = 0x2000;

/// What this process's token says about UIPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    /// The integrity level, as its RID: 0x2000 medium, 0x3000 high.
    pub integrity: u32,
    /// Started with `uiAccess`: signed, trusted and from Program Files.
    pub ui_access: bool,
}

impl Token {
    /// Above medium, so Windows filters what medium processes send it.
    pub fn above_medium(self) -> bool {
        self.integrity > MEDIUM
    }

    pub fn integrity_name(self) -> &'static str {
        match self.integrity {
            0x1000 => "low",
            MEDIUM => "medium",
            0x2100 => "medium plus",
            0x3000 => "high",
            0x4000 => "system",
            _ => "other",
        }
    }
}

/// A token's information of `class`, in a buffer aligned for any of its
/// structures.
fn token_info(token: &Owned<HANDLE>, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>, String> {
    let mut len = 0_u32;
    // SAFETY: asks for the size only, which it writes to `len`.
    let _ = unsafe { GetTokenInformation(**token, class, None, 0, &raw mut len) };
    let mut buf = vec![0_u64; (len as usize).div_ceil(8).max(1)];
    // Exactly the size asked for: fixed-size classes fail with any other.
    let size = len;
    // SAFETY: the buffer holds at least `size` bytes and outlives the call.
    unsafe {
        GetTokenInformation(
            **token,
            class,
            Some(buf.as_mut_ptr().cast()),
            size,
            &raw mut len,
        )
    }
    .map_err(|e| e.to_string())?;
    Ok(buf)
}

/// This process's integrity level and whether it has `uiAccess`.
pub fn token() -> Result<Token, String> {
    let mut handle = HANDLE::default();
    // SAFETY: this process's pseudo-handle, which needs no closing, and a
    // valid out-pointer.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut handle) }
        .map_err(|e| e.to_string())?;
    // SAFETY: the token just opened, which nothing else closes.
    let token = unsafe { Owned::new(handle) };
    let label = token_info(&token, TokenIntegrityLevel)?;
    // SAFETY: the buffer holds a TOKEN_MANDATORY_LABEL and the SID it
    // points to, and outlives these reads. An integrity SID has at least
    // one sub-authority, the level's RID, as its last.
    let integrity = unsafe {
        let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        *GetSidSubAuthority(sid, u32::from(count.saturating_sub(1)))
    };
    let ui_access = token_info(&token, TokenUIAccess)?;
    Ok(Token {
        integrity,
        // A DWORD, in the buffer's first 4 bytes.
        ui_access: ui_access[0] as u32 != 0,
    })
}

/// The side of the taskbar's small icons in pixels, at the taskbar's
/// scale: 16 at 100%, 24 at 150%. The taskbar can be on a monitor with
/// another scale than the one Windows started with, so it asks the taskbar.
pub fn tray_icon_side() -> u32 {
    // SAFETY: a plain query.
    let dpi = match unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) } {
        // SAFETY: a plain query; a window that is gone gives 0.
        Ok(taskbar) => unsafe { GetDpiForWindow(taskbar) },
        Err(_) => 0,
    };
    let dpi = if dpi == 0 {
        // SAFETY: a plain query.
        unsafe { GetDpiForSystem() }
    } else {
        dpi
    };
    // SAFETY: a plain query.
    let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
    u32::try_from(side).ok().filter(|&s| s > 0).unwrap_or(16)
}

/// A short tone, `hz` for `ms`, on a thread of its own: `Beep` waits for
/// it to end. Calibration's sounds (M4).
pub fn beep(hz: u32, ms: u32) {
    let spawned = std::thread::Builder::new()
        .name("hootkey-beep".into())
        .spawn(move || {
            // SAFETY: a plain call with two numbers; it blocks this thread.
            let _ = unsafe { Beep(hz, ms) };
        });
    if let Err(e) = spawned {
        tracing::debug!("no beep: {e}");
    }
}

/// Whether the taskbar is light, from Windows' colour setting. Dark if the
/// setting isn't there, as the taskbar is by default.
pub fn light_taskbar() -> bool {
    let mut value = 0_u32;
    let mut size = 4_u32;
    // SAFETY: `value` and `size` outlive the call, and `size` is
    // `value`'s size in bytes.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut size),
        )
    };
    read.is_ok() && value != 0
}

/// Since the last key or mouse input in this session.
pub fn input_idle() -> Duration {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: a valid out-pointer with its size set.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return Duration::ZERO;
    }
    // SAFETY: plain query. Both wrap after 49.7 days, together.
    let now = unsafe { GetTickCount() };
    Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime)))
}

/// Runs this thread below normal priority, so that the screen's work never
/// holds up an app's.
pub fn lower_this_threads_priority() {
    // SAFETY: the pseudo-handle of this thread, which needs no closing.
    if let Err(e) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) } {
        tracing::warn!("can't lower the vision thread's priority: {e}");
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
    let mutex = match created {
        Ok(mutex) => mutex,
        // Another Hootkey made it, one this process may not open, such as
        // one run as administrator: that one runs. Not seen: the `uiAccess`
        // build's opens from medium as "already exists" (D-048).
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => return None,
        Err(_) => return Some(None),
    };
    // SAFETY: plain query, right after the call that set it.
    let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: the handle just made, which nothing else closes.
    let mutex = unsafe { Owned::new(mutex) };
    (!taken).then_some(Some(Instance { _mutex: mutex }))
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
    use super::*;

    /// Tests run at medium, or at high on a CI runner that is an
    /// administrator, and never with `uiAccess`.
    #[test]
    fn this_process_token_reads() {
        let token = token().unwrap();
        assert!(
            matches!(token.integrity_name(), "medium" | "high"),
            "{token:?}"
        );
        assert_eq!(token.above_medium(), token.integrity_name() == "high");
        assert!(!token.ui_access);
    }

    #[test]
    fn session_flags_read_as_locked_unlocked_or_unknown() {
        assert_eq!(lock_state(0), Some(true));
        assert_eq!(lock_state(1), Some(false));
        // WTS_SESSIONSTATE_UNKNOWN is 0xFFFFFFFF.
        assert_eq!(lock_state(-1), None);
        assert_eq!(lock_state(2), None);
    }

    /// A `POWERBROADCAST_SETTING` as Windows sends battery saver's: its value
    /// is a u32, longer than the one byte `Data` is declared with.
    #[repr(C)]
    struct Setting {
        about: windows::core::GUID,
        len: u32,
        value: u32,
    }

    #[test]
    fn battery_saver_is_read_from_its_own_whole_setting_only() {
        let read = |about, len, value| {
            let setting = Setting { about, len, value };
            // SAFETY: laid out as the message's, and alive for the call.
            unsafe { battery_saver(LPARAM(&raw const setting as isize)) }
        };
        let ours = GUID_POWER_SAVING_STATUS;
        assert_eq!(read(ours, 4, 0), Some(false));
        assert_eq!(read(ours, 4, 1), Some(true));
        // Beyond the first byte, so all four are read.
        assert_eq!(read(ours, 4, 0x0100_0000), Some(true));
        assert_eq!(read(ours, 1, 1), None, "too short");
        assert_eq!(read(windows::core::GUID::zeroed(), 4, 1), None, "another");
        // SAFETY: null is checked.
        assert_eq!(unsafe { battery_saver(LPARAM(0)) }, None);
    }
}
