// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows backends: the `WH_KEYBOARD_LL` hook around [`GrabState`], and
//! keyboard layouts through `ToUnicodeEx`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use hootkey_core::{PhysicalKey, Timestamp};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, SendInput,
    ToUnicodeEx, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_UP, MSG, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
};
use windows::core::PCWSTR;

use crate::grab::{GrabState, RawKey};
use crate::scancode::{self, EXTENDED};
use crate::{HookEvent, Hotkey, InputError, KeyboardGrab, KeyboardLayout};

/// Marks our own injected key, so the hook lets it pass untouched.
const MASK_MARKER: usize = 0x484B_4D4B; // "HKMK"
/// An unassigned virtual key, injected to mask a modifier release (the same
/// trick AutoHotkey uses).
const MASK_VK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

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
        let handle = thread::spawn(move || {
            // SAFETY: installing a low-level hook for this module, then this
            // thread's message loop, which is what keeps the hook running.
            // The hook is removed when the loop ends.
            unsafe {
                let module = GetModuleHandleW(PCWSTR::null()).ok();
                let installed =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module.map(Into::into), 0);
                let hhook = match installed {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hhook);
            }
        });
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
            // SAFETY: ends that thread's message loop, which removes the hook.
            let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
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
        // SAFETY: a pure lookup.
        scan = unsafe { MapVirtualKeyExW(k.vkCode, MAPVK_VK_TO_VSC_EX, None) };
    } else if k.flags.contains(LLKHF_EXTENDED) {
        scan |= EXTENDED;
    }
    let down = !k.flags.contains(LLKHF_UP);

    let mut hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(ctx) = hook.as_mut() else {
        return false;
    };
    let decision = ctx.state.on_key(RawKey { scan, down, at });
    if let Some(event) = decision.report {
        // A closed channel means nobody listens any more; the key is still ours.
        let _ = ctx.events.send(event);
        if let Some(wake) = &ctx.waker {
            wake();
        }
    }
    drop(hook);
    if decision.mask_modifier_release {
        mask_key();
    }
    decision.swallow
}

/// Injects a press of an unassigned key, so the focused app sees a key
/// between Alt (or Windows) going down and up, and doesn't treat the release
/// as "open the menu" (or "open Start").
fn mask_key() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: MASK_VK,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MASK_MARKER,
            },
        },
    };
    let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    // SAFETY: two well-formed keyboard INPUTs.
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
        // SAFETY: plain queries; a null foreground window gives thread 0,
        // which means this thread's layout.
        let hkl = unsafe {
            let tid = GetWindowThreadProcessId(GetForegroundWindow(), None);
            GetKeyboardLayout(tid)
        };
        Self { hkl }
    }
}

impl KeyboardLayout for WinLayout {
    fn label(&self, key: PhysicalKey) -> Option<char> {
        let scan = scancode::from_physical(key)?;
        // SAFETY: pure lookups. ToUnicodeEx gets an all-up key state, and
        // flag 0x4 keeps it from changing the kernel's dead-key state.
        unsafe {
            let vk = MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK_EX, Some(self.hkl));
            if vk == 0 {
                return None;
            }
            let state = [0u8; 256];
            let mut buf = [0u16; 8];
            let n = ToUnicodeEx(vk, scan & 0xFF, &state, &mut buf, 0x4, Some(self.hkl));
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
}
