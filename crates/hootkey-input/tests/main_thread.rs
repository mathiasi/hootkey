// SPDX-License-Identifier: GPL-3.0-or-later
//! What only the main thread can do, which the test harness doesn't give:
//! this program is its own harness. It makes no tap and posts no events.
#![allow(unsafe_code, clippy::unwrap_used, reason = "a throwaway probe")]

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
    probe::run(&mut layout);
    Err("throwaway: fails to show its output".into())
}

/// Times a refresh, and switches the keyboard layout, on CI's Mac only.
#[cfg(target_os = "macos")]
mod probe {
    use std::ffi::c_void;
    use std::ptr;
    use std::time::Instant;

    use hootkey_core::PhysicalKey;
    use hootkey_input::KeyboardLayout;
    use hootkey_input::mac::MacLayout;
    use objc2_core_foundation::{CFRunLoop, CFString, kCFRunLoopDefaultMode};
    use objc2_core_graphics::{CGEvent, CGEventSource, CGEventSourceStateID};

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn TISCreateInputSourceList(filter: *const c_void, all: u8) -> *const c_void;
        fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
        fn TISEnableInputSource(source: *const c_void) -> i32;
        fn TISSelectInputSource(source: *const c_void) -> i32;
        static kTISPropertyInputSourceID: *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, i: isize) -> *const c_void;
    }

    fn gives(state: Option<CGEventSourceStateID>) -> String {
        let source = state.and_then(CGEventSource::new);
        let e = CGEvent::new_keyboard_event(source.as_deref(), 0, true).unwrap();
        let (mut length, mut text) = (0, [0u16; 8]);
        // SAFETY: the buffer has the length passed.
        unsafe {
            CGEvent::keyboard_get_unicode_string(Some(&e), 8, &raw mut length, text.as_mut_ptr());
        }
        String::from_utf16_lossy(&text[..usize::try_from(length).unwrap().min(8)])
    }

    fn show(when: &str, layout: &mut MacLayout) {
        let private = Some(CGEventSourceStateID::Private);
        let first = (gives(None), gives(private));
        layout.refresh();
        let off = std::thread::spawn(|| gives(None)).join().unwrap();
        println!(
            "layout, {when}: a new A gives {first:?}, after a refresh {:?}, off the thread {off:?}, the label {:?}, rule {:?}",
            (gives(None), gives(private)),
            layout.label(PhysicalKey::KeyA),
            layout.check_text_rule(),
        );
    }

    fn select(id: &str) -> (i32, i32) {
        // SAFETY: on the main thread; the list is kept, so its sources live.
        unsafe {
            let list = TISCreateInputSourceList(ptr::null(), 1);
            for i in 0..CFArrayGetCount(list) {
                let source = CFArrayGetValueAtIndex(list, i);
                let name = TISGetInputSourceProperty(source, kTISPropertyInputSourceID);
                if !name.is_null() && (*name.cast::<CFString>()).to_string() == id {
                    return (TISEnableInputSource(source), TISSelectInputSource(source));
                }
            }
        }
        (-1, -1)
    }

    pub fn run(layout: &mut MacLayout) {
        for _ in 0..3 {
            let mut took: Vec<_> = (0..2_000)
                .map(|_| {
                    let start = Instant::now();
                    layout.refresh();
                    start.elapsed()
                })
                .collect();
            let first = took[0];
            took.sort_unstable();
            let (p50, p99, max) = (took[1_000], took[1_980], took[1_999]);
            println!("refresh: {p50:?} p50, {p99:?} p99, {max:?} max, {first:?} first");
        }
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        show("before", layout);
        for id in ["French", "Russian", "Thai", "US"] {
            let done = select(&format!("com.apple.keylayout.{id}"));
            show(&format!("{id} just selected {done:?}"), layout);
            // SAFETY: a constant of CoreFoundation's.
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 1.0, false);
            show(&format!("{id} after a second of the run loop"), layout);
        }
    }
}
