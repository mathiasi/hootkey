// SPDX-License-Identifier: GPL-3.0-or-later
//! What only the main thread can do, which the test harness doesn't give:
//! this program is its own harness. It makes no tap and posts no events.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("test result: ok. Nothing to test on this system");
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use hootkey_input::mac::{MacKeyboard, MacLayout};

    let keyboard = MacKeyboard::new()?;
    let mut layout = MacLayout::new(keyboard.last_keyboard())?;
    // D-qars4.
    layout
        .check_text_rule()
        .map_err(|e| format!("{layout:?}: {e}"))?;
    println!("test result: ok. A and Space are keys, and other text with their codes is text");
    Ok(())
}
