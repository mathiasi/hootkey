// SPDX-License-Identifier: GPL-3.0-or-later
//! The hotkey hook and the driver that presses it.
//!
//! The hook is a real `WH_KEYBOARD_LL` hook on its own thread. It takes t0 in
//! the callback and posts it to the UI thread, as Hootkey will. The hotkey is
//! F24, which no app binds; the hook swallows it. The driver presses F24 with
//! `SendInput`; low-level hooks see injected keys too.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VIRTUAL_KEY, VK_F24,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, MSG, PostMessageW,
    SetWindowsHookExW, TranslateMessage, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_SYSKEYDOWN,
};
use windows::core::PCWSTR;

use crate::common::qpc;

pub const WM_APP_SHOW: u32 = WM_APP + 1;
pub const WM_APP_DONE: u32 = WM_APP + 2;
pub const WM_APP_HIDE: u32 = WM_APP + 3;

static CTRL: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL, lparam points at a KBDLLHOOKSTRUCT for this call.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if k.vkCode == u32::from(VK_F24.0) {
            let msg = wparam.0 as u32;
            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                let t0 = qpc();
                let ctrl = HWND(CTRL.load(Ordering::Acquire) as *mut _);
                // SAFETY: ctrl is our message window, alive while the hook runs.
                let _ = unsafe {
                    PostMessageW(Some(ctrl), WM_APP_SHOW, WPARAM(0), LPARAM(t0 as isize))
                };
            }
            return LRESULT(1); // swallow
        }
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Installs the hook on a thread of its own, posting to `ctrl`.
pub fn spawn_hook(ctrl: HWND) -> JoinHandle<()> {
    CTRL.store(ctrl.0 as isize, Ordering::Release);
    thread::spawn(|| {
        // SAFETY: a low-level hook needs a message loop on its thread; this is it.
        // The hook is removed when the process exits.
        unsafe {
            let Ok(module) = GetModuleHandleW(PCWSTR::null()) else {
                return;
            };
            if SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(module.into()), 0).is_err() {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    })
}

/// Presses and releases `vk` with `SendInput`.
pub fn press(vk: VIRTUAL_KEY) {
    let inputs = [key_of(vk, KEYBD_EVENT_FLAGS(0)), key_of(vk, KEYEVENTF_KEYUP)];
    // SAFETY: two well-formed keyboard INPUTs.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

fn key(flags: KEYBD_EVENT_FLAGS) -> INPUT {
    key_of(VK_F24, flags)
}

fn key_of(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Presses F24 `triggers` times, the first after `first_delay`, then
/// 600–1100 ms apart (fixed seed), and then tells the UI thread it is done.
pub fn spawn_driver(ctrl: HWND, triggers: u64, first_delay: Duration) -> JoinHandle<()> {
    let ctrl = ctrl.0 as isize;
    thread::spawn(move || {
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        thread::sleep(first_delay);
        for _ in 0..triggers {
            let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
            // SAFETY: two well-formed keyboard INPUTs.
            unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            thread::sleep(Duration::from_millis(600 + seed % 500));
        }
        thread::sleep(Duration::from_millis(1500));
        // SAFETY: posting to our own message window.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(ctrl as *mut _)),
                WM_APP_DONE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    })
}
