// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows backends: the `WH_KEYBOARD_LL` hook around [`GrabState`],
//! keyboard layouts through `ToUnicodeEx`, and mouse input through enigo
//! (D-012).

#![allow(
    unsafe_code,
    reason = "the low-level keyboard hook and the keyboard layout queries"
)]

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use enigo::{Button, Coordinate, Direction, Enigo, Mouse, Settings};
use hootkey_core::{GlobalPoint, PhysicalKey, Timestamp};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAP_VIRTUAL_KEY_TYPE, MAPVK_VK_TO_VSC_EX,
    MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, SendInput, ToUnicodeEx, VIRTUAL_KEY, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_UP, MSG, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, WH_KEYBOARD_LL, WM_QUIT,
};
use windows::core::{Owned, PCWSTR};

use crate::grab::{GrabState, RawKey};
use crate::scancode::{self, EXTENDED, ModifierKey};
use crate::{
    HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
};

/// Marks the keys we inject, so the hook lets them pass untouched.
const MASK_MARKER: usize = 0x484B_4D4B; // "HKMK"
/// The key injected before a disguised Alt or Windows release. 0xE8 is an
/// unassigned virtual key (AutoHotkey's default); see [`WinKeyboard::set_mask_key`].
static MASK_VK: AtomicU16 = AtomicU16::new(0xE8);

type Waker = Arc<dyn Fn() + Send + Sync>;

struct HookContext {
    state: GrabState,
    events: Sender<HookEvent>,
    waker: Option<Waker>,
}

/// Only one low-level hook per process; the callback reaches its state here.
/// Only the hook thread locks it while the hook runs, so it is uncontended.
static HOOK: Mutex<Option<HookContext>> = Mutex::new(None);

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
                let _hook = match install_hook() {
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
    }

    fn stop(&mut self) {
        if let Some((tid, handle)) = self.thread.take() {
            // The hook goes with it.
            post_quit(tid);
            let _ = handle.join();
        }
        clear_hook();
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

/// Installs the hook until it is dropped. It runs on this thread, which has
/// to run a message loop.
fn install_hook() -> windows::core::Result<Owned<HHOOK>> {
    // SAFETY: plain query for this program's own module.
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.ok();
    let module = module.map(Into::into);
    // SAFETY: `hook_proc` is a low-level keyboard procedure in this module.
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module, 0) }?;
    // SAFETY: the hook just installed, which nothing else removes.
    Ok(unsafe { Owned::new(hook) })
}

/// This thread's message loop, until `WM_QUIT`.
fn message_loop() {
    let mut msg = MSG::default();
    // SAFETY: a valid out-pointer.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // SAFETY: the message GetMessageW just gave.
        let _ = unsafe { TranslateMessage(&msg) };
        // SAFETY: as above.
        unsafe { DispatchMessageW(&msg) };
    }
}

fn thread_id() -> u32 {
    // SAFETY: plain query.
    unsafe { GetCurrentThreadId() }
}

/// Ends that thread's message loop.
fn post_quit(tid: u32) {
    // SAFETY: plain call, which fails if the thread is gone.
    let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
}

/// A virtual key's scan code, or the other way round. 0 if there is none.
fn map_key(code: u32, how: MAP_VIRTUAL_KEY_TYPE, layout: Option<HKL>) -> u32 {
    // SAFETY: a pure lookup.
    unsafe { MapVirtualKeyExW(code, how, layout) }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL with code >= 0, lparam points at a
        // KBDLLHOOKSTRUCT that is valid for this call.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if k.dwExtraInfo != MASK_MARKER && handle(k) {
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
    if let Some(event) = decision.report {
        // A closed channel means nobody listens any more; the key is still ours.
        let _ = ctx.events.send(event);
        if let Some(wake) = &ctx.waker {
            wake();
        }
    }
    drop(hook);
    if decision.disguise_release {
        disguised_release(k);
    }
    decision.swallow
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
        let enigo = Enigo::new(&Settings::default()).map_err(input_error)?;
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
