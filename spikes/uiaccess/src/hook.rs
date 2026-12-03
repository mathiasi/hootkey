// SPDX-License-Identifier: GPL-3.0-or-later
//! A low-level keyboard hook on a thread of its own, as Hootkey's. Caps Lock
//! is the hotkey, as in Hootkey: it is swallowed, and each press is sent on
//! with the foreground window, whether it was typed or injected (so a
//! script or Claude can drive the spike; the log says which). Every other
//! key passes, and only typed key presses are counted, never which keys.
//!
//! Injected keys don't test the hook over elevated windows: UIPI drops
//! input that a medium process injects while an elevated window is in
//! front, before any hook sees it. Only typed keys answer that.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, sync_channel};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_CAPITAL;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, LLKHF_UP, MSG, SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL,
};

pub struct Press {
    pub at: Instant,
    /// The foreground window when the hook saw the press, as a number.
    pub foreground: isize,
    /// Sent with SendInput rather than typed.
    pub injected: bool,
}

/// Typed key presses the hook saw, Caps Lock included.
pub static KEYS: AtomicU64 = AtomicU64::new(0);

static TX: OnceLock<Mutex<Sender<Press>>> = OnceLock::new();

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let up = k.flags.0 & LLKHF_UP.0 != 0;
        let injected = k.flags.0 & LLKHF_INJECTED.0 != 0;
        if !up && !injected {
            KEYS.fetch_add(1, Ordering::Relaxed);
        }
        if k.vkCode == u32::from(VK_CAPITAL.0) {
            if !up
                && let Some(tx) = TX.get()
                && let Ok(tx) = tx.try_lock()
            {
                // SAFETY: plain call.
                let fg = unsafe { GetForegroundWindow() };
                let _ = tx.send(Press {
                    at: Instant::now(),
                    foreground: fg.0 as isize,
                    injected,
                });
            }
            return LRESULT(1);
        }
    }
    // SAFETY: passing the event on, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Installs the hook on a new thread. Err if it couldn't be installed.
pub fn start(tx: Sender<Press>) -> Result<(), String> {
    let _ = TX.set(Mutex::new(tx));
    let (ready_tx, ready) = sync_channel(1);
    thread::Builder::new()
        .name("hook".into())
        .spawn(move || {
            // SAFETY: a hook procedure that lives as long as the program,
            // and this thread's message loop to run it.
            unsafe {
                let module = GetModuleHandleW(None).ok();
                let installed =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), module.map(Into::into), 0);
                let _ = ready_tx.send(installed.map(|_| ()).map_err(|e| format!("{:#x}", e.code().0)));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    ready.recv().map_err(|e| e.to_string())?
}
