// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows backends: the `WH_KEYBOARD_LL` hook around [`GrabState`],
//! keyboard layouts through `ToUnicodeEx`, and mouse input through enigo
//! (D-012).
//!
//! While the keyboard is grabbed, the hook's thread also holds a
//! `WH_MOUSE_LL` hook, which reports the user's button-downs and wheel
//! (D-064). Windows passes every mouse event through such a hook and waits
//! for it, moves too, so it is there only while hints can be up.
//!
//! A panic in either hook's callback ends there ([`catch_panic`]): the event
//! is passed on, and the keyboard is let go of.

#![allow(
    unsafe_code,
    reason = "the low-level keyboard hook and the keyboard layout queries"
)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use enigo::{Button, Coordinate, Direction, Enigo, Mouse, Settings};
use hootkey_core::{GlobalPoint, PhysicalKey, Timestamp};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::FILTERKEYS;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAP_VIRTUAL_KEY_TYPE, MAPVK_VK_TO_VSC_EX,
    MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, SendInput, ToUnicodeEx, VIRTUAL_KEY, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, FKF_FILTERKEYSON, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_UP, MSG,
    MSLLHOOKSTRUCT, PostThreadMessageW, SPI_GETFILTERKEYS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetWindowsHookExW, SystemParametersInfoW, TranslateMessage, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINDOWS_HOOK_ID, WM_APP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
    WM_QUIT, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};
use windows::core::{Owned, PCWSTR};

use crate::grab::{Decision, GrabState, RawKey};
use crate::scancode::{self, EXTENDED, ModifierKey};
use crate::{
    HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
};

/// Marks the keys we inject, so the hook lets them pass untouched.
const MASK_MARKER: usize = 0x484B_4D4B; // "HKMK"
/// Marks the clicks we inject, so the mouse hook never takes one for the
/// user's: one that comes after the next hotkey would end its hints.
const CLICK_MARKER: usize = 0x484B_434B; // "HKCK"
/// The key injected before a disguised Alt or Windows release. 0xE8 is an
/// unassigned virtual key (AutoHotkey's default); see [`WinKeyboard::set_mask_key`].
static MASK_VK: AtomicU16 = AtomicU16::new(0xE8);

type Waker = Arc<dyn Fn() + Send + Sync>;

/// Thread messages to the hook's thread: the mouse hook goes in when the
/// keyboard is grabbed, and comes out when it is released.
const MOUSE_ON: u32 = WM_APP + 1;
const MOUSE_OFF: u32 = WM_APP + 2;

/// A hook procedure, as `SetWindowsHookExW` takes it.
type HookProc = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

struct HookContext {
    state: GrabState,
    events: Sender<HookEvent>,
    waker: Option<Waker>,
}

/// Only one low-level hook per process; the callback reaches its state here.
/// Only the hook thread locks it while the hook runs, so it is uncontended.
static HOOK: Mutex<Option<HookContext>> = Mutex::new(None);

/// Whether each hook's callback has panicked, which is logged once.
static KEYBOARD_PANICKED: AtomicBool = AtomicBool::new(false);
static MOUSE_PANICKED: AtomicBool = AtomicBool::new(false);

/// The global keyboard hook. It runs on a thread of its own, which does
/// nothing but run the hook: Windows silently removes a low-level hook whose
/// callback is too slow.
pub struct WinKeyboard {
    grabbed: Arc<AtomicBool>,
    waker: Option<Waker>,
    thread: Option<(u32, JoinHandle<()>)>,
}

impl std::fmt::Debug for WinKeyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinKeyboard")
            .field("grabbed", &self.grabbed.load(Ordering::Acquire))
            .field("running", &self.thread.is_some())
            .finish()
    }
}

impl Default for WinKeyboard {
    fn default() -> Self {
        Self::new()
    }
}

impl WinKeyboard {
    pub fn new() -> Self {
        Self {
            grabbed: Arc::new(AtomicBool::new(false)),
            waker: None,
            thread: None,
        }
    }

    /// The virtual key injected before the hotkey's own Alt or Windows key is
    /// released, so the focused app doesn't show its menu access keys (or
    /// Start doesn't open).
    pub fn set_mask_key(vk: u16) {
        MASK_VK.store(vk, Ordering::Relaxed);
    }

    /// `waker` runs on the hook thread after each event is sent, for example
    /// to post a message that wakes a Win32 message loop. It must be quick.
    pub fn with_waker(waker: impl Fn() + Send + Sync + 'static) -> Self {
        let mut keyboard = Self::new();
        keyboard.waker = Some(Arc::new(waker));
        keyboard
    }

    /// Whether the keyboard is grabbed now.
    pub fn is_grabbed(&self) -> bool {
        self.grabbed.load(Ordering::Acquire)
    }

    /// For another thread to end the grab, as the app's watchdog does when
    /// the main thread stops answering (D-073). Take it after
    /// [`KeyboardGrab::start`], so that it can reach the hook's thread.
    pub fn grab_release(&self) -> GrabRelease {
        GrabRelease {
            grabbed: self.grabbed.clone(),
            hook: self.thread.as_ref().map(|(tid, _)| *tid),
        }
    }
}

/// Ends a [`WinKeyboard`]'s grab from any thread, as `set_grabbed(false)`
/// does: the hook lets keys through again, and its thread takes the mouse
/// hook out. A key whose key-down was swallowed still has its key-up
/// swallowed, as after any release.
///
/// Drop it with the keyboard: once the hook's thread has ended, another
/// thread may get its id.
#[derive(Clone, Debug)]
pub struct GrabRelease {
    grabbed: Arc<AtomicBool>,
    /// The hook's thread, if it was started.
    hook: Option<u32>,
}

impl GrabRelease {
    pub fn is_grabbed(&self) -> bool {
        self.grabbed.load(Ordering::Acquire)
    }

    pub fn release(&self) {
        self.grabbed.store(false, Ordering::Release);
        if let Some(tid) = self.hook {
            post(tid, MOUSE_OFF);
        }
    }
}

impl KeyboardGrab for WinKeyboard {
    fn start(&mut self, hotkey: Hotkey, events: Sender<HookEvent>) -> Result<(), InputError> {
        let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
        if self.thread.is_some() || hook.is_some() {
            return Err(InputError::AlreadyStarted);
        }
        *hook = Some(HookContext {
            state: GrabState::new(hotkey, self.grabbed.clone()),
            events,
            waker: self.waker.clone(),
        });
        drop(hook);

        let (ready_tx, ready_rx) = channel();
        let spawned = thread::Builder::new()
            .name("hootkey-keys".into())
            .spawn(move || {
                // Removed when the loop, which keeps it running, ends.
                let _hook = match install_hook(WH_KEYBOARD_LL, hook_proc) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(thread_id()));
                message_loop();
            });
        let handle = match spawned {
            Ok(handle) => handle,
            Err(e) => {
                clear_hook();
                return Err(InputError::Os(format!("spawning the hook thread: {e}")));
            }
        };
        match ready_rx.recv() {
            Ok(Ok(tid)) => {
                self.thread = Some((tid, handle));
                Ok(())
            }
            Ok(Err(e)) => {
                clear_hook();
                Err(InputError::Os(format!("SetWindowsHookExW: {e}")))
            }
            Err(_) => {
                clear_hook();
                Err(InputError::Os("the hook thread died".into()))
            }
        }
    }

    fn set_grabbed(&self, grabbed: bool) {
        self.grabbed.store(grabbed, Ordering::Release);
        if let Some((tid, _)) = &self.thread {
            post(*tid, if grabbed { MOUSE_ON } else { MOUSE_OFF });
        }
    }

    fn stop(&mut self) {
        if let Some((tid, handle)) = self.thread.take() {
            // The hooks go with it.
            post(tid, WM_QUIT);
            let _ = handle.join();
            // Only here: without a thread, `HOOK` is empty or another
            // instance's, as when `start` refused this one.
            clear_hook();
        }
        self.grabbed.store(false, Ordering::Release);
    }
}

impl Drop for WinKeyboard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn clear_hook() {
    *HOOK.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Whether the keyboard is grabbed now, as the hook sees it.
fn is_grabbed() -> bool {
    HOOK.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|ctx| ctx.state.is_grabbed())
}

/// Installs a low-level hook until it is dropped. It runs on this thread,
/// which has to run a message loop.
fn install_hook(id: WINDOWS_HOOK_ID, proc: HookProc) -> windows::core::Result<Owned<HHOOK>> {
    // SAFETY: plain query for this program's own module.
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.ok();
    let module = module.map(Into::into);
    // SAFETY: `proc` is a low-level hook procedure of the kind `id` names, in
    // this module.
    let hook = unsafe { SetWindowsHookExW(id, Some(proc), module, 0) }?;
    // SAFETY: the hook just installed, which nothing else removes.
    Ok(unsafe { Owned::new(hook) })
}

/// This thread's message loop, until `WM_QUIT`. At [`MOUSE_ON`] or
/// [`MOUSE_OFF`] the mouse hook is put in or taken out as the grab is now,
/// whichever came: a release's `MOUSE_OFF` can come after the next hotkey's
/// `MOUSE_ON`. Filter Keys' repeat is read at each grab too, after the
/// hotkey was handled, so it doesn't hold that up.
fn message_loop() {
    let mut mouse: Option<Owned<HHOOK>> = None;
    let mut msg = MSG::default();
    // SAFETY: a valid out-pointer.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        if matches!(msg.message, MOUSE_ON | MOUSE_OFF) {
            if msg.message == MOUSE_ON {
                follow_filter_keys();
            }
            if !is_grabbed() {
                mouse = None;
            } else if mouse.is_none() {
                // Without it, hints just aren't ended by the mouse.
                mouse = install_hook(WH_MOUSE_LL, mouse_proc).ok();
            }
            continue;
        }
        // SAFETY: the message GetMessageW just gave.
        let _ = unsafe { TranslateMessage(&msg) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&msg) };
    }
}

/// Tells the hook how slowly Filter Keys has held keys repeat now.
fn follow_filter_keys() {
    let mut keys = FILTERKEYS {
        cbSize: size_of::<FILTERKEYS>() as u32,
        ..FILTERKEYS::default()
    };
    // SAFETY: this action fills in a FILTERKEYS with its size set, which
    // `keys` is. Nothing is changed.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETFILTERKEYS,
            keys.cbSize,
            Some((&raw mut keys).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if read.is_err() {
        return;
    }
    let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(ctx) = hook.as_mut() {
        ctx.state.set_slowest_repeat(slowest_repeat(&keys));
    }
}

/// The longest Filter Keys waits between two key-downs of a held key. Zero
/// if it is off, when the keyboard's own settings count.
fn slowest_repeat(keys: &FILTERKEYS) -> Duration {
    if keys.dwFlags & FKF_FILTERKEYSON == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(u64::from(keys.iDelayMSec.max(keys.iRepeatMSec)))
}

fn thread_id() -> u32 {
    // SAFETY: plain query.
    unsafe { GetCurrentThreadId() }
}

/// Posts a message to that thread: [`WM_QUIT`] ends its message loop.
fn post(tid: u32, message: u32) {
    // SAFETY: plain call, which fails if the thread is gone.
    let _ = unsafe { PostThreadMessageW(tid, message, WPARAM(0), LPARAM(0)) };
}

/// A virtual key's scan code, or the other way round. 0 if there is none.
fn map_key(code: u32, how: MAP_VIRTUAL_KEY_TYPE, layout: Option<HKL>) -> u32 {
    // SAFETY: a pure lookup.
    unsafe { MapVirtualKeyExW(code, how, layout) }
}

/// Runs a hook callback's `body`, which says whether the event is swallowed.
/// A panic in it ends here: past the callback it would end the process. The
/// event is then passed on, the keyboard is let go of, and the first panic is
/// logged. The process's panic hook has run by then, each time: the app's
/// writes what panicked and where to disk, so a callback that panics at every
/// key slows them all.
fn catch_panic(hook: &str, panicked: &AtomicBool, body: impl FnOnce() -> bool) -> bool {
    // What the body was changing when it panicked is whole, if not up to
    // date: a channel, and the grab, which `after_panic` sets back.
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| {
        after_panic();
        if !panicked.swap(true, Ordering::Relaxed) {
            tracing::error!(
                hook,
                "caught a panic in a hook's callback; later ones of this hook aren't logged here"
            );
        }
        false
    })
}

/// After a panic in either callback: ends the grab, so that keys reach the
/// apps until the next hotkey, and asks for the mouse hook to come out. It
/// may be in, or a `MOUSE_ON` before this may be about to put it in. It gets
/// every move, so one that panicked at each would hold the mouse up.
///
/// Nothing is sent: an Alt or Windows release is disguised in one call, the
/// last thing the callback does. A panic comes before it, and the user's own
/// release goes on to the app.
fn after_panic() {
    // The panic has let go of the lock, and poisoned it.
    let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(ctx) = hook.as_mut() {
        ctx.state.let_go();
    }
    drop(hook);
    post(thread_id(), MOUSE_OFF);
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL with code >= 0, lparam points at a
        // KBDLLHOOKSTRUCT that is valid for this call.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if k.dwExtraInfo != MASK_MARKER && catch_panic("keyboard", &KEYBOARD_PANICKED, || handle(k))
        {
            return LRESULT(1);
        }
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// True if the event is swallowed.
fn handle(k: &KBDLLHOOKSTRUCT) -> bool {
    let at = Timestamp::now();
    let mut scan = k.scanCode & 0xFF;
    if scan == 0 {
        // Injected keys sent by virtual key alone carry no scan code.
        scan = map_key(k.vkCode, MAPVK_VK_TO_VSC_EX, None);
    } else if k.flags.contains(LLKHF_EXTENDED) {
        scan |= EXTENDED;
    }
    let down = !k.flags.contains(LLKHF_UP);

    let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(ctx) = hook.as_mut() else {
        return false;
    };
    let decision = ctx.state.on_key(RawKey { scan, down, at }, is_down);
    if let Decision::Swallow(Some(event)) = decision {
        if matches!(event, HookEvent::Hotkey { .. }) {
            // The hotkey grabbed the keyboard: the mouse hook goes in once
            // this returns. Asked before the engine hears of it, so that its
            // release, which takes the hook out, comes after.
            post(thread_id(), MOUSE_ON);
        }
        // A closed channel means nobody listens any more; the key is still ours.
        let _ = ctx.events.send(event);
        if let Some(wake) = &ctx.waker {
            wake();
        }
    }
    drop(hook);
    match decision {
        Decision::Pass => false,
        Decision::Swallow(_) => true,
        Decision::DisguiseRelease => {
            disguised_release(k);
            true
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_MOUSE_LL with code >= 0, lparam points to an
        // MSLLHOOKSTRUCT for the length of the call.
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if m.dwExtraInfo != CLICK_MARKER {
            catch_panic("mouse", &MOUSE_PANICKED, || {
                on_mouse(wparam.0 as u32, Timestamp::now());
                false
            });
        }
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Whether a low-level mouse message ends the hints: a button going down,
/// or the wheel. Moves and releases don't.
fn ends_hints(message: u32) -> bool {
    matches!(
        message,
        WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
    )
}

/// Reports the user's button-downs and wheel while the keyboard is
/// grabbed. Once it isn't, the mouse hook asks to come out, in case nothing
/// else did. `at` is when the event came, read before the grab is.
fn on_mouse(message: u32, at: Timestamp) {
    let hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(ctx) = hook.as_ref() else {
        return;
    };
    if !ctx.state.is_grabbed() {
        post(thread_id(), MOUSE_OFF);
        return;
    }
    if !ends_hints(message) {
        return;
    }
    // A closed channel means nobody listens any more.
    let _ = ctx.events.send(HookEvent::Mouse { at });
    if let Some(wake) = &ctx.waker {
        wake();
    }
}

/// Whether Windows itself sees a modifier as down. It also knows about the
/// ones released where the hook doesn't run, such as on the lock screen.
fn is_down(m: ModifierKey) -> bool {
    use ModifierKey::*;
    let vk = match m {
        LeftCtrl => VK_LCONTROL,
        RightCtrl => VK_RCONTROL,
        LeftShift => VK_LSHIFT,
        RightShift => VK_RSHIFT,
        LeftAlt => VK_LMENU,
        RightAlt => VK_RMENU,
        LeftMeta => VK_LWIN,
        RightMeta => VK_RWIN,
    };
    // SAFETY: a plain query. The top bit, which makes it negative, is "down".
    unsafe { GetAsyncKeyState(i32::from(vk.0)) < 0 }
}

/// The swallowed release `k` of an Alt or Windows key, sent again after a
/// press of the mask key. The focused app then sees a key between Alt (or
/// Windows) going down and up, and doesn't treat the release as "show the
/// menu access keys" (or "open Start"). `SendInput` keeps the order, and all
/// three run after the event being handled now.
fn disguised_release(k: &KBDLLHOOKSTRUCT) {
    let input = |vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MASK_MARKER,
            },
        },
    };
    let mask = MASK_VK.load(Ordering::Relaxed);
    let mut release = KEYEVENTF_KEYUP;
    if k.flags.contains(LLKHF_EXTENDED) {
        release |= KEYEVENTF_EXTENDEDKEY;
    }
    let inputs = [
        input(mask, 0, KEYBD_EVENT_FLAGS(0)),
        input(mask, 0, KEYEVENTF_KEYUP),
        input(k.vkCode as u16, k.scanCode as u16, release),
    ];
    // SAFETY: three well-formed keyboard INPUTs.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

/// A keyboard layout, read once (when the hotkey fires) and then used to
/// draw every label.
#[derive(Clone, Copy, Debug)]
pub struct WinLayout {
    hkl: HKL,
}

impl WinLayout {
    /// The layout of the foreground window's thread: what the user is typing with.
    pub fn foreground() -> Self {
        // SAFETY: plain query.
        let foreground = unsafe { GetForegroundWindow() };
        // SAFETY: plain query. Without a foreground window it gives thread 0,
        // which below means this thread.
        let tid = unsafe { GetWindowThreadProcessId(foreground, None) };
        // SAFETY: plain query.
        let hkl = unsafe { GetKeyboardLayout(tid) };
        Self { hkl }
    }
}

impl KeyboardLayout for WinLayout {
    fn refresh(&mut self) {
        *self = Self::foreground();
    }

    fn label(&self, key: PhysicalKey) -> Option<char> {
        let scan = scancode::from_physical(key)?;
        let vk = map_key(scan, MAPVK_VSC_TO_VK_EX, Some(self.hkl));
        if vk == 0 {
            return None;
        }
        let state = [0u8; 256];
        let mut buf = [0u16; 8];
        // SAFETY: a lookup with an all-up key state, into our buffer. Flag
        // 0x4 keeps it from changing the kernel's dead-key state.
        let n = unsafe { ToUnicodeEx(vk, scan & 0xFF, &state, &mut buf, 0x4, Some(self.hkl)) };
        // A dead key returns -1 with its spacing character in the buffer.
        let len = match n {
            -1 => 1,
            n if n > 0 => usize::try_from(n).ok()?.min(buf.len()),
            _ => return None,
        };
        char::decode_utf16(buf[..len].iter().copied())
            .next()?
            .ok()
            .filter(|c| !c.is_control())
    }
}

/// Mouse input through enigo (D-012). The process must be per-monitor DPI
/// aware (v2), so global points are physical pixels.
pub struct WinInjector {
    enigo: Enigo,
}

impl std::fmt::Debug for WinInjector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinInjector").finish_non_exhaustive()
    }
}

fn input_error<E: std::fmt::Display>(e: E) -> InputError {
    InputError::Os(e.to_string())
}

impl WinInjector {
    pub fn new() -> Result<Self, InputError> {
        let settings = Settings {
            windows_dw_extra_info: Some(CLICK_MARKER),
            ..Settings::default()
        };
        let enigo = Enigo::new(&settings).map_err(input_error)?;
        Ok(Self { enigo })
    }
}

impl InputInjector for WinInjector {
    fn cursor(&self) -> Result<GlobalPoint, InputError> {
        let (x, y) = self.enigo.location().map_err(input_error)?;
        Ok(GlobalPoint::new(f64::from(x), f64::from(y)))
    }

    fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError> {
        let (x, y) = (to.x.round() as i32, to.y.round() as i32);
        self.enigo
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(input_error)
    }

    fn click(&mut self, button: MouseButton, count: u8) -> Result<(), InputError> {
        let button = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        };
        for _ in 0..count {
            self.enigo
                .button(button, Direction::Click)
                .map_err(input_error)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::MutexGuard;
    use std::sync::mpsc::Receiver;

    use windows::Win32::UI::WindowsAndMessaging::{
        KBDLLHOOKSTRUCT_FLAGS, PM_REMOVE, PeekMessageW, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP,
        WM_XBUTTONUP,
    };

    use super::*;

    #[test]
    fn injected_function_keys_map_to_the_tables_scan_codes() {
        // Macro tools often send F13 to F24 by virtual key alone, with no
        // scan code: `handle` asks Windows for it, and it must be the
        // table's, or the hotkey wouldn't match.
        use PhysicalKey::*;
        let keys = [F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24];
        for (vk, key) in (0x7C..=0x87).zip(keys) {
            let scan = map_key(vk, MAPVK_VK_TO_VSC_EX, None);
            assert_eq!(scancode::to_physical(scan), key, "VK {vk:#x}");
        }
    }

    #[test]
    fn a_grab_release_ends_the_keyboards_grab() {
        let keyboard = WinKeyboard::new();
        let release = keyboard.grab_release();
        keyboard.set_grabbed(true);
        assert!(release.is_grabbed());
        release.release();
        assert!(!keyboard.is_grabbed());
        assert!(!release.is_grabbed());
    }

    #[test]
    fn filter_keys_slow_the_repeat_only_while_they_are_on() {
        let mut keys = FILTERKEYS {
            iDelayMSec: 5000,
            iRepeatMSec: 700,
            ..FILTERKEYS::default()
        };
        assert_eq!(slowest_repeat(&keys), Duration::ZERO);
        keys.dwFlags = FKF_FILTERKEYSON;
        assert_eq!(slowest_repeat(&keys), Duration::from_secs(5));
        keys.iRepeatMSec = 8000;
        assert_eq!(slowest_repeat(&keys), Duration::from_secs(8));
    }

    /// Held by each test that touches `HOOK`, which the whole process shares.
    static HOOK_TESTS: Mutex<()> = Mutex::new(());

    /// A `HOOK` of one test's own, with Space alone as the hotkey: without Alt
    /// or Windows in it, nothing is ever injected. No hook is installed. The
    /// tests call the callbacks themselves, with events of their own.
    struct TestHook {
        _alone: MutexGuard<'static, ()>,
        grabbed: Arc<AtomicBool>,
        /// While it is on, the waker panics, as code in a callback might.
        panics: Arc<AtomicBool>,
        reported: Receiver<HookEvent>,
    }

    impl TestHook {
        fn new() -> Self {
            let alone = HOOK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
            let grabbed = Arc::new(AtomicBool::new(false));
            let panics = Arc::new(AtomicBool::new(false));
            let hotkey = Hotkey {
                modifiers: hootkey_core::Modifiers::NONE,
                key: PhysicalKey::Space,
            };
            let (events, reported) = channel();
            let on = panics.clone();
            *HOOK.lock().unwrap() = Some(HookContext {
                state: GrabState::new(hotkey, grabbed.clone()),
                events,
                waker: Some(Arc::new(move || {
                    assert!(!on.load(Ordering::Relaxed), "forced by a test");
                })),
            });
            for flag in [&KEYBOARD_PANICKED, &MOUSE_PANICKED] {
                flag.store(false, Ordering::Relaxed);
            }
            // Gives this thread the message queue that the hook's has.
            asked_for_mouse();
            Self {
                _alone: alone,
                grabbed,
                panics,
                reported,
            }
        }

        fn is_grabbed(&self) -> bool {
            self.grabbed.load(Ordering::Acquire)
        }

        /// Which hooks' callbacks have panicked: the keyboard's, the mouse's.
        fn panicked(&self) -> (bool, bool) {
            let flag = |f: &AtomicBool| f.load(Ordering::Relaxed);
            (flag(&KEYBOARD_PANICKED), flag(&MOUSE_PANICKED))
        }

        /// What was reported since the last time, oldest first.
        fn reported(&self) -> Vec<HookEvent> {
            self.reported.try_iter().collect()
        }

        fn panics(&self, on: bool) {
            self.panics.store(on, Ordering::Relaxed);
        }

        /// Calls the keyboard hook's callback, as Windows would. True if it
        /// passes the event on.
        fn passes(&self, scan: u32, down: bool) -> bool {
            let k = KBDLLHOOKSTRUCT {
                scanCode: scan,
                flags: if down {
                    KBDLLHOOKSTRUCT_FLAGS(0)
                } else {
                    LLKHF_UP
                },
                ..KBDLLHOOKSTRUCT::default()
            };
            // SAFETY: `k` is what the callback expects, and outlives the call.
            let out = unsafe { hook_proc(0, WPARAM(0), LPARAM(&raw const k as isize)) };
            out != LRESULT(1)
        }

        /// The same for the mouse hook's.
        fn mouse_passes(&self, message: u32) -> bool {
            let m = MSLLHOOKSTRUCT::default();
            let message = WPARAM(message as usize);
            // SAFETY: as in `passes`.
            let out = unsafe { mouse_proc(0, message, LPARAM(&raw const m as isize)) };
            out != LRESULT(1)
        }
    }

    impl Drop for TestHook {
        fn drop(&mut self) {
            clear_hook();
            // A forced panic poisoned it, which would fail the next test.
            HOOK.clear_poison();
        }
    }

    /// What this thread was asked to do with the mouse hook since the last
    /// time, oldest first.
    fn asked_for_mouse() -> Vec<u32> {
        let mut msg = MSG::default();
        let mut asked = Vec::new();
        // SAFETY: a valid out-pointer; only this thread's own messages.
        while unsafe { PeekMessageW(&mut msg, None, MOUSE_ON, MOUSE_OFF, PM_REMOVE) }.as_bool() {
            asked.push(msg.message);
        }
        asked
    }

    const SPACE: u32 = 0x39;
    const A: u32 = 0x1E;

    #[test]
    fn a_panic_in_the_keyboard_hook_lets_go_of_the_keyboard() {
        let hook = TestHook::new();
        assert!(!hook.passes(SPACE, true), "the hotkey");
        assert!(!hook.passes(SPACE, false));
        assert!(!hook.passes(A, true), "a label's key");
        assert!(!hook.passes(A, false));
        assert!(hook.is_grabbed());
        assert_eq!(asked_for_mouse(), [MOUSE_ON]);
        assert_eq!(hook.reported().len(), 2);
        assert_eq!(hook.panicked(), (false, false));

        hook.panics(true);
        assert!(hook.passes(A, true), "the key it panicked on");
        assert!(!hook.is_grabbed());
        assert_eq!(asked_for_mouse(), [MOUSE_OFF]);
        assert_eq!(hook.panicked(), (true, false));
        // The rest of that key, and the next ones, reach the app too.
        assert!(hook.passes(A, false));
        assert!(hook.passes(A, true) && hook.passes(A, false));
        // The waker panicked after the report, so that key is reported too.
        let left = hook.reported();
        assert!(matches!(left[..], [HookEvent::Key(_)]), "{left:?}");

        // Once nothing panics any more, the hotkey works again.
        hook.panics(false);
        assert!(!hook.passes(SPACE, true));
        let next = hook.reported();
        assert!(matches!(next[..], [HookEvent::Hotkey { .. }]), "{next:?}");
        assert!(hook.is_grabbed());
        assert_eq!(asked_for_mouse(), [MOUSE_ON]);
    }

    #[test]
    fn a_panic_at_the_hotkey_itself_leaves_no_mouse_hook_and_no_key_down() {
        let hook = TestHook::new();
        hook.panics(true);
        assert!(hook.passes(SPACE, true));
        assert!(!hook.is_grabbed());
        // The hook that was asked for is asked to come out again, after it.
        assert_eq!(asked_for_mouse(), [MOUSE_ON, MOUSE_OFF]);
        assert!(hook.passes(SPACE, false), "its key-up");
        // Reported before the waker panicked, and left for the app to read.
        let left = hook.reported();
        assert!(matches!(left[..], [HookEvent::Hotkey { .. }]), "{left:?}");
    }

    #[test]
    fn a_panic_in_the_mouse_hook_passes_the_click_on_and_ends_the_grab() {
        let hook = TestHook::new();
        assert!(!hook.passes(SPACE, true) && !hook.passes(SPACE, false));
        asked_for_mouse();
        hook.reported();

        // It gets every move, so one that panicked at each would write each
        // to disk: it has to come out.
        hook.panics(true);
        assert!(hook.mouse_passes(WM_LBUTTONDOWN));
        assert!(!hook.is_grabbed());
        assert_eq!(asked_for_mouse(), [MOUSE_OFF]);
        assert_eq!(hook.panicked(), (false, true));
        assert!(hook.passes(A, true) && hook.passes(A, false));
        let left = hook.reported();
        assert!(matches!(left[..], [HookEvent::Mouse { .. }]), "{left:?}");

        // Once nothing panics any more, a click is reported again.
        hook.panics(false);
        assert!(!hook.passes(SPACE, true) && !hook.passes(SPACE, false));
        assert!(hook.mouse_passes(WM_LBUTTONDOWN));
        let next = hook.reported();
        let clicked = matches!(
            next[..],
            [HookEvent::Hotkey { .. }, HookEvent::Mouse { .. }]
        );
        assert!(clicked, "{next:?}");
        assert!(hook.is_grabbed());
    }

    /// No hook is installed: the first keyboard is set up as `start` leaves
    /// it, with a thread that has nothing to do, so no key is ever held up.
    #[test]
    fn a_refused_second_keyboard_leaves_the_running_hook_alone() {
        let _alone = HOOK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let (events, _rx) = channel();
        let mut running = WinKeyboard::new();
        running.thread = Some((0, thread::spawn(|| {})));
        running.grabbed.store(true, Ordering::Release);
        *HOOK.lock().unwrap() = Some(HookContext {
            state: GrabState::new(Hotkey::DEFAULT, running.grabbed.clone()),
            events: events.clone(),
            waker: None,
        });

        let mut second = WinKeyboard::new();
        assert_eq!(
            second.start(Hotkey::DEFAULT, events),
            Err(InputError::AlreadyStarted)
        );
        second.stop();
        drop(second);
        // `is_grabbed` reads it through the running keyboard's context.
        assert!(is_grabbed(), "the running hook's context is gone");
        assert!(running.is_grabbed());

        // Its own stop does clear it, so that another can start.
        running.stop();
        assert!(HOOK.lock().unwrap().is_none());
    }

    #[test]
    fn button_downs_and_the_wheel_end_the_hints_but_moves_and_releases_dont() {
        for m in [
            WM_LBUTTONDOWN,
            WM_RBUTTONDOWN,
            WM_MBUTTONDOWN,
            WM_XBUTTONDOWN,
            WM_MOUSEWHEEL,
            WM_MOUSEHWHEEL,
        ] {
            assert!(ends_hints(m), "{m:#x}");
        }
        for m in [WM_MOUSEMOVE, WM_LBUTTONUP, WM_RBUTTONUP, WM_XBUTTONUP] {
            assert!(!ends_hints(m), "{m:#x}");
        }
    }
}
