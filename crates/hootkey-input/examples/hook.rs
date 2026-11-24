// SPDX-License-Identifier: GPL-3.0-or-later
//! A manual test of the Windows keyboard hook, for M1 step 3.
//!
//!   hook [seconds] [ctrl-alt-space] [mask key, hex]   (defaults: 60, Caps Lock, e8)
//!
//! Press the hotkey (Caps Lock by default): the hook grabs the keyboard,
//! plays a high tone, and prints what the ten label keys print on the
//! foreground window's layout. While grabbed, every key is swallowed and
//! printed with the modifiers pressed during the grab. Esc, the hotkey again,
//! or 10 seconds without a key releases the grab, with a low tone.
//!
//! `ctrl-alt-space` uses the old M1 default instead, and the mask key is what
//! the hook injects before releasing its Alt (0xE8 is unassigned, 0x87 is
//! F24). Neither mask key stopped Notepad showing its menu access keys (D-014).

#![allow(unsafe_code, reason = "a Win32 call: Beep")]

#[cfg(not(windows))]
fn main() {
    eprintln!("this example needs Windows");
}

#[cfg(windows)]
fn main() {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    use hootkey_core::{DEFAULT_ALPHABET, Modifiers, PhysicalKey, Timestamp};
    use hootkey_input::win::{WinKeyboard, WinLayout};
    use hootkey_input::{HookEvent, Hotkey, KeyboardGrab, KeyboardLayout};
    use windows::Win32::System::Diagnostics::Debug::Beep;

    let args: Vec<String> = std::env::args().collect();
    let seconds: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60);
    let (hotkey, name) = if args.get(2).is_some_and(|a| a == "ctrl-alt-space") {
        let ctrl_alt = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::NONE
        };
        let hotkey = Hotkey {
            modifiers: ctrl_alt,
            key: PhysicalKey::Space,
        };
        (hotkey, "Ctrl + Alt + Space")
    } else {
        (Hotkey::DEFAULT, "Caps Lock")
    };
    let mask = args
        .get(3)
        .and_then(|s| u16::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0xE8);
    WinKeyboard::set_mask_key(mask);

    let (tx, rx) = channel();
    let mut keyboard = WinKeyboard::new();
    if let Err(e) = keyboard.start(hotkey, tx) {
        eprintln!("could not start the hook: {e}");
        return;
    }
    println!("hook running for {seconds} s; press {name}");

    // A plain tone: system sounds can be switched off, this can't.
    // SAFETY: plain call; a failed beep doesn't matter.
    let tone = |hz: u32| drop(unsafe { Beep(hz, 120) });
    let release = |keyboard: &WinKeyboard, why: &str| {
        keyboard.set_grabbed(false);
        tone(440);
        println!("released ({why})");
    };
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut grabbed_at: Option<Instant> = None;
    while Instant::now() < end {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(HookEvent::Hotkey { .. }) if grabbed_at.is_some() => {
                release(&keyboard, "hotkey again");
                grabbed_at = None;
            }
            Ok(HookEvent::Hotkey { at }) => {
                let delay = Timestamp::now().duration_since(at);
                tone(880);
                let layout = WinLayout::foreground();
                let glyphs: String = DEFAULT_ALPHABET
                    .iter()
                    .map(|&k| layout.label(k).unwrap_or('?'))
                    .flat_map(char::to_uppercase)
                    .collect();
                println!(
                    "hotkey ({} µs to here); grabbed. Label keys print: {glyphs}",
                    delay.as_micros()
                );
                grabbed_at = Some(Instant::now());
            }
            Ok(HookEvent::Key(k)) => {
                println!("  {:?} with {:?}", k.key, k.modifiers);
                grabbed_at = Some(Instant::now());
                if k.key == PhysicalKey::Escape {
                    release(&keyboard, "Esc");
                    grabbed_at = None;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if grabbed_at.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
            release(&keyboard, "10 s without a key");
            grabbed_at = None;
        }
    }
    keyboard.stop();
    println!("hook stopped");
}
