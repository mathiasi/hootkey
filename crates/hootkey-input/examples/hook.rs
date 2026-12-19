// SPDX-License-Identifier: GPL-3.0-or-later
//! A manual test of the keyboard hook: Windows' for M1 step 3, the Mac's
//! event tap for M3 step 2.
//!
//! On Windows:
//!
//!   hook [seconds] [ctrl-alt-space | key] [mask key, hex]   (defaults: 60, Caps Lock, e8)
//!
//! A key goes by its W3C name, such as `F24`, with no modifiers. Press the
//! hotkey (Caps Lock by default): the hook grabs the keyboard, plays a high
//! tone, and prints what the ten label keys print on the foreground window's
//! layout. While grabbed, every key is swallowed and
//! printed with the modifiers pressed during the grab. Esc, the hotkey again,
//! or 10 seconds without a key releases the grab, with a low tone.
//!
//! `ctrl-alt-space` uses the old M1 default instead, and the mask key is what
//! the hook injects before releasing its Alt (0xE8 is unassigned, 0x87 is
//! F24). Neither mask key stopped Notepad showing its menu access keys (D-014).
//!
//! On the Mac, built as an app with `scripts/mac-build.sh --bundle` and
//! allowed under Accessibility:
//!
//!   hook [seconds] [panic]   (default 30, at most 55)
//!
//! With `panic`, the tap's callback panics at every second key it reports
//! (#93): Caps Lock grabs, and the next key panics. That key is let through
//! to the app in front, and the grab ends. Were it Caps Lock's turn, it would
//! do nothing.
//!
//! The same, without tones; Caps Lock is F18 while it runs (D-072), and is
//! put back when it ends. A guard, this example started again in a process
//! of its own, puts it back if it is killed, by the watchdog or Ctrl+C.
//! It refuses to start while Hootkey, or another example, has Caps Lock
//! remapped: one process remaps it at a time.
//! The tap ends after `seconds`,
//! and a shell started first kills the example 5 s after that if it hasn't
//! ended. Never change Accessibility while it runs: input is reported to
//! freeze system-wide when it is revoked from an active tap.

#![allow(unsafe_code, reason = "a Win32 call: Beep")]

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("this example needs Windows or macOS");
}

#[cfg(target_os = "macos")]
fn main() {
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    use hootkey_core::{DEFAULT_ALPHABET, PhysicalKey, Timestamp};
    use hootkey_input::mac::{self, MacKeyboard, MacLayout};
    use hootkey_input::{HookEvent, Hotkey, KeyboardGrab, KeyboardLayout, machid};

    // Started again as the Caps Lock guard of the run below.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(machid::GUARD_ARG) {
        if let Some(file) = args.get(2) {
            let _ = machid::guard(std::path::Path::new(file));
        }
        return;
    }

    let seconds: u64 = args
        .iter()
        .skip(1)
        .find_map(|s| s.parse().ok())
        .unwrap_or(30)
        .clamp(1, 55);
    // The watchdog: if this process still runs 5 s after its time, it is
    // killed, and its tap goes with it.
    let watchdog = format!(
        "sleep {}; kill -9 {} 2>/dev/null",
        seconds + 5,
        std::process::id()
    );
    let spawned = Command::new("/bin/sh")
        .args(["-c", &watchdog])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(e) = spawned {
        eprintln!("no watchdog, so no tap: {e}");
        return;
    }

    let keyboard = if args.iter().skip(1).any(|a| a == "panic") {
        println!("the tap's callback will panic at every second key");
        // The waker runs in the callback, after each key is reported.
        let reported = AtomicU64::new(0);
        MacKeyboard::with_waker(move || {
            let before = reported.fetch_add(1, Ordering::Relaxed);
            assert!(before.is_multiple_of(2), "forced, to try what the tap does");
        })
    } else {
        MacKeyboard::new()
    };
    let mut keyboard = match keyboard {
        Ok(k) => k,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    // Caps Lock is F18 while the tap runs: its guard puts it back if this
    // process dies without doing so. Its file goes in Hootkey's folder,
    // where the next run of the app or an example puts back what a guard
    // couldn't, and what earlier runs left is put back first.
    let restore = match machid::run_file_after_leftovers() {
        Ok((restore, done)) => {
            for what in done {
                eprintln!("a remap of Caps Lock was left over: {what}");
            }
            restore
        }
        Err(e) => {
            eprintln!("{e}; so Caps Lock isn't remapped");
            return;
        }
    };
    let guard = match machid::Guard::spawn(&restore) {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("no Caps Lock guard, so Caps Lock isn't remapped: {e}");
            return;
        }
    };
    keyboard.set_restore_file(restore);
    let (tx, rx) = channel();
    if let Err(e) = keyboard.start(Hotkey::DEFAULT, tx) {
        eprintln!("could not start the tap: {e}");
        return;
    }
    let mut layout = match MacLayout::new(keyboard.last_keyboard()) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return;
        }
    };
    println!("tap running for {seconds} s; press Caps Lock");
    let grab = keyboard.grab_release();

    let release = |keyboard: &MacKeyboard, why: &str| {
        keyboard.set_grabbed(false);
        println!("released ({why})");
    };
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut grabbed_at: Option<Instant> = None;
    let mut secure = mac::secure_input();
    while Instant::now() < end {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(HookEvent::Hotkey { .. }) if grabbed_at.is_some() => {
                release(&keyboard, "hotkey again");
                grabbed_at = None;
            }
            Ok(HookEvent::Hotkey { at }) => {
                let delay = Timestamp::now().duration_since(at);
                layout.refresh();
                let glyphs: String = DEFAULT_ALPHABET
                    .iter()
                    .map(|&k| layout.label(k).unwrap_or('?'))
                    .flat_map(char::to_uppercase)
                    .collect();
                println!(
                    "hotkey ({} µs to here); grabbed. Label keys print: {glyphs} ({layout:?})",
                    delay.as_micros()
                );
                grabbed_at = Some(Instant::now());
            }
            Ok(HookEvent::Key(k)) => {
                println!("  {:?} with {:?}", k.key, k.modifiers);
                // Not a key that was on its way when Esc released the grab.
                if grabbed_at.is_some() {
                    grabbed_at = Some(Instant::now());
                }
                if k.key == PhysicalKey::Escape {
                    release(&keyboard, "Esc");
                    grabbed_at = None;
                }
            }
            // Nothing here reports the mouse.
            Ok(HookEvent::Mouse { .. }) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if grabbed_at.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
            release(&keyboard, "10 s without a key");
            grabbed_at = None;
        }
        if grabbed_at.is_some() && !grab.is_grabbed() {
            println!("released (by the tap itself, as after a panic)");
            grabbed_at = None;
        }
        if mac::secure_input() != secure {
            secure = !secure;
            println!("secure input {}", if secure { "on" } else { "off" });
        }
    }
    let state = keyboard.state();
    keyboard.stop();
    guard.end();
    std::thread::sleep(Duration::from_millis(200));
    println!(
        "tap stopped ({state:?} before stopping, switched on again {} times); keys still down: {:?}",
        keyboard.reenabled(),
        mac::keys_down()
    );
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
    let (hotkey, name) = match args.get(2).map(String::as_str) {
        Some("ctrl-alt-space") => {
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
        }
        Some(key) => {
            let Some(key) = PhysicalKey::from_name(key) else {
                eprintln!("unknown key {key:?}");
                return;
            };
            let hotkey = Hotkey {
                modifiers: Modifiers::NONE,
                key,
            };
            (hotkey, key.name().unwrap_or("the key"))
        }
        _ => (Hotkey::DEFAULT, "Caps Lock"),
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
            // Nothing here reports the mouse.
            Ok(HookEvent::Mouse { .. }) | Err(RecvTimeoutError::Timeout) => {}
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
