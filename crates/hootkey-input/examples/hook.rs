// SPDX-License-Identifier: GPL-3.0-or-later
//! A manual test of the Windows keyboard hook, for M1 step 3.
//!
//!   hook [seconds]   (default 60)
//!
//! Press Ctrl + Alt + Space: the hook grabs the keyboard and prints what the
//! ten label keys print on the foreground window's layout. While grabbed,
//! every key is swallowed and printed with the modifiers pressed during the
//! grab. Esc, or 10 seconds without a key, ends the grab. The example exits
//! after `seconds`.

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

    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let hotkey = Hotkey {
        modifiers: Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::NONE
        },
        key: PhysicalKey::Space,
    };
    let (tx, rx) = channel();
    let mut keyboard = WinKeyboard::new();
    if let Err(e) = keyboard.start(hotkey, tx) {
        eprintln!("could not start the hook: {e}");
        return;
    }
    println!("hook running for {seconds} s; press Ctrl + Alt + Space");

    let end = Instant::now() + Duration::from_secs(seconds);
    let mut grabbed_at: Option<Instant> = None;
    while Instant::now() < end {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(HookEvent::Hotkey { at }) => {
                let delay = Timestamp::now().duration_since(at);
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
                    keyboard.set_grabbed(false);
                    grabbed_at = None;
                    println!("released (Esc)");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if grabbed_at.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) {
            keyboard.set_grabbed(false);
            grabbed_at = None;
            println!("released (10 s without a key)");
        }
    }
    keyboard.stop();
    println!("hook stopped");
}
