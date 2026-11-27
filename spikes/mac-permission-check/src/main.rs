// SPDX-License-Identifier: GPL-3.0-or-later
//! Checks whether macOS keeps an Accessibility grant when the app is rebuilt.
//!
//! `scripts/mac-build.sh` signs every build with the same self-signed
//! certificate, so every build has the same designated requirement, which is
//! what the Accessibility list matches. This app says whether it is trusted,
//! then proves it by asking the accessibility API for the Dock's role. It
//! prints only whether that worked, never names.
//!
//! Build it as an app, which asks for permissions as itself (a bare binary
//! started from a terminal asks as the terminal), and start it with open:
//!
//!   scripts/mac-dev.sh exec env HOOTKEY_CHECK_BUILD=1 bash scripts/mac-build.sh \
//!       --bundle --manifest-path spikes/mac-permission-check/Cargo.toml
//!   open -W -n --stdout "$(tty)" --stderr "$(tty)" out/macos/mac-permission-check.app
//!
//! `--args --prompt` asks macOS to show its Accessibility prompt if the app
//! isn't trusted yet. `HOOTKEY_CHECK_BUILD` is compiled in and printed, so a
//! rebuild with another value has different code, not just a new timestamp.
//!
//! Result, 2026-11-14, macOS 27.0.1 on an M1:
//! - Build 1 was granted Accessibility through the prompt.
//! - Build 2, with different code (CDHash 6075b688… against 3740f472…) and
//!   the same designated requirement, was still trusted, and the Dock
//!   answered for its role.
//! - Control: the same build re-signed ad hoc, whose requirement is only its
//!   CDHash, was untrusted, and the Dock refused it (kAXErrorAPIDisabled). So
//!   the certificate, not the bundle identifier, carries the grant.
//! - Asking for the focused app failed with kAXErrorCannotComplete in every
//!   case, trusted or not, so it proves nothing on its own.
//!
//! Again on macOS 27.2.1, the same day. Before updating, the grant had been
//! removed with `tccutil reset Accessibility dev.hootkey.mac-permission-check`:
//! - Build 2 was untrusted, as a reset app should be. TCC logged authValue=0,
//!   authReason=4 for it, so that is also what a reset looks like.
//! - Switched back on in System Settings, build 2 was trusted again.
//! - Build 3, with different code again (CDHash e5d56726… against 6075b688…),
//!   was then still trusted, and the Dock answered. Rebuilds keep the grant on
//!   27.2.1 too.
//! - Whether a macOS update keeps a grant is untested: none existed across
//!   this one.

#[cfg(target_os = "macos")]
fn main() {
    let prompt = std::env::args().skip(1).any(|arg| arg == "--prompt");
    let build = option_env!("HOOTKEY_CHECK_BUILD").unwrap_or("unset");
    println!("build: {build}");
    match std::env::current_exe() {
        Ok(path) => println!("executable: {}", path.display()),
        Err(err) => println!("executable: unknown ({err})"),
    }

    let trusted = if prompt {
        ax::is_trusted_prompting()
    } else {
        ax::is_trusted()
    };
    println!(
        "accessibility trusted: {}",
        if trusted { "yes" } else { "no" }
    );

    // The Dock is always running and always answers, so its role is the proof.
    // The focused app is only reported: on macOS 27.0.1 asking for it gave
    // kAXErrorCannotComplete both trusted and untrusted.
    match dock_pid() {
        Some(pid) => report("the Dock's role", ax::role_status(pid)),
        None => println!("accessibility API, the Dock's role: not checked (no Dock found)"),
    }
    report("the focused app", ax::focused_application_status());

    if !trusted && !prompt {
        println!("to ask macOS for access, run it again with: --args --prompt");
    }
}

#[cfg(target_os = "macos")]
fn report(what: &str, status: i32) {
    let outcome = match status {
        ax::SUCCESS => "works".to_owned(),
        ax::API_DISABLED => "refused (kAXErrorAPIDisabled)".to_owned(),
        ax::CANNOT_COMPLETE => "failed (kAXErrorCannotComplete)".to_owned(),
        code => format!("error {code}"),
    };
    println!("accessibility API, {what}: {outcome}");
}

/// This user's Dock process.
#[cfg(target_os = "macos")]
fn dock_pid() -> Option<i32> {
    let uid = ax::current_uid().to_string();
    let output = std::process::Command::new("/usr/bin/pgrep")
        .args(["-x", "-U", &uid, "Dock"])
        .output()
        .ok()?;
    String::from_utf8(output.stdout)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("mac-permission-check only runs on macOS");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
mod ax {
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr;

    type CFTypeRef = *const c_void;

    /// `kAXErrorSuccess`.
    pub const SUCCESS: i32 = 0;
    /// `kAXErrorAPIDisabled`: the process isn't trusted for accessibility.
    pub const API_DISABLED: i32 = -25211;
    /// `kAXErrorCannotComplete`.
    pub const CANNOT_COMPLETE: i32 = -25204;
    /// `kCFStringEncodingUTF8`.
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFTypeRef;
        // Structs whose address is all that's needed.
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        fn CFDictionaryCreate(
            allocator: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFTypeRef;
        fn CFStringCreateWithCString(
            allocator: CFTypeRef,
            string: *const c_char,
            encoding: u32,
        ) -> CFTypeRef;
        fn CFRelease(object: CFTypeRef);
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kAXTrustedCheckOptionPrompt: CFTypeRef;
        fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> u8;
        fn AXUIElementCreateSystemWide() -> CFTypeRef;
        fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
        fn AXUIElementCopyAttributeValue(
            element: CFTypeRef,
            attribute: CFTypeRef,
            value: *mut CFTypeRef,
        ) -> i32;
    }

    unsafe extern "C" {
        safe fn getuid() -> u32;
    }

    pub fn current_uid() -> u32 {
        getuid()
    }

    pub fn is_trusted() -> bool {
        // SAFETY: takes no arguments and only reads this process's trust state.
        unsafe { AXIsProcessTrusted() != 0 }
    }

    /// Like [`is_trusted`], but macOS shows its prompt if the app isn't trusted.
    pub fn is_trusted_prompting() -> bool {
        // SAFETY: the key and value are CoreFoundation constants that live as
        // long as the process. The dictionary uses the CFType callbacks, so it
        // retains them, and it is released once, after its only use.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let options = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast(),
            );
            if options.is_null() {
                return AXIsProcessTrusted() != 0;
            }
            let trusted = AXIsProcessTrustedWithOptions(options) != 0;
            CFRelease(options);
            trusted
        }
    }

    /// The `AXError` from asking the system-wide element for the focused app.
    pub fn focused_application_status() -> i32 {
        // SAFETY: AXUIElementCreateSystemWide takes no arguments and returns
        // an owned element (or null), which copy_attribute_status consumes.
        unsafe { copy_attribute_status(AXUIElementCreateSystemWide(), c"AXFocusedApplication") }
    }

    /// The `AXError` from asking app `pid`'s element for its role.
    pub fn role_status(pid: i32) -> i32 {
        // SAFETY: AXUIElementCreateApplication takes any pid and returns an
        // owned element (or null), which copy_attribute_status consumes.
        unsafe { copy_attribute_status(AXUIElementCreateApplication(pid), c"AXRole") }
    }

    /// Copies `attribute` of `element`, discards the value, and returns the
    /// `AXError`, or `i32::MIN` if an object couldn't be created.
    ///
    /// # Safety
    ///
    /// `element` must be null or an owned `AXUIElementRef`; it is released.
    unsafe fn copy_attribute_status(element: CFTypeRef, attribute: &CStr) -> i32 {
        // SAFETY: `attribute` is NUL-terminated. Each object created or
        // received here is released exactly once, and only if it isn't null;
        // the value only exists if the call filled it in.
        unsafe {
            let name = CFStringCreateWithCString(ptr::null(), attribute.as_ptr(), UTF8);
            if element.is_null() || name.is_null() {
                for object in [element, name] {
                    if !object.is_null() {
                        CFRelease(object);
                    }
                }
                return i32::MIN;
            }
            let mut value: CFTypeRef = ptr::null();
            let status = AXUIElementCopyAttributeValue(element, name, &mut value);
            if !value.is_null() {
                CFRelease(value);
            }
            CFRelease(name);
            CFRelease(element);
            status
        }
    }
}
