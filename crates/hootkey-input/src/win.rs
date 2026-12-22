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
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_PACKET, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, FKF_FILTERKEYSON, GetForegroundWindow, GetMessageW,
    GetSystemMetrics, GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_UP,
    MSG, MSLLHOOKSTRUCT, PostThreadMessageW, SM_SWAPBUTTON, SPI_GETFILTERKEYS,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowsHookExW, SystemParametersInfoW,
    TranslateMessage, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOWS_HOOK_ID, WM_APP, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};
use windows::core::{Owned, PCWSTR};

use crate::grab::{Decision, Grab, GrabState, RawKey};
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
    grab: Arc<Grab>,
    waker: Option<Waker>,
    thread: Option<(u32, JoinHandle<()>)>,
}

impl std::fmt::Debug for WinKeyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinKeyboard")
            .field("grabbed", &self.grab.is_on())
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
            grab: Arc::default(),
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
        self.grab.is_on()
    }

    /// For another thread to end the grab, as the app's watchdog does when
    /// the main thread stops answering (D-073). Take it after
    /// [`KeyboardGrab::start`], so that it can reach the hook's thread.
    pub fn grab_release(&self) -> GrabRelease {
        GrabRelease {
            grab: self.grab.clone(),
            hook: self.thread.as_ref().map(|(tid, _)| *tid),
        }
    }
}

/// Ends a [`WinKeyboard`]'s grab from any thread, as `set_grabbed(false)`
/// does: the hook lets keys through again, and its thread takes the mouse
/// hook out. A key whose key-down was swallowed still has its key-up
/// swallowed, as after any release.
///
/// Drop it as soon as the keyboard has stopped, not later: once the hook's
/// thread has ended, another thread may get its id.
#[derive(Clone, Debug)]
pub struct GrabRelease {
    grab: Arc<Grab>,
    /// The hook's thread, if it was started.
    hook: Option<u32>,
}

impl GrabRelease {
    pub fn is_grabbed(&self) -> bool {
        self.grab.is_on()
    }

    pub fn release(&self) {
        self.grab.end();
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
            state: GrabState::new(hotkey, self.grab.clone()),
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
        self.grab.set(grabbed);
        if let Some((tid, _)) = &self.thread {
            post(*tid, if grabbed { MOUSE_ON } else { MOUSE_OFF });
        }
    }

    fn end_grab(&self, hotkey: Timestamp) {
        // A later hotkey's grab keeps the mouse hook too.
        if self.grab.end_up_to(hotkey)
            && let Some((tid, _)) = &self.thread
        {
            post(*tid, MOUSE_OFF);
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
        self.grab.end();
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

/// What the hook does with a key event that isn't Hootkey's own.
///
/// Text that another program sends as Unicode (`KEYEVENTF_UNICODE`), as text
/// expanders do, comes as `VK_PACKET`, with a character where a key has its
/// scan code: a ":" would be Caps Lock. It isn't a key, so it goes on to the
/// app, also while hints are up. Swallowing it would lose it, which is why
/// D-064 lets clicks through too. It can change what is under the hints, but
/// D-064 accepts that within a window, and checks the window before a click.
fn decide(state: &mut GrabState, k: &KBDLLHOOKSTRUCT, at: Timestamp) -> Decision {
    if k.vkCode == u32::from(VK_PACKET.0) {
        return Decision::Pass;
    }
    let mut scan = k.scanCode & 0xFF;
    if scan == 0 {
        // Injected keys sent by virtual key alone carry no scan code.
        scan = map_key(k.vkCode, MAPVK_VK_TO_VSC_EX, None);
    } else if k.flags.contains(LLKHF_EXTENDED) {
        scan |= EXTENDED;
    }
    let scan = scancode::from_hook(scan);
    let down = !k.flags.contains(LLKHF_UP);
    state.on_key(RawKey { scan, down, at }, is_down)
}

/// True if the event is swallowed.
fn handle(k: &KBDLLHOOKSTRUCT) -> bool {
    let at = Timestamp::now();
    let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(ctx) = hook.as_mut() else {
        return false;
    };
    let decision = decide(&mut ctx.state, k, at);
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

/// Whether the left and right buttons are swapped in Windows' settings now.
fn buttons_swapped() -> bool {
    // SAFETY: plain query.
    unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
}

/// The button to send for `button`. Windows takes an injected left or right
/// button for the one on the mouse, and swaps it if the two are `swapped`, so
/// the other one is sent then.
fn button_to_send(button: MouseButton, swapped: bool) -> Button {
    match (button, swapped) {
        (MouseButton::Left, false) | (MouseButton::Right, true) => Button::Left,
        (MouseButton::Right, false) | (MouseButton::Left, true) => Button::Right,
        (MouseButton::Middle, _) => Button::Middle,
    }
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
        // Asked at each click: the setting can change while Hootkey runs.
        let button = button_to_send(button, buttons_swapped());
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

    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CAPITAL, VK_D, VK_F13};
    use windows::Win32::UI::WindowsAndMessaging::{
        KBDLLHOOKSTRUCT_FLAGS, LLKHF_INJECTED, PM_REMOVE, PeekMessageW, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_RBUTTONUP, WM_XBUTTONUP,
    };

    use hootkey_core::Modifiers;

    use super::*;

    #[test]
    fn injected_function_keys_map_to_the_tables_scan_codes() {
        // Macro tools often send F13 to F24 by virtual key alone, with no
        // scan code: `decide` asks Windows for it, and it must be the
        // table's, or the hotkey wouldn't match.
        use PhysicalKey::*;
        let keys = [F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24];
        for (vk, key) in (0x7C..=0x87).zip(keys) {
            let scan = map_key(vk, MAPVK_VK_TO_VSC_EX, None);
            assert_eq!(scancode::to_physical(scan), key, "VK {vk:#x}");
        }
    }

    /// A key event as the hook gets it.
    fn event(vk: VIRTUAL_KEY, scan: u32, down: bool) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT {
            vkCode: u32::from(vk.0),
            scanCode: scan,
            flags: if down {
                KBDLLHOOKSTRUCT_FLAGS(0)
            } else {
                LLKHF_UP
            },
            ..KBDLLHOOKSTRUCT::default()
        }
    }

    /// Text another program sends with `KEYEVENTF_UNICODE`: each character
    /// down and up, with the character where a key has its scan code.
    fn text(text: &str) -> Vec<KBDLLHOOKSTRUCT> {
        let sent = |unit, down| {
            let mut k = event(VK_PACKET, u32::from(unit), down);
            k.flags |= LLKHF_INJECTED;
            k
        };
        text.encode_utf16()
            .flat_map(|unit| [sent(unit, true), sent(unit, false)])
            .collect()
    }

    /// Read as scan codes, ":" is Caps Lock and a space is D. "ĺ" is U+013A,
    /// whose low byte is Caps Lock too.
    const TEXT: &str = "12:30 to  xĺ!";

    #[test]
    fn another_programs_text_is_never_the_hotkey() {
        let mut state = GrabState::new(Hotkey::CAPS_LOCK, Arc::default());
        for k in text(TEXT) {
            let decision = decide(&mut state, &k, Timestamp(0));
            assert_eq!(decision, Decision::Pass, "{k:?}");
            assert!(!state.is_grabbed(), "{k:?}");
        }
    }

    #[test]
    fn another_programs_text_reaches_the_app_while_hints_are_up() {
        const CAPS: u32 = 0x3A;
        const D: u32 = 0x20;
        let grab = Arc::new(Grab::default());
        let mut state = GrabState::new(Hotkey::CAPS_LOCK, grab.clone());
        let mut press = |k: &KBDLLHOOKSTRUCT| decide(&mut state, k, Timestamp(0));

        let hotkey = press(&event(VK_CAPITAL, CAPS, true));
        assert_eq!(
            hotkey,
            Decision::Swallow(Some(HookEvent::Hotkey { at: Timestamp(0) }))
        );
        for k in text(TEXT) {
            assert_eq!(press(&k), Decision::Pass, "{k:?}");
        }
        // Keys are still Hootkey's.
        let label = press(&event(VK_D, D, true));
        assert!(
            matches!(label, Decision::Swallow(Some(HookEvent::Key(k)))
                if k.key == PhysicalKey::KeyD),
            "{label:?}"
        );
        // The hints go with both keys still held: a ":" or a space is
        // neither's repeat or key-up, which are still to come.
        grab.end();
        for k in text(TEXT) {
            assert_eq!(press(&k), Decision::Pass, "{k:?}");
        }
        for up in [event(VK_CAPITAL, CAPS, false), event(VK_D, D, false)] {
            assert_eq!(press(&up), Decision::Swallow(None), "{up:?}");
        }
    }

    #[test]
    fn a_key_sent_by_virtual_key_alone_is_still_the_hotkey() {
        let hotkey = Hotkey {
            modifiers: Modifiers::NONE,
            key: PhysicalKey::F13,
        };
        let mut state = GrabState::new(hotkey, Arc::default());
        let decision = decide(&mut state, &event(VK_F13, 0, true), Timestamp(0));
        assert_eq!(
            decision,
            Decision::Swallow(Some(HookEvent::Hotkey { at: Timestamp(0) }))
        );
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

    /// What this thread was asked to do with the mouse hook since the last
    /// time, oldest first.
    fn asked_of_this_thread() -> Vec<u32> {
        let mut msg = MSG::default();
        let mut asked = Vec::new();
        // SAFETY: a valid out-pointer; only this thread's own messages.
        while unsafe { PeekMessageW(&mut msg, None, MOUSE_ON, MOUSE_OFF, PM_REMOVE) }.as_bool() {
            asked.push(msg.message);
        }
        asked
    }

    /// No hook is installed: this thread stands in for the hook's, to see
    /// what it is asked.
    #[test]
    fn the_mouse_hook_stays_for_a_later_hotkeys_grab() {
        // The first look gives this thread its message queue.
        assert!(asked_of_this_thread().is_empty());
        let mut keyboard = WinKeyboard::new();
        keyboard.thread = Some((thread_id(), thread::spawn(|| {})));
        let (first, second) = (Timestamp(5), Timestamp(7));

        // As the hook does at each hotkey, before the engine hears of it.
        keyboard.grab.grab(first);
        keyboard.grab.grab(second);
        keyboard.end_grab(first);
        assert!(keyboard.is_grabbed());
        let asked = asked_of_this_thread();
        assert!(asked.is_empty(), "the mouse hook has to stay: {asked:?}");

        keyboard.end_grab(second);
        assert!(!keyboard.is_grabbed());
        assert_eq!(asked_of_this_thread(), [MOUSE_OFF]);

        // Without a thread, its end leaves `HOOK`, another test's, alone.
        keyboard.thread = None;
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
        grab: Arc<Grab>,
        /// While it is on, the waker panics, as code in a callback might.
        panics: Arc<AtomicBool>,
        reported: Receiver<HookEvent>,
    }

    impl TestHook {
        fn new() -> Self {
            let alone = HOOK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
            let grab = Arc::new(Grab::default());
            let panics = Arc::new(AtomicBool::new(false));
            let hotkey = Hotkey {
                modifiers: Modifiers::NONE,
                key: PhysicalKey::Space,
            };
            let (events, reported) = channel();
            let on = panics.clone();
            *HOOK.lock().unwrap() = Some(HookContext {
                state: GrabState::new(hotkey, grab.clone()),
                events,
                waker: Some(Arc::new(move || {
                    assert!(!on.load(Ordering::Relaxed), "forced by a test");
                })),
            });
            for flag in [&KEYBOARD_PANICKED, &MOUSE_PANICKED] {
                flag.store(false, Ordering::Relaxed);
            }
            // Gives this thread the message queue that the hook's has.
            asked_of_this_thread();
            Self {
                _alone: alone,
                grab,
                panics,
                reported,
            }
        }

        fn is_grabbed(&self) -> bool {
            self.grab.is_on()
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
            let k = event(VIRTUAL_KEY(0), scan, down);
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
        assert_eq!(asked_of_this_thread(), [MOUSE_ON]);
        assert_eq!(hook.reported().len(), 2);
        assert_eq!(hook.panicked(), (false, false));

        hook.panics(true);
        assert!(hook.passes(A, true), "the key it panicked on");
        assert!(!hook.is_grabbed());
        assert_eq!(asked_of_this_thread(), [MOUSE_OFF]);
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
        assert_eq!(asked_of_this_thread(), [MOUSE_ON]);
    }

    #[test]
    fn a_panic_at_the_hotkey_itself_leaves_no_mouse_hook_and_no_key_down() {
        let hook = TestHook::new();
        hook.panics(true);
        assert!(hook.passes(SPACE, true));
        assert!(!hook.is_grabbed());
        // The hook that was asked for is asked to come out again, after it.
        assert_eq!(asked_of_this_thread(), [MOUSE_ON, MOUSE_OFF]);
        assert!(hook.passes(SPACE, false), "its key-up");
        // Reported before the waker panicked, and left for the app to read.
        let left = hook.reported();
        assert!(matches!(left[..], [HookEvent::Hotkey { .. }]), "{left:?}");
    }

    #[test]
    fn a_panic_in_the_mouse_hook_passes_the_click_on_and_ends_the_grab() {
        let hook = TestHook::new();
        assert!(!hook.passes(SPACE, true) && !hook.passes(SPACE, false));
        asked_of_this_thread();
        hook.reported();

        // It gets every move, so one that panicked at each would write each
        // to disk: it has to come out.
        hook.panics(true);
        assert!(hook.mouse_passes(WM_LBUTTONDOWN));
        assert!(!hook.is_grabbed());
        assert_eq!(asked_of_this_thread(), [MOUSE_OFF]);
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

    /// Through `handle`, with a `HOOK` of the test's own. No hook is
    /// installed, and nothing is injected.
    #[test]
    fn every_modifier_counts_on_a_labels_key_as_the_hook_reports_it() {
        use hootkey_core::Modifiers;
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CAPITAL, VK_D};

        let press = |vk: VIRTUAL_KEY, scan: u32, extended: bool| {
            let mut k = KBDLLHOOKSTRUCT {
                vkCode: u32::from(vk.0),
                scanCode: scan,
                ..KBDLLHOOKSTRUCT::default()
            };
            if extended {
                k.flags |= LLKHF_EXTENDED;
            }
            k
        };
        let held = |ctrl, alt, shift, meta| Modifiers {
            ctrl,
            alt,
            shift,
            meta,
        };
        let ctrl = held(true, false, false, false);
        let alt = held(false, true, false, false);
        let shift = held(false, false, true, false);
        let meta = held(false, false, false, true);

        let _alone = HOOK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        // Each one's scan code, and whether Windows' layouts mark it extended.
        for (vk, scan, extended, modifiers) in [
            (VK_LCONTROL, 0x1D, false, ctrl),
            (VK_RCONTROL, 0x1D, true, ctrl),
            (VK_LSHIFT, 0x2A, false, shift),
            (VK_RSHIFT, 0x36, true, shift),
            (VK_LMENU, 0x38, false, alt),
            (VK_RMENU, 0x38, true, alt),
            (VK_LWIN, 0x5B, true, meta),
            (VK_RWIN, 0x5C, true, meta),
        ] {
            // From a keyboard, then injected by virtual key alone.
            for scan in [scan, 0] {
                let (events, reported) = channel();
                *HOOK.lock().unwrap() = Some(HookContext {
                    state: GrabState::new(Hotkey::CAPS_LOCK, Arc::default()),
                    events,
                    waker: None,
                });
                for k in [
                    press(VK_CAPITAL, 0x3A, false),
                    press(vk, scan, extended),
                    press(VK_D, 0x20, false),
                ] {
                    assert!(handle(&k), "{vk:?}, scan {scan:#x}: {k:?} got through");
                }
                clear_hook();
                let label = reported.try_iter().last();
                assert!(
                    matches!(label, Some(HookEvent::Key(k))
                        if k.key == PhysicalKey::KeyD && k.modifiers == modifiers),
                    "{vk:?}, scan {scan:#x}: {label:?}"
                );
            }
        }
    }

    /// No hook is installed: the first keyboard is set up as `start` leaves
    /// it, with a thread that has nothing to do, so no key is ever held up.
    #[test]
    fn a_refused_second_keyboard_leaves_the_running_hook_alone() {
        let _alone = HOOK_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let (events, _rx) = channel();
        let mut running = WinKeyboard::new();
        running.thread = Some((0, thread::spawn(|| {})));
        running.grab.grab(Timestamp::now());
        *HOOK.lock().unwrap() = Some(HookContext {
            state: GrabState::new(Hotkey::DEFAULT, running.grab.clone()),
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
    fn swapped_buttons_send_the_other_of_left_and_right() {
        for (button, swapped, sent) in [
            (MouseButton::Left, false, Button::Left),
            (MouseButton::Right, false, Button::Right),
            (MouseButton::Middle, false, Button::Middle),
            (MouseButton::Left, true, Button::Right),
            (MouseButton::Right, true, Button::Left),
            (MouseButton::Middle, true, Button::Middle),
        ] {
            assert_eq!(
                button_to_send(button, swapped),
                sent,
                "{button:?}, swapped: {swapped}"
            );
        }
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
