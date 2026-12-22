// SPDX-License-Identifier: GPL-3.0-or-later
//! Throwaway: prints what macOS says the text of a key event is, on the main
//! thread and off it. It makes events and posts none. Fails, so that
//! scripts/test.sh shows its output.
#![allow(
    unsafe_code,
    clippy::unwrap_used,
    reason = "a throwaway probe of CoreGraphics' calls"
)]

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::ptr;
    use std::time::Instant;

    use hootkey_core::PhysicalKey;
    use hootkey_input::KeyboardLayout;
    use hootkey_input::mac::{MacKeyboard, MacLayout};
    use objc2_core_foundation::CFRetained;
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
    };

    unsafe extern "C" {
        fn CGEventCreateData(allocator: *const c_void, event: *const CGEvent) -> *const c_void;
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFRelease(object: *const c_void);
    }

    fn fresh(source: Option<&CGEventSource>, code: u16, down: bool) -> CFRetained<CGEvent> {
        CGEvent::new_keyboard_event(source, code, down).unwrap()
    }

    fn set(e: &CGEvent, text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the string is valid for the call, with that length.
        unsafe { CGEvent::keyboard_set_unicode_string(Some(e), units.len() as _, units.as_ptr()) };
    }

    /// The length macOS gives and what it wrote, with room for `max`.
    fn get(e: &CGEvent, max: usize) -> String {
        let mut length = 0;
        let mut text = [0xFFFFu16; 300];
        let to = if max == 0 {
            ptr::null_mut()
        } else {
            text.as_mut_ptr()
        };
        // SAFETY: the buffer has room for every `max` used here.
        unsafe { CGEvent::keyboard_get_unicode_string(Some(e), max as _, &raw mut length, to) };
        let wrote = text.iter().take_while(|&&u| u != 0xFFFF).count();
        let shown = String::from_utf16_lossy(&text[..wrote.min(12)]);
        format!("{length}:{wrote}:{shown:?}")
    }

    fn data(e: &CGEvent) -> String {
        // SAFETY: a live event; the data is read within its length, then
        // released.
        unsafe {
            let d = CGEventCreateData(ptr::null(), ptr::from_ref(e));
            if d.is_null() {
                return "none".into();
            }
            let n = usize::try_from(CFDataGetLength(d)).unwrap();
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(d), n).to_vec();
            CFRelease(d);
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            format!("{n} {hex}")
        }
    }

    fn cost(what: &str, mut f: impl FnMut()) {
        let mut took: Vec<_> = (0..2_000)
            .map(|_| {
                let start = Instant::now();
                f();
                start.elapsed()
            })
            .collect();
        let first = took[0];
        took.sort_unstable();
        println!(
            "  cost of {what}: first {first:?}, p50 {:?}, p99 {:?}",
            took[1_000], took[1_980]
        );
    }

    fn probe(thread: &str) {
        println!("== {thread}");
        let states = [
            None,
            Some(CGEventSourceStateID::Private),
            Some(CGEventSourceStateID::CombinedSessionState),
            Some(CGEventSourceStateID::HIDSystemState),
        ];
        for state in states {
            let source = state.and_then(CGEventSource::new);
            let texts: Vec<String> = [0x00, 0x01, 0x02, 0x31, 0x32, 0x0A, 0x24, 0x69]
                .iter()
                .map(|&c| format!("{c:#x}={}", get(&fresh(source.as_deref(), c, true), 256)))
                .collect();
            println!(
                "  fresh from {state:?} (made: {}): {}",
                source.is_some(),
                texts.join(" ")
            );
        }
        let e = fresh(None, 0, true);
        let field = |f| CGEvent::integer_value_field(Some(&e), f);
        println!(
            "  fresh A: pid {}, state {}, keyboard type {}, flags {:#x}; up {}; max 0 {}, 1 {}, 4 {}, 100 {}",
            field(CGEventField::EventSourceUnixProcessID),
            field(CGEventField::EventSourceStateID),
            field(CGEventField::KeyboardEventKeyboardType),
            CGEvent::flags(Some(&e)).0,
            get(&fresh(None, 0, false), 256),
            get(&e, 0),
            get(&e, 1),
            get(&e, 4),
            get(&e, 100),
        );
        for flags in [0, 0x100, 0x1_0000, 0x2_0002, 0x8_0020] {
            let e = fresh(None, 0, true);
            CGEvent::set_flags(Some(&e), CGEventFlags(flags));
            println!("  A with flags {flags:#x} set: {}", get(&e, 256));
        }
        let long = "x".repeat(200);
        for text in ["hello there", "é", "a", "", "\u{200B}\n", &long] {
            let e = fresh(None, 0, true);
            set(&e, text);
            let before = [0, 1, 4, 20, 100, 256].map(|max| get(&e, max)).join(" ");
            CGEvent::set_flags(Some(&e), CGEventFlags(0));
            let flagged = get(&e, 256);
            CGEvent::set_integer_value_field(Some(&e), CGEventField::EventSourceUnixProcessID, 42);
            let pid = get(&e, 256);
            let copy = CGEvent::new_copy(Some(&e)).map(|c| get(&c, 256));
            let shown: String = text.chars().take(12).collect();
            println!(
                "  set {shown:?}: max 0 1 4 20 100 256: {before}; flags 0: {flagged}; pid: {pid}; copy: {copy:?}"
            );
        }
        println!("  data, no text: {}", data(&fresh(None, 0, true)));
        for text in ["a", "hello"] {
            let e = fresh(None, 0, true);
            set(&e, text);
            println!("  data, {text:?}: {}", data(&e));
        }
        cost("making A", || drop(fresh(None, 0, true)));
        let (plain, text) = (fresh(None, 0, true), fresh(None, 0, true));
        set(&text, "hello there");
        cost("reading A's text", || drop(get(&plain, 256)));
        cost("reading a set text", || drop(get(&text, 256)));
    }

    pub fn run() {
        std::thread::spawn(|| probe("a thread of its own, first"))
            .join()
            .unwrap();
        probe("the main thread");
        let keyboard = MacKeyboard::new().unwrap();
        match MacLayout::new(keyboard.last_keyboard()) {
            Ok(layout) => {
                let shows = [PhysicalKey::KeyA, PhysicalKey::KeyD, PhysicalKey::Space]
                    .map(|k| layout.label(k));
                println!("the layout shows {shows:?}: {layout:?}");
            }
            Err(e) => println!("no layout: {e}"),
        }
        std::thread::spawn(|| probe("a thread of its own, after the layout"))
            .join()
            .unwrap();
    }
}
