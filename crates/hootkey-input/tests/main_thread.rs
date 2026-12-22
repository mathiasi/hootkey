// SPDX-License-Identifier: GPL-3.0-or-later
//! What only the main thread can do, which the test harness doesn't give:
//! this program is its own harness. It makes no tap and posts no events.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use hootkey_input::KeyboardLayout;
    use hootkey_input::mac::{MacKeyboard, MacLayout};

    let keyboard = MacKeyboard::new()?;
    let mut layout = MacLayout::new(keyboard.last_keyboard())?;
    // Text that a program types is told from A and Space by these (D-qars4).
    assert!(layout.own_texts_match_the_labels(), "{layout:?}, new");
    layout.refresh();
    assert!(layout.own_texts_match_the_labels(), "{layout:?}, refreshed");
    println!("test result: ok. A's and Space's own texts are what the layout shows");
    for _ in 0..3 {
        let mut took: Vec<_> = (0..2_000)
            .map(|_| {
                let start = std::time::Instant::now();
                layout.refresh();
                start.elapsed()
            })
            .collect();
        let first = took[0];
        took.sort_unstable();
        let (p50, p99, max) = (took[1_000], took[1_980], took[1_999]);
        println!("refresh: {p50:?} p50, {p99:?} p99, {max:?} max, {first:?} first");
    }
    Err("throwaway: fails to show its output".into())
}
