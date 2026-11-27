// SPDX-License-Identifier: GPL-3.0-or-later
//! The few Carbon calls this needs, which objc2-carbon 0.3.2 doesn't bind.

use std::ffi::c_void;

type OSStatus = i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    static kTISPropertyInputSourceID: *const c_void;
    fn UCKeyTranslate(
        layout: *const c_void,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_length: usize,
        actual_length: *mut usize,
        unicode: *mut u16,
    ) -> OSStatus;
    fn LMGetKbdType() -> u8;
    fn KBGetLayoutType(keyboard_type: i16) -> u32;
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(object: *const c_void);
    fn CFStringGetCString(s: *const c_void, buffer: *mut u8, size: isize, encoding: u32) -> u8;
}

/// `kUCKeyActionDisplay`: what the key shows, not what it types.
const DISPLAY: u16 = 3;
/// `kUCKeyTranslateNoDeadKeysMask`.
const NO_DEAD_KEYS: u32 = 1;

pub fn secure_input() -> bool {
    // SAFETY: takes nothing and reads a flag.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// `"ISO "`, `"ANSI"` or `"JIS "`, for the keyboard last typed on.
pub fn keyboard_kind() -> String {
    layout_kind(i16::from(keyboard_type()))
}

/// The keyboard type of the keyboard last typed on (`LMGetKbdType`).
pub fn keyboard_type() -> u8 {
    // SAFETY: takes nothing and returns a plain value.
    unsafe { LMGetKbdType() }
}

/// `"ISO "`, `"ANSI"` or `"JIS "` for a keyboard type.
pub fn layout_kind(keyboard_type: i16) -> String {
    // SAFETY: takes and returns plain values.
    let kind = unsafe { KBGetLayoutType(keyboard_type) };
    String::from_utf8_lossy(&kind.to_be_bytes()).into_owned()
}

/// The current layout, for asking what its keys show.
pub struct Layout {
    source: *const c_void,
    data: *const c_void,
    pub id: String,
}

impl Layout {
    pub fn current() -> Option<Self> {
        // SAFETY: the copy is released in drop; the properties belong to it
        // and live as long as it does.
        unsafe {
            let source = TISCopyCurrentKeyboardLayoutInputSource();
            if source.is_null() {
                return None;
            }
            let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
            let name = TISGetInputSourceProperty(source, kTISPropertyInputSourceID);
            let mut buffer = [0u8; 256];
            let id = if !name.is_null()
                && CFStringGetCString(name, buffer.as_mut_ptr(), 256, 0x0800_0100) != 0
            {
                let end = buffer.iter().position(|&b| b == 0).unwrap_or(0);
                String::from_utf8_lossy(&buffer[..end]).into_owned()
            } else {
                String::new()
            };
            let out = Self { source, data, id };
            (!data.is_null()).then_some(out)
        }
    }

    /// What key `code` shows with no modifiers.
    pub fn glyph(&self, code: u16) -> String {
        let mut dead = 0u32;
        let mut length = 0usize;
        let mut text = [0u16; 4];
        // SAFETY: the layout data is a UCKeyboardLayout that outlives the
        // call, and the buffers have the lengths passed.
        let status = unsafe {
            UCKeyTranslate(
                CFDataGetBytePtr(self.data).cast(),
                code,
                DISPLAY,
                0,
                u32::from(LMGetKbdType()),
                NO_DEAD_KEYS,
                &raw mut dead,
                text.len(),
                &raw mut length,
                text.as_mut_ptr(),
            )
        };
        if status != 0 {
            return format!("error {status}");
        }
        String::from_utf16_lossy(&text[..length.min(4)])
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        // SAFETY: copied in `current`, released once.
        unsafe { CFRelease(self.source) };
    }
}
