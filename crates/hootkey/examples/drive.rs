// SPDX-License-Identifier: GPL-3.0-or-later
//! M3 step 7's run driver, for `scripts/measure-run.sh`: it presses the
//! hotkey and the labels with injected events, against a Hootkey started
//! with `--measure`, as `scripts/check-run.ps1` does on Windows.
//!
//!   drive check                 Accessibility, the lock, the displays, Hootkey
//!   drive tree APP [DEPTH]      roles and frames in APP's windows, no text
//!   drive run [options]         the run (see `run`'s options below)
//!   drive ends [--out FILE]     what ends a hint session (D-064)
//!   drive place APP DISPLAY     APP's main window filling DISPLAY, in front
//!
//! A process started from a shell gets the shell's app's permissions, and
//! Claude Code's has no Accessibility, so this is built as an app of its
//! own, `drive.app` (`dev.hootkey.drive`), allowed under Accessibility once,
//! and started with `open`:
//!
//!   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release -p hootkey --example drive
//!
//! It prints and records executable names, roles, counts, positions and
//! times: never titles, names or text. What text it reads stays in memory:
//! its own files' and folders' names, and whether Claude's message box
//! holds a word.

#![allow(
    unsafe_code,
    reason = "accessibility calls, the window list and the tap list, on the Mac"
)]

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("this example runs on the Mac only");
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    mac::main()
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::{BTreeMap, HashSet};
    use std::ffi::c_void;
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::ptr::{self, NonNull};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread::{self, sleep};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use hootkey_input::mackeys;
    use objc2::MainThreadMarker;
    use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
    use objc2_core_foundation::{
        CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize,
    };
    use objc2_core_graphics::{
        CGEvent, CGEventFlags, CGEventTapInformation, CGEventTapLocation, CGEventTapOptions,
        CGEventType, CGGetEventTapList, CGMouseButton, CGScrollEventUnit,
        CGSessionCopyCurrentDictionary, CGWindowListCopyWindowInfo, CGWindowListOption,
        kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
    };
    use serde_json::{Value, json};

    const USAGE: &str = "usage: drive check | tree APP [DEPTH] | run [--minutes M] [--apps finder,chrome,claude] [--displays 2,1] [--latency N] [--pages DIR] [--reporter FILE] [--out FILE] | ends [--out FILE] | place BUNDLE_ID DISPLAY";

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let result = match args.first().map(String::as_str) {
            Some("check") => check(),
            Some("tree") => tree(&args[1..]),
            Some("run") => run(&args[1..]),
            Some("ends") => ends(&args[1..]),
            Some("place") => place_app(&args[1..]),
            _ => Err(USAGE.to_string()),
        };
        // Whatever happened, no modifier stays down.
        release_modifiers();
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("drive: {e}");
                ExitCode::FAILURE
            }
        }
    }

    // --- Geometry -----------------------------------------------------------

    /// A box in global points, from the top left of the main display.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Frame {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    impl Frame {
        /// Whether two frames overlap.
        fn meets(&self, o: &Frame) -> bool {
            self.x < o.x + o.w
                && o.x < self.x + self.w
                && self.y < o.y + o.h
                && o.y < self.y + self.h
        }

        fn centre(&self) -> (f64, f64) {
            (self.x + self.w / 2.0, self.y + self.h / 2.0)
        }

        fn inside(&self, other: &Frame) -> bool {
            self.x >= other.x - 0.5
                && self.y >= other.y - 0.5
                && self.x + self.w <= other.x + other.w + 0.5
                && self.y + self.h <= other.y + other.h + 0.5
        }

        fn json(&self) -> Value {
            json!([r1(self.x), r1(self.y), r1(self.w), r1(self.h)])
        }
    }

    fn r1(v: f64) -> f64 {
        (v * 10.0).round() / 10.0
    }

    #[derive(Clone, Debug)]
    struct Display {
        id: u32,
        frame: Frame,
        scale: f64,
    }

    fn displays() -> Result<Vec<Display>, String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        Ok(hootkey_overlay::mac::monitors(mtm)
            .into_iter()
            .map(|m| Display {
                id: m.id.0,
                frame: Frame {
                    x: m.origin.x,
                    y: m.origin.y,
                    w: f64::from(m.size_px.0) / m.px_per_global,
                    h: f64::from(m.size_px.1) / m.px_per_global,
                },
                scale: m.px_per_global,
            })
            .collect())
    }

    // --- Accessibility ------------------------------------------------------

    /// An accessibility element.
    struct El(CFRetained<AXUIElement>);

    fn cfstr(s: &str) -> CFRetained<CFString> {
        CFString::from_str(s)
    }

    fn trusted() -> bool {
        // SAFETY: takes nothing and reads a permission.
        unsafe { objc2_application_services::AXIsProcessTrusted() }
    }

    /// Asks macOS to list this app under Accessibility, switched off.
    fn ask_for_trust() -> bool {
        // SAFETY: a CFString constant that lives as long as the process.
        let prompt: &CFString = unsafe { objc2_application_services::kAXTrustedCheckOptionPrompt };
        let options =
            CFDictionary::<CFString, CFBoolean>::from_slices(&[prompt], &[CFBoolean::new(true)]);
        // SAFETY: the options hold the prompt key with a CFBoolean.
        unsafe {
            objc2_application_services::AXIsProcessTrustedWithOptions(Some(options.as_opaque()))
        }
    }

    impl El {
        fn app(pid: i32) -> El {
            // SAFETY: any pid is allowed; calls fail if there's no such app.
            El(unsafe { AXUIElement::new_application(pid) })
        }

        fn system() -> El {
            // SAFETY: takes no arguments.
            El(unsafe { AXUIElement::new_system_wide() })
        }

        fn get(&self, name: &str) -> Option<CFRetained<CFType>> {
            let mut value: *const CFType = ptr::null();
            // SAFETY: `value` outlives the call.
            let status = unsafe {
                self.0
                    .copy_attribute_value(&cfstr(name), NonNull::from(&mut value))
            };
            if status != AXError::Success {
                return None;
            }
            let value = NonNull::new(value.cast_mut())?;
            // SAFETY: after success, a copy call returns a value we own.
            Some(unsafe { CFRetained::from_raw(value) })
        }

        fn string(&self, name: &str) -> Option<String> {
            self.get(name)?
                .downcast_ref::<CFString>()
                .map(ToString::to_string)
        }

        fn boolean(&self, name: &str) -> Option<bool> {
            self.get(name)?
                .downcast_ref::<CFBoolean>()
                .map(CFBoolean::as_bool)
        }

        fn el(&self, name: &str) -> Option<El> {
            self.get(name)?.downcast::<AXUIElement>().ok().map(El)
        }

        fn els(&self, name: &str) -> Vec<El> {
            let Some(v) = self.get(name) else {
                return Vec::new();
            };
            let Some(array) = v.downcast_ref::<CFArray>() else {
                return Vec::new();
            };
            // SAFETY: an AX array holds CF objects, all of them CFTypes.
            let array = unsafe { &*ptr::from_ref(array).cast::<CFArray<CFType>>() };
            array
                .to_vec()
                .into_iter()
                .filter_map(|e| e.downcast::<AXUIElement>().ok().map(El))
                .collect()
        }

        fn children(&self) -> Vec<El> {
            self.els("AXChildren")
        }

        fn role(&self) -> String {
            self.string("AXRole").unwrap_or_default()
        }

        fn subrole(&self) -> Option<String> {
            self.string("AXSubrole")
        }

        fn frame(&self) -> Option<Frame> {
            let p = point(&*self.get("AXPosition")?)?;
            let s = size(&*self.get("AXSize")?)?;
            Some(Frame {
                x: p.x,
                y: p.y,
                w: s.width,
                h: s.height,
            })
        }

        fn pid(&self) -> Option<i32> {
            let mut pid = 0;
            // SAFETY: `pid` outlives the call, which sends no message.
            let status = unsafe { self.0.pid(NonNull::from(&mut pid)) };
            (status == AXError::Success).then_some(pid)
        }

        fn set(&self, name: &str, value: &CFType) -> bool {
            // SAFETY: the attributes set here take the type given.
            unsafe { self.0.set_attribute_value(&cfstr(name), value) == AXError::Success }
        }

        fn set_bool(&self, name: &str, on: bool) -> bool {
            self.set(name, CFBoolean::new(on))
        }

        fn set_frame(&self, f: Frame) -> bool {
            let mut p = CGPoint { x: f.x, y: f.y };
            let mut s = CGSize {
                width: f.w,
                height: f.h,
            };
            // SAFETY: each pointer is to the type named beside it.
            let (pv, sv) = unsafe {
                (
                    AXValue::new(AXValueType::CGPoint, NonNull::from(&mut p).cast::<c_void>()),
                    AXValue::new(AXValueType::CGSize, NonNull::from(&mut s).cast::<c_void>()),
                )
            };
            let (Some(pv), Some(sv)) = (pv, sv) else {
                return false;
            };
            // Position, size, then position again: a window moved to
            // another display may be resized or pushed back once there.
            let a = self.set("AXPosition", &pv);
            let b = self.set("AXSize", &sv);
            let c = self.set("AXPosition", &pv);
            a && b && c
        }

        fn act(&self, action: &str) -> bool {
            // SAFETY: a plain action on a live element.
            unsafe { self.0.perform_action(&cfstr(action)) == AXError::Success }
        }

        fn actions(&self) -> Vec<String> {
            let mut names: *const CFArray = ptr::null();
            // SAFETY: `names` outlives the call.
            let status = unsafe { self.0.copy_action_names(NonNull::from(&mut names)) };
            let Some(names) = NonNull::new(names.cast_mut()) else {
                return Vec::new();
            };
            // SAFETY: after success, a copy call returns a value we own.
            let names: CFRetained<CFArray> = unsafe { CFRetained::from_raw(names) };
            if status != AXError::Success {
                return Vec::new();
            }
            // SAFETY: an array of action names, all CFStrings.
            let names = unsafe { &*ptr::from_ref(&*names).cast::<CFArray<CFType>>() };
            names
                .to_vec()
                .iter()
                .filter_map(|n| n.downcast_ref::<CFString>().map(ToString::to_string))
                .collect()
        }

        /// The element at a point, among this app's windows.
        fn at(&self, (x, y): (f64, f64)) -> Option<El> {
            let mut element: *const AXUIElement = ptr::null();
            // SAFETY: `element` outlives the call.
            let status = unsafe {
                self.0
                    .copy_element_at_position(x as f32, y as f32, NonNull::from(&mut element))
            };
            if status != AXError::Success {
                return None;
            }
            let element = NonNull::new(element.cast_mut())?;
            // SAFETY: after success, a copy call returns a value we own.
            Some(El(unsafe { CFRetained::from_raw(element) }))
        }

        fn same(&self, other: &El) -> bool {
            let a: &CFType = &self.0;
            let b: &CFType = &other.0;
            a == b
        }

        /// The first element below this one, depth first, that `wanted`
        /// takes, looking at no more than `limit` elements.
        fn find(&self, limit: usize, wanted: &mut dyn FnMut(&El) -> bool) -> Option<El> {
            let mut stack = self.children();
            stack.reverse();
            let mut seen = 0;
            while let Some(e) = stack.pop() {
                seen += 1;
                if seen > limit {
                    return None;
                }
                if wanted(&e) {
                    return Some(e);
                }
                let mut kids = e.children();
                kids.reverse();
                stack.extend(kids);
            }
            None
        }
    }

    fn point(v: &CFType) -> Option<CGPoint> {
        let v = v.downcast_ref::<AXValue>()?;
        let mut out = CGPoint { x: 0.0, y: 0.0 };
        // SAFETY: the pointer is to a CGPoint, the type asked for; the call
        // returns false for another type.
        let ok = unsafe {
            v.value(
                AXValueType::CGPoint,
                NonNull::from(&mut out).cast::<c_void>(),
            )
        };
        ok.then_some(out)
    }

    fn size(v: &CFType) -> Option<CGSize> {
        let v = v.downcast_ref::<AXValue>()?;
        let mut out = CGSize {
            width: 0.0,
            height: 0.0,
        };
        // SAFETY: as in `point`, with a CGSize.
        let ok = unsafe {
            v.value(
                AXValueType::CGSize,
                NonNull::from(&mut out).cast::<c_void>(),
            )
        };
        ok.then_some(out)
    }

    /// The process of the front app.
    fn front_pid() -> Option<i32> {
        El::system().el("AXFocusedApplication")?.pid()
    }

    // --- The window list ----------------------------------------------------

    /// The layer of open menus, as `hootkey-a11y` has it.
    const MENU_LAYER: i64 = 101;

    #[derive(Clone, Debug)]
    struct Listed {
        pid: i32,
        layer: i64,
        alpha: f64,
        frame: Frame,
    }

    /// The on-screen windows, topmost first.
    fn windows() -> Vec<Listed> {
        let option =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let Some(list) = CGWindowListCopyWindowInfo(option, 0) else {
            return Vec::new();
        };
        // SAFETY: documented as an array of dictionaries with CFString keys.
        let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
            unsafe { CFRetained::cast_unchecked(list) };
        // SAFETY: CoreGraphics' window list keys, constant for the process.
        let (k_pid, k_layer, k_bounds, k_alpha) = unsafe {
            (
                kCGWindowOwnerPID,
                kCGWindowLayer,
                kCGWindowBounds,
                kCGWindowAlpha,
            )
        };
        let num = |d: &CFDictionary<CFString, CFType>, k: &CFString| {
            d.get(k)?.downcast_ref::<CFNumber>()?.as_f64()
        };
        let edges = ["X", "Y", "Width", "Height"].map(CFString::from_static_str);
        let mut out = Vec::new();
        for d in list.iter() {
            let (Some(pid), Some(layer)) = (num(&d, k_pid), num(&d, k_layer)) else {
                continue;
            };
            let Some(b) = d.get(k_bounds) else { continue };
            let Some(b) = b.downcast_ref::<CFDictionary>() else {
                continue;
            };
            // SAFETY: the bounds are a dictionary with CFString keys.
            let b = unsafe { &*ptr::from_ref(b).cast::<CFDictionary<CFString, CFType>>() };
            let [x, y, w, h] = edges.each_ref().map(|k| num(b, k).unwrap_or(0.0));
            out.push(Listed {
                pid: pid as i32,
                layer: layer as i64,
                alpha: num(&d, k_alpha).unwrap_or(1.0),
                frame: Frame { x, y, w, h },
            });
        }
        out
    }

    fn exe(pid: i32) -> String {
        hootkey_a11y::mac::exe_of(pid)
    }

    /// Whether the screen is locked: the session says so.
    fn locked() -> bool {
        let Some(d) = CGSessionCopyCurrentDictionary() else {
            return false;
        };
        // SAFETY: the session dictionary has CFString keys.
        let d: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(d) };
        let key = CFString::from_static_str("CGSSessionScreenIsLocked");
        d.get(&key).is_some_and(|v| {
            v.downcast_ref::<CFBoolean>()
                .is_some_and(CFBoolean::as_bool)
                || v.downcast_ref::<CFNumber>()
                    .and_then(CFNumber::as_i64)
                    .is_some_and(|n| n != 0)
        })
    }

    /// Hootkey's process, by its panels in the window list.
    /// Visible windows above the apps' own and below the Dock's layer,
    /// such as a system alert (layer 8), over an area. Hootkey rightly
    /// leaves out what they cover, so a target under one tests nothing.
    fn above_apps(area: Frame) -> Vec<Listed> {
        windows()
            .into_iter()
            .filter(|w| w.layer > 0 && w.layer < 20 && w.alpha > 0.0 && w.frame.meets(&area))
            .collect()
    }

    /// Hootkey's keyboard tap (its active one; the click watch only
    /// listens), from the system's list: whether it is on, and the list's
    /// largest latency for it, in ms. That isn't the tap's own time: in
    /// daily use it read 7 to 22 s, as min, average and max at once, and
    /// the same to 0.2 ms for another app's tap, so it looks like the age
    /// of a recent event since its timestamp. Hootkey's log has its own.
    fn hootkey_tap(pid: i32) -> Option<(bool, f64)> {
        let mut n = 0u32;
        // SAFETY: a null list with a maximum of 0 asks for the count only.
        unsafe { CGGetEventTapList(0, ptr::null_mut(), &mut n) };
        // SAFETY: a plain C struct of numbers and a bool, for which zero
        // is valid.
        let mut list = vec![unsafe { std::mem::zeroed::<CGEventTapInformation>() }; n as usize];
        // SAFETY: the list has room for `n` entries.
        unsafe { CGGetEventTapList(n, list.as_mut_ptr(), &mut n) };
        list.truncate(n as usize);
        list.iter()
            .find(|t| t.tappingProcess == pid && t.options == CGEventTapOptions::Default)
            .map(|t| (t.enabled, f64::from(t.maxUsecLatency) / 1000.0))
    }

    /// Times a label key wasn't typed because Hootkey's tap was off.
    static TAP_OFF: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn hootkey_pid() -> Option<i32> {
        windows()
            .iter()
            .find(|w| w.layer == 1000 && exe(w.pid) == "hootkey")
            .map(|w| w.pid)
    }

    // --- Injected input -----------------------------------------------------

    /// `NX_NONCOALSESCEDMASK`, which real key events carry.
    const NON_COALESCED: u64 = 0x100;
    const SPACE: u16 = mackeys::SPACE;
    const KEY_A: u16 = 0x00;
    const ESCAPE: u16 = 0x35;

    /// A modifier key on the left: its key code and the flags it adds,
    /// generic and device-dependent (the latter is what Hootkey's tap reads).
    #[derive(Clone, Copy, Debug)]
    struct Modifier {
        code: u16,
        flags: u64,
    }

    fn modifier(code: u16, generic: CGEventFlags) -> Modifier {
        let device = mackeys::modifier(code).map_or(0, |m| m.device_flag);
        Modifier {
            code,
            flags: generic.0 | device,
        }
    }

    fn command() -> Modifier {
        modifier(0x37, CGEventFlags::MaskCommand)
    }
    fn shift() -> Modifier {
        modifier(0x38, CGEventFlags::MaskShift)
    }
    fn control() -> Modifier {
        modifier(0x3B, CGEventFlags::MaskControl)
    }
    fn option() -> Modifier {
        modifier(0x3A, CGEventFlags::MaskAlternate)
    }

    fn post(e: &CGEvent) {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(e));
    }

    fn key_event(code: u16, down: bool, flags: u64) {
        if let Some(e) = CGEvent::new_keyboard_event(None, code, down) {
            CGEvent::set_flags(Some(&e), CGEventFlags(flags | NON_COALESCED));
            post(&e);
        }
    }

    /// A modifier's change, as the keyboard sends it: flags changed, with
    /// the flags after it.
    fn modifier_event(m: Modifier, down: bool, flags_after: u64) {
        if let Some(e) = CGEvent::new_keyboard_event(None, m.code, down) {
            CGEvent::set_type(Some(&e), CGEventType::FlagsChanged);
            CGEvent::set_flags(Some(&e), CGEventFlags(flags_after | NON_COALESCED));
            post(&e);
        }
    }

    fn release_modifiers() {
        for m in [command(), shift(), control(), option()] {
            if CGEventSourceKey::down(m.code) {
                modifier_event(m, false, 0);
            }
        }
    }

    /// Whether the system sees a key as down.
    struct CGEventSourceKey;
    impl CGEventSourceKey {
        fn down(code: u16) -> bool {
            objc2_core_graphics::CGEventSource::key_state(
                objc2_core_graphics::CGEventSourceStateID::HIDSystemState,
                code,
            )
        }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Waits, up to 300 ms, until the system sees a modifier as down or
    /// up. When Space comes, Hootkey's grab asks the system whether the
    /// hotkey's modifiers are down, and an injected change can reach it
    /// after the key: then the hotkey is missed and Space goes on.
    fn settle(m: Modifier, down: bool) {
        let _ = wait_for(ms(300), || {
            (CGEventSourceKey::down(m.code) == down).then_some(())
        });
    }

    /// Caps Lock while Hootkey has it as F18 (D-072). An injected key never
    /// passes through the remap, but Hootkey's tap takes F18 for Caps Lock
    /// all the same.
    const F18: u16 = hootkey_input::macremap::KVK_F18;

    /// Whether Hootkey's config has Caps Lock as the hotkey, its default
    /// since D-072, rather than ⌘⇧Space, the default before. Read once.
    fn hotkey_is_caps_lock() -> bool {
        static CAPS_LOCK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *CAPS_LOCK.get_or_init(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            let config = Path::new(&home).join("Library/Application Support/Hootkey/config.toml");
            let text = fs::read_to_string(config).unwrap_or_default();
            // Read as the app reads it, so quotes and comments don't matter.
            let hotkey = text
                .parse::<toml::Table>()
                .ok()
                .and_then(|t| t.get("hotkey")?.as_str().map(str::to_owned));
            // No file, no line, or a file that doesn't parse: the default,
            // as the app falls back to it.
            hotkey.is_none_or(|h| h.trim().eq_ignore_ascii_case("CapsLock"))
        })
    }

    /// Hootkey's hotkey: Caps Lock, as F18, or ⌘⇧Space, by its config.
    fn hotkey() {
        if hotkey_is_caps_lock() {
            key_event(F18, true, 0);
            sleep(ms(25));
            key_event(F18, false, 0);
            return;
        }
        let (c, s) = (command(), shift());
        modifier_event(c, true, c.flags);
        settle(c, true);
        sleep(ms(12));
        modifier_event(s, true, c.flags | s.flags);
        settle(s, true);
        sleep(ms(12));
        key_event(SPACE, true, c.flags | s.flags);
        sleep(ms(25));
        key_event(SPACE, false, c.flags | s.flags);
        sleep(ms(12));
        modifier_event(s, false, c.flags);
        settle(s, false);
        sleep(ms(12));
        modifier_event(c, false, 0);
        settle(c, false);
    }

    /// A key, with a modifier held around it if one is given.
    fn press(code: u16, held: Option<Modifier>) {
        let flags = held.map_or(0, |m| m.flags);
        if let Some(m) = held {
            modifier_event(m, true, m.flags);
            settle(m, true);
            sleep(ms(15));
        }
        key_event(code, true, flags);
        sleep(ms(25));
        key_event(code, false, flags);
        if let Some(m) = held {
            sleep(ms(15));
            modifier_event(m, false, 0);
            settle(m, false);
        }
    }

    fn cursor() -> (f64, f64) {
        CGEvent::new(None).map_or((0.0, 0.0), |e| {
            let p = CGEvent::location(Some(&e));
            (p.x, p.y)
        })
    }

    /// Moves the cursor and waits until it is there, for up to 200 ms.
    fn move_cursor((x, y): (f64, f64)) {
        let at = CGPoint { x, y };
        if let Some(e) =
            CGEvent::new_mouse_event(None, CGEventType::MouseMoved, at, CGMouseButton::Left)
        {
            post(&e);
        }
        let start = Instant::now();
        while start.elapsed() < ms(200) {
            let (cx, cy) = cursor();
            if (cx - x).abs() <= 0.5 && (cy - y).abs() <= 0.5 {
                return;
            }
            sleep(ms(2));
        }
    }

    /// The first value `f` gives within `limit`, polling every 10 ms.
    fn wait_for<T>(limit: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
        let start = Instant::now();
        loop {
            if let Some(v) = f() {
                return Some(v);
            }
            if start.elapsed() >= limit {
                return None;
            }
            sleep(ms(10));
        }
    }

    // --- Hootkey's invoke log ----------------------------------------------

    fn invokes_path() -> PathBuf {
        let home = std::env::var_os("HOME").unwrap_or_default();
        Path::new(&home).join("Library/Logs/Hootkey/invokes.jsonl")
    }

    fn log_len() -> u64 {
        fs::metadata(invokes_path()).map_or(0, |m| m.len())
    }

    fn log_since(offset: u64) -> Vec<Value> {
        let Ok(mut f) = fs::File::open(invokes_path()) else {
            return Vec::new();
        };
        let mut text = String::new();
        if f.seek(SeekFrom::Start(offset)).is_err() || f.read_to_string(&mut text).is_err() {
            return Vec::new();
        }
        text.lines()
            .filter_map(|l| serde_json::from_str(l.trim()).ok())
            .collect()
    }

    // --- check and tree -----------------------------------------------------

    fn check() -> Result<(), String> {
        let ok = trusted();
        println!(
            "Accessibility: {}",
            if ok { "allowed" } else { "NOT allowed" }
        );
        if !ok {
            ask_for_trust();
            println!(
                "drive.app is now listed under System Settings, Privacy & Security, Accessibility: switch it on there."
            );
        }
        println!("locked: {}", locked());
        for d in displays()? {
            println!(
                "display {}: {}x{} pt at ({}, {}), {}x",
                d.id, d.frame.w, d.frame.h, d.frame.x, d.frame.y, d.scale
            );
        }
        match hootkey_pid() {
            Some(pid) => println!("Hootkey: running, pid {pid}"),
            None => println!("Hootkey: no panels in the window list"),
        }
        if let Some(pid) = front_pid() {
            println!("front app: {}", exe(pid));
        }
        Ok(())
    }

    /// The roles, frames and click actions in an app's on-screen windows,
    /// without any text: lengths only.
    fn tree(args: &[String]) -> Result<(), String> {
        let name = args.first().ok_or(USAGE)?;
        let depth: usize = args.get(1).and_then(|d| d.parse().ok()).unwrap_or(12);
        if !trusted() {
            return Err("not allowed under Accessibility".into());
        }
        let pids: Vec<i32> = {
            let mut seen = HashSet::new();
            windows()
                .iter()
                .filter(|w| w.layer == 0 && exe(w.pid) == *name)
                .filter(|w| seen.insert(w.pid))
                .map(|w| w.pid)
                .collect()
        };
        if pids.is_empty() {
            return Err(format!("no on-screen window of {name}"));
        }
        for pid in pids {
            let app = El::app(pid);
            for (i, w) in app.els("AXWindows").iter().enumerate() {
                println!("{name} pid {pid}, window {i}:");
                print_tree(w, 0, depth);
            }
        }
        Ok(())
    }

    fn print_tree(e: &El, level: usize, depth: usize) {
        let role = e.role();
        let mut line = format!("{}{}", "  ".repeat(level), role);
        if let Some(s) = e.subrole() {
            line += &format!(" ({s})");
        }
        if let Some(f) = e.frame() {
            line += &format!(" [{:.0} {:.0} {:.0}x{:.0}]", f.x, f.y, f.w, f.h);
        }
        let acts: Vec<String> = e
            .actions()
            .into_iter()
            .filter(|a| matches!(a.as_str(), "AXPress" | "AXOpen" | "AXConfirm" | "AXPick"))
            .collect();
        if !acts.is_empty() {
            line += &format!(" {}", acts.join(","));
        }
        for flag in ["AXSelected", "AXFocused", "AXEnabled"] {
            if let Some(v) = e.boolean(flag)
                && v != (flag == "AXEnabled")
            {
                line += &format!(" {flag}={v}");
            }
        }
        // Text by its length only.
        for text in ["AXTitle", "AXDescription", "AXValue", "AXDOMIdentifier"] {
            if let Some(s) = e.string(text)
                && !s.is_empty()
            {
                line += &format!(" {}:{}", text[2..].to_lowercase(), s.chars().count());
            }
        }
        let kids = e.children();
        if !kids.is_empty() {
            line += &format!(" ({} children)", kids.len());
        }
        println!("{line}");
        if level < depth {
            for k in &kids {
                print_tree(k, level + 1, depth);
            }
        }
    }

    // --- run: options -------------------------------------------------------

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum App {
        Finder,
        Chrome,
        Claude,
    }

    impl App {
        fn name(self) -> &'static str {
            match self {
                App::Finder => "finder",
                App::Chrome => "chrome",
                App::Claude => "claude",
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Action {
        Click,
        RightClick,
        DoubleClick,
        Move,
    }

    impl Action {
        const ALL: [Action; 4] = [
            Action::Click,
            Action::RightClick,
            Action::DoubleClick,
            Action::Move,
        ];

        fn name(self) -> &'static str {
            match self {
                Action::Click => "click",
                Action::RightClick => "right_click",
                Action::DoubleClick => "double_click",
                Action::Move => "move",
            }
        }

        /// The default action modifiers: none, ⇧, ⌃, ⌥.
        fn held(self) -> Option<Modifier> {
            match self {
                Action::Click => None,
                Action::RightClick => Some(shift()),
                Action::DoubleClick => Some(control()),
                Action::Move => Some(option()),
            }
        }
    }

    struct Options {
        minutes: f64,
        apps: Vec<App>,
        displays: Vec<u32>,
        latency: u32,
        pages: Option<PathBuf>,
        reporter: Option<PathBuf>,
        out: PathBuf,
    }

    fn options(args: &[String]) -> Result<Options, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut o = Options {
            minutes: 0.0,
            apps: vec![App::Finder, App::Chrome, App::Claude],
            displays: Vec::new(),
            latency: 5,
            pages: None,
            reporter: None,
            out: std::env::temp_dir().join(format!("hootkey-drive-{stamp}.jsonl")),
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut value = || it.next().cloned().ok_or(format!("{a} needs a value"));
            match a.as_str() {
                "--minutes" => o.minutes = value()?.parse().map_err(|_| "--minutes: a number")?,
                "--latency" => o.latency = value()?.parse().map_err(|_| "--latency: a number")?,
                "--apps" => {
                    o.apps = value()?
                        .split(',')
                        .map(|s| match s {
                            "finder" => Ok(App::Finder),
                            "chrome" => Ok(App::Chrome),
                            "claude" => Ok(App::Claude),
                            other => Err(format!("unknown app {other}")),
                        })
                        .collect::<Result<_, _>>()?;
                }
                "--displays" => {
                    o.displays = value()?
                        .split(',')
                        .map(|s| s.parse().map_err(|_| format!("bad display {s}")))
                        .collect::<Result<_, _>>()?;
                }
                "--pages" => o.pages = Some(PathBuf::from(value()?)),
                "--reporter" => o.reporter = Some(PathBuf::from(value()?)),
                "--out" => o.out = PathBuf::from(value()?),
                other => return Err(format!("unknown option {other}\n{USAGE}")),
            }
        }
        Ok(o)
    }

    // --- run: one invoke ----------------------------------------------------

    /// What an invoke did.
    struct Invoked {
        /// The invoke's line in `invokes.jsonl`.
        record: Option<Value>,
        keys: u32,
        acted: bool,
        /// Where the cursor ended.
        landed: (f64, f64),
    }

    /// Hootkey must still be up, and the screen unlocked, before any key
    /// is pressed: otherwise the keys would reach the app in front.
    fn safe_to_press() -> Result<(), String> {
        if locked() {
            return Err("the screen is locked".into());
        }
        if hootkey_pid().is_none() {
            return Err("Hootkey is no longer running".into());
        }
        Ok(())
    }

    /// The cursor a few points from the target's centre, the hotkey, then
    /// the first label's key, with the action's modifier, until it acts.
    /// Label 0 goes to the element nearest the cursor: a, aa or aaa, by how
    /// many hints there are.
    fn invoke(target: Frame, action: Action) -> Result<Invoked, String> {
        safe_to_press()?;
        let (cx, cy) = target.centre();
        let start = (
            (cx + (target.w / 4.0).floor().min(3.0)).round(),
            (cy + (target.h / 4.0).floor().min(2.0)).round(),
        );
        move_cursor(start);
        sleep(ms(150));
        let from = log_len();
        hotkey();
        sleep(ms(350));
        let mut keys = 0;
        let mut acted = false;
        while !acted && keys < 3 {
            // A key Hootkey's tap doesn't see goes to the app in front.
            let pid = hootkey_pid().ok_or("Hootkey is no longer running")?;
            if wait_for(ms(500), || hootkey_tap(pid).filter(|t| t.0).map(|_| ())).is_none() {
                TAP_OFF.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Err(
                    "Hootkey's keyboard tap is off with hints up; not typing a label".into(),
                );
            }
            press(KEY_A, action.held());
            keys += 1;
            acted = wait_for(ms(250), || {
                let (x, y) = cursor();
                ((x - start.0).abs() > 0.5 || (y - start.1).abs() > 0.5 || log_len() > from)
                    .then_some(())
            })
            .is_some();
        }
        if !acted && log_len() == from {
            // The hotkey again cancels; Esc could reach the app in front.
            hotkey();
        }
        // Every invoke ends in a line. Without one, the hints may still be
        // up and the keyboard grabbed, so the run stops there.
        let line = line_after(from, !acted)?;
        Ok(Invoked {
            record: Some(line),
            keys,
            acted,
            landed: cursor(),
        })
    }

    /// An invoke that only shows the hints and cancels them, for t2. If it
    /// has its line before the cancel, it had nothing to hint (D-077) or its
    /// hints are gone, and the hotkey again would show new ones and leave
    /// them up.
    fn show_and_cancel(at: (f64, f64)) -> Result<Value, String> {
        safe_to_press()?;
        move_cursor(at);
        sleep(ms(150));
        let from = log_len();
        hotkey();
        sleep(ms(400));
        if let Some(line) = log_since(from).pop() {
            return Ok(line);
        }
        hotkey();
        line_after(from, true)
    }

    /// The round under way, from 1, for each result.
    static ROUND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Hotkeys pressed again because a cancel left no line.
    static AGAIN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn unix_ms() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    }

    /// The invoke's line, once it is written. If a cancel leaves none, the
    /// hints are likely still up: the hotkey once more. Its line then
    /// ends after that press; if it ended before, the line was only late,
    /// and the press showed hints again, so they are cancelled too.
    fn line_after(from: u64, cancelled: bool) -> Result<Value, String> {
        let wait = || wait_for(ms(1500), || log_since(from).pop());
        if let Some(line) = wait() {
            return Ok(line);
        }
        if !cancelled {
            return Err("an invoke left no line in invokes.jsonl".into());
        }
        AGAIN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        println!("  (no line after a cancel: the hotkey again)");
        safe_to_press()?;
        let pressed = unix_ms();
        hotkey();
        let line = wait().ok_or("an invoke left no line in invokes.jsonl, twice")?;
        let ended =
            line["unix_ms"].as_f64().unwrap_or(0.0) + line["total_ms"].as_f64().unwrap_or(0.0);
        if ended < pressed {
            let more = log_len();
            sleep(ms(400));
            hotkey();
            wait_for(ms(1500), || log_since(more).pop())
                .ok_or("hints shown again were not cancelled")?;
        }
        Ok(line)
    }

    // --- run: results -------------------------------------------------------

    struct Results {
        rows: Vec<Value>,
        file: fs::File,
    }

    impl Results {
        fn add(&mut self, row: Value) {
            let _ = writeln!(self.file, "{row}");
            let ok = row["ok"].as_bool().unwrap_or(false);
            println!(
                "  {:<7} display {} {:<12} {} {} (dx {}, dy {}, off {}, t2 {})",
                row["app"].as_str().unwrap_or(""),
                row["display"],
                row["action"].as_str().unwrap_or(""),
                if ok { "ok" } else { "FAILED" },
                row["why"].as_str().unwrap_or(""),
                row["dx"],
                row["dy"],
                row["off"],
                row["t2_ms"],
            );
            self.rows.push(row);
        }
    }

    /// A row for one action: what the driver aimed at, where it landed, what
    /// Hootkey logged, and whether the app did what the action should.
    #[allow(clippy::too_many_arguments, reason = "one row's facts")]
    fn row_for(
        app: App,
        d: &Display,
        action: Action,
        kind: &str,
        aim: Frame,
        a: &Invoked,
        did: bool,
        why: &str,
    ) -> Value {
        let (cx, cy) = aim.centre();
        let (dx, dy) = (a.landed.0 - cx, a.landed.1 - cy);
        let r = a.record.clone().unwrap_or(Value::Null);
        let seen = &r["click_seen"];
        let off = seen["off"].as_f64();
        let within = dx.abs() <= 1.0 && dy.abs() <= 1.0 && off.is_none_or(|o| o <= 1.0);
        let outcome = r["outcome"].as_str().unwrap_or("");
        let logged = outcome == action.name();
        let mut why = why.to_string();
        let covered = !above_apps(aim).is_empty();
        if covered {
            why = "covered by a window above the apps".into();
        } else if !a.acted {
            why = "no action".into();
        } else if !logged && why.is_empty() {
            why = format!("logged as {outcome:?}");
        } else if !within && why.is_empty() {
            why = "not within 1 pt".into();
        }
        json!({
            "round": ROUND.load(std::sync::atomic::Ordering::Relaxed),
            "covered": covered,
            "app": app.name(),
            "display": d.id,
            "action": action.name(),
            "kind": kind,
            "ok": a.acted && did && logged && within,
            "did": did,
            "why": why,
            "within_1pt": within,
            "dx": r1(dx),
            "dy": r1(dy),
            "off": off,
            "aim": aim.json(),
            "keys": a.keys,
            "outcome": outcome,
            "target_role": r["target_role"],
            "target_rect": r["target_rect"],
            "click_at": r["click_at"],
            "downs": seen["downs"],
            "ups": seen["ups"],
            "counts": seen["counts"],
            "to": seen["to"],
            "monitor": r["monitor"],
            "hints": r["hints"],
            "t1_ms": r["t1_ms"],
            "t2_ms": r["t2_ms"],
        })
    }

    // --- run: windows of our own --------------------------------------------

    /// Where our windows go on a display: most of it, clear of the menu bar
    /// and the Dock.
    /// The windows' sizes, the same on every display here (the built-in
    /// display is 1680 × 1050 points), so that moving one between displays
    /// isn't a resize: Hootkey walks a window again when its size changes,
    /// and a window resized just after it opened had stale hints for 5–8 s.
    const FINDER_SIZE: (f64, f64) = (1100.0, 700.0);
    const CHROME_SIZE: (f64, f64) = (1500.0, 900.0);
    const CLAUDE_SIZE: (f64, f64) = (1400.0, 880.0);
    /// After a window is moved and raised, before its actions.
    const SETTLE_MS: u64 = 2000;
    /// After the windows are first put in place, for Hootkey's walks.
    const FIRST_SETTLE: Duration = Duration::from_secs(10);
    /// How long a new Finder window's hints may take to match it.
    const FRESH_LIMIT: Duration = Duration::from_secs(60);

    fn place(d: &Display, (w, h): (f64, f64)) -> Frame {
        let w = w.min(d.frame.w - 80.0);
        let h = h.min(d.frame.h - 140.0);
        Frame {
            x: (d.frame.x + (d.frame.w - w) / 2.0).round(),
            y: (d.frame.y + 50.0).round(),
            w,
            h,
        }
    }

    /// Brings a window to the front of its app and its app to the front.
    fn raise(app: &El, window: &El) {
        window.act("AXRaise");
        window.set_bool("AXMain", true);
        app.set_bool("AXFrontmost", true);
        sleep(ms(300));
    }

    /// A menu of `pid`'s, at the menu layer.
    fn menu_open(pid: i32) -> bool {
        windows()
            .iter()
            .any(|w| w.pid == pid && w.layer == MENU_LAYER)
    }

    /// Opens a menu check: true if a menu opened; then closes it with Esc,
    /// which the menu itself takes.
    fn menu_seen_and_closed(pid: i32) -> bool {
        let seen = wait_for(ms(2000), || menu_open(pid).then_some(())).is_some();
        if seen {
            press(ESCAPE, None);
            let _ = wait_for(ms(1500), || (!menu_open(pid)).then_some(()));
        }
        seen
    }

    // --- place ---------------------------------------------------------------

    /// What a placed window leaves free of its display: the menu bar's
    /// strip at the top, and the Dock's at the bottom.
    const MENU_BAR_STRIP: f64 = 38.0;
    const DOCK_STRIP: f64 = 100.0;

    /// `place BUNDLE_ID DISPLAY`, for arranging `hootkey-bench collect`'s
    /// runs (M3 step 10): opens the app if it isn't running, then puts its
    /// main window, or its largest, over display DISPLAY (from 1, left to
    /// right) less the menu bar's and the Dock's strips, and brings it to
    /// the front. Prints the executable name and the frame.
    fn place_app(args: &[String]) -> Result<(), String> {
        let [app, display] = args else {
            return Err(USAGE.to_string());
        };
        let n: usize = display
            .parse()
            .ok()
            .filter(|&n| n >= 1)
            .ok_or("DISPLAY: 1 for the leftmost, 2 for the next")?;
        let mut all = displays()?;
        all.sort_by(|a, b| a.frame.x.total_cmp(&b.frame.x));
        let d = all
            .get(n - 1)
            .ok_or_else(|| format!("there are {} displays", all.len()))?;
        let opened = Command::new("/usr/bin/open")
            .args(["-b", app])
            .status()
            .map_err(|e| format!("open: {e}"))?;
        if !opened.success() {
            return Err(format!("open -b {app} failed"));
        }
        let pid = wait_for(Duration::from_secs(15), || {
            windows()
                .iter()
                .find(|w| {
                    w.layer == 0
                        && w.alpha > 0.0
                        && hootkey_a11y::mac::inspect::bundle_id(w.pid).as_deref()
                            == Some(app.as_str())
                })
                .map(|w| w.pid)
        })
        .ok_or_else(|| format!("{app} has no window on screen"))?;
        let ax = El::app(pid);
        let window = wait_for(Duration::from_secs(5), || {
            ax.el("AXMainWindow").or_else(|| {
                ax.els("AXWindows")
                    .into_iter()
                    .filter_map(|w| w.frame().map(|f| (w, f.w * f.h)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(w, _)| w)
            })
        })
        .ok_or_else(|| format!("{app} has no accessibility window"))?;
        let want = Frame {
            x: d.frame.x,
            y: d.frame.y + MENU_BAR_STRIP,
            w: d.frame.w,
            h: d.frame.h - MENU_BAR_STRIP - DOCK_STRIP,
        };
        let set = window.set_frame(want);
        raise(&ax, &window);
        let got = window.frame();
        println!(
            "{}: asked {}, got {}{}",
            exe(pid),
            want.json(),
            got.map_or_else(|| "no frame".into(), |f| f.json().to_string()),
            if set { "" } else { " (a set failed)" }
        );
        Ok(())
    }

    // --- run: Finder --------------------------------------------------------

    struct Finder {
        pid: i32,
        folder: PathBuf,
        title: String,
    }

    impl Finder {
        fn new(work: &Path, displays: usize) -> Result<Self, String> {
            let title = format!("hootkey-drive-{}", std::process::id());
            let folder = work.join(&title);
            fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            for i in 1..=displays {
                for n in ["c", "r", "m"] {
                    fs::write(folder.join(format!("{n}{i}")), "").map_err(|e| e.to_string())?;
                }
                fs::create_dir_all(folder.join(format!("d{i}"))).map_err(|e| e.to_string())?;
            }
            let pid = windows()
                .iter()
                .find(|w| exe(w.pid) == "Finder")
                .map(|w| w.pid)
                .or_else(|| pgrep_exact("Finder"))
                .ok_or("Finder isn't running")?;
            Ok(Self { pid, folder, title })
        }

        /// Our window, showing our folder: opened with `open`, found by its
        /// title, which is our folder's name.
        fn open(&self) -> Result<El, String> {
            Command::new("/usr/bin/open")
                .arg(&self.folder)
                .status()
                .map_err(|e| e.to_string())?;
            let app = El::app(self.pid);
            wait_for(ms(5000), || {
                app.els("AXWindows")
                    .into_iter()
                    .find(|w| w.string("AXTitle").as_deref() == Some(self.title.as_str()))
            })
            .ok_or_else(|| "Finder opened no window on our folder".to_string())
        }

        /// The row of the outline whose name field is `name`.
        /// The sidebar is an outline too, so every outline is looked in.
        fn row(window: &El, name: &str) -> Option<El> {
            let mut outlines = Vec::new();
            window.find(600, &mut |e| {
                if e.role() == "AXOutline" {
                    outlines.push(El(e.0.clone()));
                }
                false
            });
            outlines.into_iter().find_map(|o| {
                o.els("AXRows").into_iter().find(|r| {
                    r.find(20, &mut |e| {
                        e.role() == "AXTextField" && e.string("AXValue").as_deref() == Some(name)
                    })
                    .is_some()
                })
            })
        }

        /// What Hootkey gives the hint to in a row: the name's cell.
        fn aim(row: &El) -> Option<Frame> {
            let field = row.find(20, &mut |e| e.role() == "AXTextField")?;
            row.children()
                .into_iter()
                .filter_map(|c| c.frame().map(|f| (c, f)))
                .find(|(_, f)| field.frame().is_some_and(|ff| ff.inside(f)))
                .map(|(_, f)| f)
        }

        fn selected(row: &El) -> bool {
            row.boolean("AXSelected").unwrap_or(false)
        }

        /// List view, so that items are rows: ⌘2, sent only while our window
        /// is Finder's focused one and Finder is in front.
        fn list_view(&self, window: &El, probe: &str) -> Result<(), String> {
            if Self::row(window, probe).is_some() {
                return Ok(());
            }
            let app = El::app(self.pid);
            raise(&app, window);
            let focused = app.el("AXFocusedWindow").is_some_and(|f| f.same(window));
            if front_pid() != Some(self.pid) || !focused {
                return Err("couldn't bring our Finder window to the front for list view".into());
            }
            press(0x13, Some(command()));
            wait_for(ms(2000), || Self::row(window, probe).map(|_| ()))
                .ok_or_else(|| "Finder didn't switch to list view".to_string())
        }

        /// Our window, opened once, in list view.
        fn window(&self, d: &Display) -> Result<El, String> {
            let window = self.open()?;
            // `open` may add a tab to a window of yours, if tabs are
            // preferred: then ours isn't a window to move.
            if tabs(&window) > 1 {
                return Err("Finder opened our folder in a tab of another window".into());
            }
            window.set_frame(place(d, FINDER_SIZE));
            self.list_view(&window, "c1")?;
            Ok(window)
        }

        /// How long Hootkey takes, from `since`, to have hints that match
        /// our window as placed: a move onto a row every 2 s until it lands
        /// within 1 pt of the row's centre, for up to `limit`. The moves'
        /// lines count as invokes like any other.
        fn fresh(
            &self,
            window: &El,
            since: Instant,
            limit: Duration,
        ) -> Result<(f64, usize, bool), String> {
            raise(&El::app(self.pid), window);
            let mut tries = 0;
            loop {
                let row = Self::row(window, "r1").ok_or("no row r1")?;
                let aim = Self::aim(&row).ok_or("no cell")?;
                let a = invoke(aim, Action::Move)?;
                tries += 1;
                let (cx, cy) = aim.centre();
                let right = (a.landed.0 - cx).abs() <= 1.0 && (a.landed.1 - cy).abs() <= 1.0;
                if right || since.elapsed() >= limit {
                    return Ok((since.elapsed().as_secs_f64(), tries, right));
                }
                sleep(ms(2000));
            }
        }

        /// Back to our folder after a double click opened one in it: the
        /// first of the toolbar's two segments, Back.
        fn back(&self, window: &El) -> Result<(), String> {
            let pair = window
                .find(400, &mut |e| {
                    let kids = e.children();
                    e.role() == "AXGroup"
                        && kids.len() == 2
                        && kids
                            .iter()
                            .all(|k| k.subrole().as_deref() == Some("AXSegment"))
                })
                .ok_or("no Back button in our Finder window")?;
            let back = pair.children().into_iter().next().ok_or("no Back button")?;
            back.act("AXPress");
            wait_for(ms(3000), || {
                (window.string("AXTitle").as_deref() == Some(self.title.as_str())).then_some(())
            })
            .ok_or_else(|| "Back didn't return to our folder".to_string())
        }

        fn round(
            &self,
            window: &El,
            d: &Display,
            i: usize,
            results: &mut Results,
        ) -> Result<(), String> {
            let app = El::app(self.pid);
            window.set_frame(place(d, FINDER_SIZE));
            raise(&app, window);
            sleep(ms(SETTLE_MS));

            // Right click: a menu. Finder rings the row for it, and doesn't
            // select it.
            let name = format!("r{i}");
            let row = Self::row(window, &name).ok_or("no row r")?;
            let aim = Self::aim(&row).ok_or("no cell")?;
            let a = invoke(aim, Action::RightClick)?;
            let did = menu_seen_and_closed(self.pid);
            let why = if did { "" } else { "no menu" };
            results.add(row_for(
                App::Finder,
                d,
                Action::RightClick,
                "file",
                aim,
                &a,
                did,
                why,
            ));
            sleep(ms(400));

            // Click: the row selected, the one before not.
            let before = row;
            let row = Self::row(window, &format!("c{i}")).ok_or("no row c")?;
            let aim = Self::aim(&row).ok_or("no cell")?;
            let a = invoke(aim, Action::Click)?;
            let did = wait_for(ms(1500), || Self::selected(&row).then_some(())).is_some()
                && !Self::selected(&before);
            results.add(row_for(
                App::Finder,
                d,
                Action::Click,
                "file",
                aim,
                &a,
                did,
                if did { "" } else { "not selected" },
            ));
            sleep(ms(400));

            // Move: nothing selected changes, no menu.
            let chosen = row;
            let row = Self::row(window, &format!("m{i}")).ok_or("no row m")?;
            let aim = Self::aim(&row).ok_or("no cell")?;
            let a = invoke(aim, Action::Move)?;
            sleep(ms(500));
            let did = Self::selected(&chosen) && !Self::selected(&row) && !menu_open(self.pid);
            results.add(row_for(
                App::Finder,
                d,
                Action::Move,
                "file",
                aim,
                &a,
                did,
                if did { "" } else { "the selection changed" },
            ));
            sleep(ms(400));

            // Double click: the folder opens in our window.
            let into = format!("d{i}");
            let row = Self::row(window, &into).ok_or("no row d")?;
            let aim = Self::aim(&row).ok_or("no cell")?;
            let a = invoke(aim, Action::DoubleClick)?;
            let did = wait_for(ms(3000), || {
                (window.string("AXTitle").as_deref() == Some(into.as_str())).then_some(())
            })
            .is_some();
            if did {
                self.back(window)?;
            }
            results.add(row_for(
                App::Finder,
                d,
                Action::DoubleClick,
                "folder",
                aim,
                &a,
                did,
                if did { "" } else { "not opened" },
            ));
            sleep(ms(400));
            if !did {
                return Err("our Finder window didn't open the folder; stopping".into());
            }
            Ok(())
        }
    }

    /// The tabs in a window's tab bar; none if it shows none.
    fn tabs(window: &El) -> usize {
        let mut n = 0;
        window.find(200, &mut |e| {
            n += usize::from(e.subrole().as_deref() == Some("AXTabButton"));
            false
        });
        n
    }

    /// Closes a window of ours: only if it has no tab but ours, since
    /// closing a window closes all its tabs.
    fn close_window(window: &El) -> Result<(), String> {
        if tabs(window) > 1 {
            return Err("our window has other tabs; not closing it".into());
        }
        if let Some(b) = window.el("AXCloseButton") {
            b.act("AXPress");
            sleep(ms(500));
        }
        Ok(())
    }

    /// The process of the executable named, from `pgrep -x`.
    fn pgrep_exact(name: &str) -> Option<i32> {
        let out = Command::new("/usr/bin/pgrep")
            .args(["-x", name])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()?
            .trim()
            .parse()
            .ok()
    }

    // --- run: Chrome and the elements page ----------------------------------

    type Posts = Arc<Mutex<Vec<(String, Value)>>>;
    type Count = Arc<std::sync::atomic::AtomicUsize>;

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Serves the fixture pages on 127.0.0.1 with the reporter added, and
    /// keeps what they post.
    fn serve(pages: PathBuf, reporter: PathBuf) -> Result<(u16, Posts, Count), String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let posts: Posts = Arc::default();
        let kept = posts.clone();
        let requests: Count = Arc::default();
        let counted = requests.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (pages, reporter, kept) = (pages.clone(), reporter.clone(), kept.clone());
                thread::spawn(move || {
                    let _ = handle(stream, &pages, &reporter, &kept);
                });
            }
        });
        Ok((port, posts, requests))
    }

    fn handle(
        stream: TcpStream,
        pages: &Path,
        reporter: &Path,
        posts: &Posts,
    ) -> std::io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                length = v.trim().parse().unwrap_or(0);
            }
        }
        let mut parts = first.split_whitespace();
        let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
        let name = path.trim_start_matches('/').split('?').next().unwrap_or("");
        let mut out = stream;
        if method == "POST" {
            let mut body = vec![0; length.min(1 << 20)];
            reader.read_exact(&mut body)?;
            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                lock(posts).push((format!("/{name}"), v));
            }
            return out.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        }
        let file = if name == "check-page.js" {
            Some(reporter.to_path_buf())
        } else if !name.is_empty() && !name.contains(['/', '\\', ':']) && !name.contains("..") {
            Some(pages.join(name))
        } else {
            None
        };
        let Some(text) = file.and_then(|f| fs::read_to_string(f).ok()) else {
            return out.write_all(
                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
        };
        let html = name.ends_with(".html");
        let text = if html {
            text.replacen(
                "<head>",
                "<head>\n<meta name=\"google\" content=\"notranslate\">",
                1,
            )
            .replacen(
                "</body>",
                "<script src=\"check-page.js\"></script>\n</body>",
                1,
            )
        } else {
            text
        };
        let kind = if html { "text/html" } else { "text/javascript" };
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            text.len()
        );
        out.write_all(head.as_bytes())?;
        out.write_all(text.as_bytes())
    }

    struct Chrome {
        pid: i32,
        profile: PathBuf,
        posts: Posts,
        requests: Count,
    }

    impl Chrome {
        /// Our own Chrome, on a throwaway profile, showing the elements page
        /// as an app window. Its process is the one new Chrome with a window.
        fn start(
            work: &Path,
            pages: PathBuf,
            reporter: PathBuf,
            d: &Display,
        ) -> Result<Self, String> {
            let (port, posts, requests) = serve(pages, reporter)?;
            let profile = work.join("chrome");
            fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
            let before: HashSet<i32> = windows()
                .iter()
                .filter(|w| exe(w.pid) == "Google Chrome")
                .map(|w| w.pid)
                .collect();
            let f = place(d, CHROME_SIZE);
            Command::new("/usr/bin/open")
                .args(["-na", "Google Chrome", "--args"])
                .arg(format!("--user-data-dir={}", profile.display()))
                .args([
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-extensions",
                    "--disable-sync",
                    "--disable-features=Translate",
                    "--lang=en-US",
                ])
                .arg(format!("--window-position={},{}", f.x, f.y))
                .arg(format!("--window-size={},{}", f.w, f.h))
                .arg(format!("--app=http://127.0.0.1:{port}/elements.html"))
                .status()
                .map_err(|e| e.to_string())?;
            let pid = wait_for(ms(20_000), || {
                windows()
                    .iter()
                    .find(|w| {
                        w.layer == 0
                            && !before.contains(&w.pid)
                            && exe(w.pid) == "Google Chrome"
                            && w.frame.w >= 400.0
                            && w.frame.h >= 300.0
                    })
                    .map(|w| w.pid)
            })
            .ok_or("our Chrome opened no window")?;
            Ok(Self {
                pid,
                profile,
                posts,
                requests,
            })
        }

        fn window(&self) -> Option<El> {
            El::app(self.pid)
                .els("AXWindows")
                .into_iter()
                .find(|w| w.frame().is_some_and(|f| f.w >= 400.0 && f.h >= 300.0))
        }

        /// The page's newest word about itself: its targets, scale and
        /// viewport.
        fn page(&self) -> Option<Value> {
            lock(&self.posts)
                .iter()
                .rev()
                .find(|(p, v)| p == "/targets" && v["page"] == "elements")
                .map(|(_, v)| v.clone())
        }

        fn events_since(&self, n: usize) -> Vec<Value> {
            lock(&self.posts)
                .iter()
                .filter(|(p, _)| p == "/event")
                .skip(n)
                .map(|(_, v)| v.clone())
                .collect()
        }

        fn event_count(&self) -> usize {
            lock(&self.posts)
                .iter()
                .filter(|(p, _)| p == "/event")
                .count()
        }

        /// The element Chrome reports for a page target: the one at its
        /// centre, or the nearest ancestor of about its size.
        fn aim(&self, box_pt: Frame) -> Option<Frame> {
            let mut e = El::app(self.pid).at(box_pt.centre())?;
            for _ in 0..6 {
                if let Some(f) = e.frame()
                    && f.w >= box_pt.w - 4.0
                    && f.h >= box_pt.h - 4.0
                {
                    return (f.w <= box_pt.w + 8.0 && f.h <= box_pt.h + 8.0).then_some(f);
                }
                e = e.el("AXParent")?;
            }
            None
        }

        fn round(&self, d: &Display, i: usize, results: &mut Results) -> Result<(), String> {
            let app = El::app(self.pid);
            let window = self.window().ok_or("our Chrome has no window")?;
            window.set_frame(place(d, CHROME_SIZE));
            raise(&app, &window);
            sleep(ms(SETTLE_MS));
            let page = wait_for(ms(15_000), || {
                self.page()
                    .filter(|p| (p["dpr"].as_f64().unwrap_or(0.0) - d.scale).abs() < 0.01)
            })
            .ok_or_else(|| {
                format!(
                    "the page didn't come up at scale {}: {} requests, last word {:?}",
                    d.scale,
                    self.requests.load(std::sync::atomic::Ordering::Relaxed),
                    self.page().map(|p| p["dpr"].clone())
                )
            })?;
            let web = window
                .find(2000, &mut |e| e.role() == "AXWebArea")
                .and_then(|w| w.frame())
                .ok_or("no web area")?;
            let dpr = d.scale;
            let targets = page["targets"].as_array().cloned().unwrap_or_default();
            let pick = |kind: &str, n: usize| -> Option<(i64, Frame)> {
                let of: Vec<&Value> = targets.iter().filter(|t| t["type"] == kind).collect();
                let t = of.get(n % of.len().max(1))?;
                let f = |k: &str| t[k].as_f64().unwrap_or(0.0) / dpr;
                Some((
                    t["i"].as_i64().unwrap_or(-1),
                    Frame {
                        x: web.x + f("x"),
                        y: web.y + f("y"),
                        w: f("w"),
                        h: f("h"),
                    },
                ))
            };
            let plan = [
                (Action::Click, "button", 10 + i),
                (Action::RightClick, "link", i),
                (Action::DoubleClick, "tab", 1 + i),
                (Action::Move, "list_item", 2 + i),
            ];
            for (action, kind, n) in plan {
                let (index, page_box) = pick(kind, n).ok_or(format!("no {kind} on the page"))?;
                let aim = self
                    .aim(page_box)
                    .ok_or(format!("Chrome reports no element of the {kind}'s size"))?;
                let before = self.event_count();
                let a = invoke(aim, action)?;
                let want = match action {
                    Action::Click => Some("click"),
                    Action::RightClick => Some("contextmenu"),
                    Action::DoubleClick => Some("dblclick"),
                    Action::Move => None,
                };
                match want {
                    Some(w) => {
                        let _ = wait_for(ms(800), || {
                            self.events_since(before)
                                .iter()
                                .any(|e| e["kind"] == w)
                                .then_some(())
                        });
                    }
                    None => sleep(ms(500)),
                }
                let seen = self.events_since(before);
                let first = want.and_then(|w| seen.iter().find(|e| e["kind"] == w));
                let (did, why) = match (action, first) {
                    (Action::Move, _) if seen.is_empty() => (true, String::new()),
                    (Action::Move, _) => (false, "the page saw a click".into()),
                    (_, None) => (false, format!("no {} seen", want.unwrap_or(""))),
                    (_, Some(e)) if e["hit"].as_i64() != Some(index) => {
                        (false, "on another target".into())
                    }
                    (Action::Click, _) if seen.iter().any(|e| e["kind"] == "dblclick") => {
                        (false, "a double click".into())
                    }
                    _ => (true, String::new()),
                };
                let mut r = row_for(App::Chrome, d, action, kind, aim, &a, did, &why);
                let (px, py) = page_box.centre();
                r["page_dx"] = json!(r1(a.landed.0 - px));
                r["page_dy"] = json!(r1(a.landed.1 - py));
                results.add(r);
                sleep(ms(400));
            }
            Ok(())
        }

        fn stop(&self) {
            // SAFETY: a signal to our own Chrome, which this run started.
            unsafe { libc::kill(self.pid, libc::SIGTERM) };
            sleep(ms(2000));
            let _ = fs::remove_dir_all(&self.profile);
        }
    }

    // --- run: Claude -------------------------------------------------------

    /// Your Claude window: moved to each display for its round, and put
    /// back where it was at the end.
    struct Claude {
        pid: i32,
        before: Frame,
    }

    impl Claude {
        fn new() -> Result<Self, String> {
            let pid = windows()
                .iter()
                .find(|w| w.layer == 0 && exe(w.pid) == "Claude" && w.frame.w >= 400.0)
                .map(|w| w.pid)
                .ok_or("Claude has no window on screen")?;
            let claude = Self {
                pid,
                before: Frame {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                },
            };
            let before = claude
                .window()?
                .frame()
                .ok_or("Claude's window has no frame")?;
            Ok(Self { before, ..claude })
        }

        /// Claude's main window, or its largest.
        fn window(&self) -> Result<El, String> {
            let app = El::app(self.pid);
            if let Some(w) = app.el("AXMainWindow") {
                return Ok(w);
            }
            app.els("AXWindows")
                .into_iter()
                .filter_map(|w| w.frame().map(|f| (w, f.w * f.h)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(w, _)| w)
                .ok_or_else(|| "Claude has no window".to_string())
        }

        /// The message box: the lowest wide text area in the window.
        fn message_box(window: &El) -> Option<El> {
            let mut found: Vec<(El, Frame)> = Vec::new();
            window.find(20_000, &mut |e| {
                let role = e.role();
                if (role == "AXTextArea" || role == "AXTextField")
                    && let Some(f) = e.frame().filter(|f| f.w >= 200.0 && f.h >= 16.0)
                {
                    found.push((El(e.0.clone()), f));
                }
                false
            });
            found
                .into_iter()
                .max_by(|a, b| (a.1.y + a.1.h).total_cmp(&(b.1.y + b.1.h)))
                .map(|(e, _)| e)
        }

        /// Something else to move onto: the button nearest the message
        /// box, above it, of a usual size.
        fn other(window: &El, message: Frame) -> Option<Frame> {
            let win = window.frame()?;
            let mut best: Option<(Frame, f64)> = None;
            window.find(20_000, &mut |e| {
                if e.role() == "AXButton"
                    && let Some(f) = e.frame()
                    && f.w >= 16.0
                    && f.h >= 16.0
                    && f.w <= 200.0
                    && f.h <= 60.0
                    && f.inside(&win)
                    && f.y + f.h <= message.y
                {
                    let (x, y) = f.centre();
                    let (mx, my) = message.centre();
                    let dist = (x - mx).hypot(y - my);
                    if best.is_none_or(|(_, b)| dist < b) {
                        best = Some((f, dist));
                    }
                }
                false
            });
            best.map(|(f, _)| f)
        }

        fn focused(e: &El) -> bool {
            e.boolean("AXFocused").unwrap_or(false)
        }

        fn round(&self, d: &Display, results: &mut Results) -> Result<(), String> {
            let app = El::app(self.pid);
            let window = self.window()?;
            window.set_frame(place(d, CLAUDE_SIZE));
            raise(&app, &window);
            sleep(ms(SETTLE_MS));
            let message = Self::message_box(&window).ok_or("no message box in Claude")?;
            let aim = message.frame().ok_or("the message box has no frame")?;

            // Click: the message box takes the keyboard.
            let a = invoke(aim, Action::Click)?;
            let did = wait_for(ms(1500), || Self::focused(&message).then_some(())).is_some();
            results.add(row_for(
                App::Claude,
                d,
                Action::Click,
                "text_area",
                aim,
                &a,
                did,
                if did { "" } else { "not focused" },
            ));
            sleep(ms(400));

            // Right click: its menu, closed with Esc.
            let a = invoke(aim, Action::RightClick)?;
            let did = menu_seen_and_closed(self.pid);
            results.add(row_for(
                App::Claude,
                d,
                Action::RightClick,
                "text_area",
                aim,
                &a,
                did,
                if did { "" } else { "no menu" },
            ));
            sleep(ms(400));

            // Double click: two clicks with counts 1 and 2, the box still
            // focused, and a word selected if it holds text.
            let a = invoke(aim, Action::DoubleClick)?;
            sleep(ms(300));
            let counts = a
                .record
                .as_ref()
                .map(|r| r["click_seen"]["counts"].clone())
                .unwrap_or(Value::Null);
            // The click watch's counts are per press.
            let paired = counts == json!([1, 2]);
            // Read in memory only: whether the box holds a word.
            let has_word = message
                .string("AXValue")
                .is_some_and(|v| v.chars().any(char::is_alphanumeric));
            let selected = message
                .get("AXSelectedTextRange")
                .and_then(|v| range(&v))
                .map(|(_, len)| len);
            let word = !has_word || selected.is_some_and(|l| l > 0);
            let did = paired && Self::focused(&message) && word;
            let why = if !paired {
                "not counted as a double click"
            } else if !word {
                "no word selected"
            } else if !did {
                "not focused"
            } else {
                ""
            };
            results.add(row_for(
                App::Claude,
                d,
                Action::DoubleClick,
                "text_area",
                aim,
                &a,
                did,
                why,
            ));
            sleep(ms(400));

            // Move: nothing clicked, the message box keeps the keyboard.
            let other = Self::other(&window, aim).ok_or("nothing to move onto in Claude")?;
            let a = invoke(other, Action::Move)?;
            sleep(ms(400));
            let clicked = a
                .record
                .as_ref()
                .is_some_and(|r| !r["click_seen"].is_null());
            let did = !clicked && Self::focused(&message) && !menu_open(self.pid);
            results.add(row_for(
                App::Claude,
                d,
                Action::Move,
                "button",
                other,
                &a,
                did,
                if did { "" } else { "something changed" },
            ));
            sleep(ms(400));
            Ok(())
        }

        fn restore(&self) {
            if let Ok(w) = self.window() {
                w.set_frame(self.before);
            }
        }
    }

    /// A text range's location and length.
    fn range(v: &CFType) -> Option<(i64, i64)> {
        let v = v.downcast_ref::<AXValue>()?;
        let mut out = objc2_core_foundation::CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: the pointer is to a CFRange, the type asked for; the call
        // returns false for another type.
        let ok = unsafe {
            v.value(
                AXValueType::CFRange,
                NonNull::from(&mut out).cast::<c_void>(),
            )
        };
        ok.then_some((out.location as i64, out.length as i64))
    }

    // --- run ------------------------------------------------------------------

    fn run(args: &[String]) -> Result<(), String> {
        let o = options(args)?;
        if !trusted() {
            ask_for_trust();
            return Err("drive.app isn't allowed under Accessibility; switch it on in System Settings, Privacy & Security, Accessibility".into());
        }
        if locked() {
            return Err("the screen is locked".into());
        }
        let hootkey = hootkey_pid().ok_or("Hootkey isn't running (no panels)")?;
        let all = displays()?;
        let chosen: Vec<Display> = if o.displays.is_empty() {
            all
        } else {
            o.displays
                .iter()
                .map(|id| {
                    all.iter()
                        .find(|d| d.id == *id)
                        .cloned()
                        .ok_or(format!("no display {id}"))
                })
                .collect::<Result<_, _>>()?
        };
        for d in &chosen {
            println!(
                "display {}: {}x{} pt at ({}, {}), {}x",
                d.id, d.frame.w, d.frame.h, d.frame.x, d.frame.y, d.scale
            );
        }
        for d in &chosen {
            if let Some(w) = above_apps(d.frame).first() {
                return Err(format!(
                    "a window of {} at layer {} covers display {} at {:?}: answer or close it first, since Hootkey leaves out what it covers",
                    exe(w.pid),
                    w.layer,
                    d.id,
                    w.frame.json()
                ));
            }
        }
        println!("Hootkey pid {hootkey}; results to {}", o.out.display());
        let work = std::env::temp_dir().join(format!("hootkey-drive-{}", std::process::id()));
        fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let file = fs::File::create(&o.out).map_err(|e| e.to_string())?;
        let mut results = Results {
            rows: Vec::new(),
            file,
        };
        let log_from = log_len();
        let front_before = front_pid();
        let cursor_before = cursor();
        let start = Instant::now();

        let outcome = (|| -> Result<(), String> {
            let finder = if o.apps.contains(&App::Finder) {
                Some(Finder::new(&work, chosen.len())?)
            } else {
                None
            };
            let chrome = if o.apps.contains(&App::Chrome) {
                let pages = o.pages.clone().ok_or("--pages is needed for Chrome")?;
                let reporter = o
                    .reporter
                    .clone()
                    .ok_or("--reporter is needed for Chrome")?;
                Some(Chrome::start(&work, pages, reporter, &chosen[0])?)
            } else {
                None
            };
            let claude = if o.apps.contains(&App::Claude) {
                Some(Claude::new()?)
            } else {
                None
            };
            // Each window is opened and sized once, then only moved: a
            // window that only moves keeps its hints, moved with it.
            let mut finder_window = None;
            let result = (|| -> Result<(), String> {
                if let Some(c) = &claude {
                    c.window()?.set_frame(place(&chosen[0], CLAUDE_SIZE));
                }
                let placed = Instant::now();
                if let Some(f) = &finder {
                    let w = f.window(&chosen[0])?;
                    let placed = Instant::now();
                    sleep(ms(2000));
                    let (took, tries, right) = f.fresh(&w, placed, FRESH_LIMIT)?;
                    println!(
                        "Finder's new window: hints {} after {took:.1} s, {tries} moves",
                        if right { "right" } else { "still not right" }
                    );
                    let _ = writeln!(
                        results.file,
                        "{}",
                        json!({"fresh": "finder", "right": right, "after_s": r1(took), "moves": tries})
                    );
                    finder_window = Some(w);
                }
                if let Some(wait) = FIRST_SETTLE.checked_sub(placed.elapsed()) {
                    println!(
                        "waiting {:.0} s more for Hootkey's walks of the windows put in place",
                        wait.as_secs_f64()
                    );
                    sleep(wait);
                }
                let mut round = 0;
                loop {
                    ROUND.store(round + 1, std::sync::atomic::Ordering::Relaxed);
                    println!(
                        "round {} at {:.0} s",
                        round + 1,
                        start.elapsed().as_secs_f64()
                    );
                    for (n, d) in chosen.iter().enumerate() {
                        for app in &o.apps {
                            let i = n + 1;
                            let window = match app {
                                App::Finder => {
                                    let f = finder.as_ref().ok_or("no Finder")?;
                                    let w = finder_window.as_ref().ok_or("no Finder window")?;
                                    f.round(w, d, i, &mut results)?;
                                    w.frame()
                                }
                                App::Chrome => {
                                    let c = chrome.as_ref().ok_or("no Chrome")?;
                                    c.round(d, round + n, &mut results)?;
                                    c.window().and_then(|w| w.frame())
                                }
                                App::Claude => {
                                    let c = claude.as_ref().ok_or("no Claude")?;
                                    c.round(d, &mut results)?;
                                    c.window().ok().and_then(|w| w.frame())
                                }
                            };
                            let at = window.map_or(d.frame.centre(), |f| f.centre());
                            for _ in 0..o.latency {
                                show_and_cancel(at)?;
                                sleep(ms(500 + (start.elapsed().as_millis() % 500) as u64));
                            }
                        }
                    }
                    round += 1;
                    if start.elapsed().as_secs_f64() >= o.minutes * 60.0 {
                        return Ok(());
                    }
                }
            })();
            if let Some(w) = &finder_window
                && let Err(e) = close_window(w)
            {
                eprintln!("drive: {e}");
            }
            if let Some(c) = &chrome {
                c.stop();
            }
            if let Some(c) = &claude {
                c.restore();
            }
            result
        })();

        release_modifiers();
        move_cursor(cursor_before);
        if let Some(pid) = front_before {
            El::app(pid).set_bool("AXFrontmost", true);
        }
        let _ = fs::remove_dir_all(&work);
        summary(
            &results.rows,
            &log_since(log_from),
            &chosen,
            start.elapsed(),
        );
        outcome
    }

    fn pct(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return f64::NAN;
        }
        let i = ((p / 100.0) * (sorted.len() - 1) as f64).round() as usize;
        sorted[i.min(sorted.len() - 1)]
    }

    fn summary(rows: &[Value], invokes: &[Value], displays: &[Display], took: Duration) {
        let covered = rows.iter().filter(|r| r["covered"] == true).count();
        let rows: Vec<Value> = rows
            .iter()
            .filter(|r| r["covered"] != true)
            .cloned()
            .collect();
        let rows = &rows[..];
        println!("\nRan {:.1} minutes.", took.as_secs_f64() / 60.0);
        println!(
            "\nt2, hotkey to the first frame with the hints, per display (bar: p95 under 100 ms, aim under 50):"
        );
        for d in displays {
            let mut t2: Vec<f64> = invokes
                .iter()
                .filter(|r| r["monitor"].as_u64() == Some(u64::from(d.id)))
                .filter_map(|r| r["t2_ms"].as_f64())
                .collect();
            let all = invokes
                .iter()
                .filter(|r| r["monitor"].as_u64() == Some(u64::from(d.id)))
                .count();
            t2.sort_by(f64::total_cmp);
            println!(
                "  display {}: p50 {:.1}, p95 {:.1}, max {:.1} ms; {} of {} invokes with t2",
                d.id,
                pct(&t2, 50.0),
                pct(&t2, 95.0),
                t2.last().copied().unwrap_or(f64::NAN),
                t2.len(),
                all
            );
        }
        println!(
            "\nActions: done, logged as such, and within 1 pt of the target (click watch's off too):"
        );
        let mut by: BTreeMap<(String, u64), (usize, usize)> = BTreeMap::new();
        for r in rows {
            let k = (
                r["app"].as_str().unwrap_or("").to_string(),
                r["display"].as_u64().unwrap_or(0),
            );
            let e = by.entry(k).or_default();
            e.1 += 1;
            e.0 += usize::from(r["ok"].as_bool().unwrap_or(false));
        }
        for ((app, d), (ok, n)) in &by {
            println!("  {app:<7} display {d}: {ok} of {n}");
        }
        for a in Action::ALL {
            let of: Vec<&Value> = rows.iter().filter(|r| r["action"] == a.name()).collect();
            let ok = of
                .iter()
                .filter(|r| r["ok"].as_bool().unwrap_or(false))
                .count();
            println!("  {}: {ok} of {}", a.name(), of.len());
        }
        let later: Vec<&Value> = rows
            .iter()
            .filter(|r| r["round"].as_u64().unwrap_or(0) >= 2)
            .collect();
        if !later.is_empty() {
            let ok = later
                .iter()
                .filter(|r| r["ok"].as_bool().unwrap_or(false))
                .count();
            println!(
                "  from round 2 on, once the windows had been placed: {ok} of {}",
                later.len()
            );
        }
        let offs: Vec<f64> = rows.iter().filter_map(|r| r["off"].as_f64()).collect();
        let worst = offs.iter().copied().fold(0.0, f64::max);
        println!(
            "  click watch: {} clicks seen, the farthest {:.2} pt from its click point",
            offs.len(),
            worst
        );
        println!(
            "  hotkeys pressed again after a cancel left no line: {}",
            AGAIN.load(std::sync::atomic::Ordering::Relaxed)
        );
        println!("  targets covered by a window above the apps, left out: {covered}");
        if let Some((on, max)) = hootkey_pid().and_then(hootkey_tap) {
            println!(
                "  Hootkey's keyboard tap: on {on}, the system's latency figure {max:.1} ms (not its own time); found off before a label key {} times",
                TAP_OFF.load(std::sync::atomic::Ordering::Relaxed)
            );
        }
        let failed: Vec<&Value> = rows
            .iter()
            .filter(|r| !r["ok"].as_bool().unwrap_or(false))
            .collect();
        for r in failed {
            println!(
                "  failed: round {} {} display {} {}: {}",
                r["round"],
                r["app"].as_str().unwrap_or(""),
                r["display"],
                r["action"].as_str().unwrap_or(""),
                r["why"].as_str().unwrap_or("")
            );
        }
    }

    // --- ends: what ends a hint session (D-064) -----------------------------

    const TAB: u16 = 0x30;
    /// From the hotkey until the hints are up.
    const HINTS_UP_MS: u64 = 450;

    /// A left click where the cursor is, as the user's.
    fn click_here() {
        let (x, y) = cursor();
        for t in [CGEventType::LeftMouseDown, CGEventType::LeftMouseUp] {
            if let Some(e) =
                CGEvent::new_mouse_event(None, t, CGPoint { x, y }, CGMouseButton::Left)
            {
                post(&e);
            }
            sleep(ms(30));
        }
    }

    /// A scroll where the cursor is, by `pixels`. Zero is what two fingers
    /// resting on a trackpad send.
    fn scroll(pixels: i32) {
        if let Some(e) =
            CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, pixels, 0, 0)
        {
            post(&e);
        }
    }

    /// ⌘Tab, with ⌘ held 300 ms after Tab, as a user's quick switch.
    fn command_tab() {
        let c = command();
        modifier_event(c, true, c.flags);
        settle(c, true);
        sleep(ms(15));
        key_event(TAB, true, c.flags);
        sleep(ms(25));
        key_event(TAB, false, c.flags);
        sleep(ms(300));
        modifier_event(c, false, 0);
        settle(c, false);
    }

    /// Mission Control's key, through its app: it opens or closes.
    fn toggle_mission_control() -> Result<(), String> {
        Command::new("/usr/bin/open")
            .args(["-a", "Mission Control"])
            .status()
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn mission_control_up() -> bool {
        windows()
            .iter()
            .any(|w| w.layer == 19 && exe(w.pid) == "WindowManager")
    }

    /// Where `invoke` puts the cursor for a target: label a goes to it.
    fn near(target: Frame) -> (f64, f64) {
        let (cx, cy) = target.centre();
        (
            (cx + (target.w / 4.0).floor().min(3.0)).round(),
            (cy + (target.h / 4.0).floor().min(2.0)).round(),
        )
    }

    /// The hotkey with the cursor at `at`, then a wait for the hints. The
    /// log's length before it.
    fn hints_up(at: (f64, f64)) -> Result<u64, String> {
        safe_to_press()?;
        move_cursor(at);
        sleep(ms(150));
        let from = log_len();
        hotkey();
        sleep(ms(HINTS_UP_MS));
        Ok(from)
    }

    /// The first label, a, aa or aaa, with ⌥ so that at most the cursor
    /// moves: a key at a time, while Hootkey's tap is on (otherwise the key
    /// would reach the app in front), until the invoke after `from` ends.
    fn type_label_a_move(from: u64) -> Result<Option<Value>, String> {
        for _ in 0..3 {
            safe_to_press()?;
            let pid = hootkey_pid().ok_or("Hootkey is no longer running")?;
            wait_for(ms(500), || hootkey_tap(pid).filter(|t| t.0).map(|_| ()))
                .ok_or("Hootkey's keyboard tap is off; not typing a label")?;
            press(KEY_A, Action::Move.held());
            if let Some(line) = line_within(from, ms(400)) {
                return Ok(Some(line));
            }
        }
        Ok(line_within(from, ms(1100)))
    }

    /// Whether an invoke ended because the screen changed under it.
    fn ends_by_change(line: Option<&Value>) -> bool {
        matches!(
            line.and_then(|l| l["outcome"].as_str()),
            Some("app" | "space" | "stale")
        )
    }

    fn line_within(from: u64, limit: Duration) -> Option<Value> {
        wait_for(limit, || log_since(from).pop())
    }

    /// Hints still up after `from` taken down by the hotkey, and its line.
    fn end_with_hotkey(from: u64) -> Result<Value, String> {
        safe_to_press()?;
        hotkey();
        line_within(from, ms(1500)).ok_or_else(|| "no line after the hotkey".to_string())
    }

    fn ends(args: &[String]) -> Result<(), String> {
        let mut out = std::env::temp_dir().join("hootkey-ends.jsonl");
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--out" => out = PathBuf::from(it.next().ok_or("--out needs a value")?),
                other => return Err(format!("unknown option {other}\n{USAGE}")),
            }
        }
        if !trusted() {
            ask_for_trust();
            return Err("drive.app isn't allowed under Accessibility".into());
        }
        if locked() {
            return Err("the screen is locked".into());
        }
        let hootkey = hootkey_pid().ok_or("Hootkey isn't running (no panels)")?;
        let d = displays()?.into_iter().next().ok_or("no display")?;
        if let Some(w) = above_apps(d.frame).first() {
            return Err(format!(
                "a window of {} at layer {} covers the main display",
                exe(w.pid),
                w.layer
            ));
        }
        let other = windows()
            .iter()
            .find(|w| w.layer == 0 && exe(w.pid) == "Claude" && w.frame.w >= 400.0)
            .map(|w| w.pid)
            .ok_or("Claude has no window on screen, to switch to")?;
        println!("Hootkey pid {hootkey}; results to {}", out.display());
        let work = std::env::temp_dir().join(format!("hootkey-drive-{}", std::process::id()));
        fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let mut file = fs::File::create(&out).map_err(|e| e.to_string())?;
        let front_before = front_pid();
        let cursor_before = cursor();
        let finder = Finder::new(&work, 1)?;
        let window = finder.window(&d)?;
        let placed = Instant::now();
        sleep(ms(2000));
        let (took, tries, right) = finder.fresh(&window, placed, FRESH_LIMIT)?;
        println!("Finder's window: hints right {right} after {took:.1} s, {tries} moves");
        if let Some(wait) = FIRST_SETTLE.checked_sub(placed.elapsed()) {
            sleep(wait);
        }
        let mut rows = Vec::new();
        let result = (|| -> Result<(), String> {
            let app = El::app(finder.pid);
            let home = window.frame().ok_or("our window has no frame")?;
            let aim = |name: &str| -> Result<Frame, String> {
                let row = Finder::row(&window, name).ok_or(format!("no row {name}"))?;
                Finder::aim(&row).ok_or_else(|| "no cell".to_string())
            };
            // Clear of the rows and the status bar: a click there selects
            // nothing.
            let empty = (home.x + home.w * 0.6, home.y + home.h - 140.0);
            let mut add =
                |case: &str, expected: &str, line: Option<&Value>, ok: bool, note: &str| {
                    let outcome = line.and_then(|l| l["outcome"].as_str()).unwrap_or("none");
                    let row = json!({
                        "case": case,
                        "expected": expected,
                        "outcome": outcome,
                        "ok": ok,
                        "note": note,
                        "hints": line.map(|l| l["hints"].clone()),
                        "mark_ms": line.map(|l| l["mark_ms"].clone()),
                        "show_ms": line.map(|l| l["show_ms"].clone()),
                        "total_ms": line.map(|l| l["total_ms"].clone()),
                    });
                    println!(
                        "{:<28} expected {:<14} got {:<8} {}{}",
                        case,
                        expected,
                        outcome,
                        if ok { "ok" } else { "NOT OK" },
                        if note.is_empty() {
                            String::new()
                        } else {
                            format!(" ({note})")
                        }
                    );
                    let _ = writeln!(file, "{row}");
                    rows.push(row);
                };
            let settle_front = || {
                raise(&app, &window);
                sleep(ms(800));
            };

            // A pick, with nothing changed: it acts.
            settle_front();
            let c1 = aim("c1")?;
            let a = invoke(c1, Action::Click)?;
            let line = a.record.as_ref();
            let selected = Finder::row(&window, "c1").is_some_and(|r| Finder::selected(&r));
            let got = line.and_then(|l| l["outcome"].as_str()) == Some("click");
            add(
                "pick, nothing changed",
                "click",
                line,
                got && selected,
                if selected { "" } else { "not selected" },
            );
            sleep(ms(600));
            let m1 = aim("m1")?;
            let a = invoke(m1, Action::Move)?;
            let (cx, cy) = m1.centre();
            let landed = (a.landed.0 - cx).abs() <= 1.0 && (a.landed.1 - cy).abs() <= 1.0;
            let line = a.record.as_ref();
            let got = line.and_then(|l| l["outcome"].as_str()) == Some("move");
            add(
                "move, nothing changed",
                "move",
                line,
                got && landed,
                if landed { "" } else { "not landed" },
            );
            sleep(ms(600));

            // The user's mouse.
            let from = hints_up(empty)?;
            if let Some(l) = log_since(from).pop() {
                add("click", "mouse", Some(&l), false, "ended before the click");
            } else {
                click_here();
                let line = line_within(from, ms(1500));
                let ok = line.as_ref().and_then(|l| l["outcome"].as_str()) == Some("mouse");
                add("click", "mouse", line.as_ref(), ok, "");
                if line.is_none() {
                    end_with_hotkey(from)?;
                }
            }
            sleep(ms(600));
            let from = hints_up(empty)?;
            scroll(-40);
            let line = line_within(from, ms(1500));
            let ok = line.as_ref().and_then(|l| l["outcome"].as_str()) == Some("mouse");
            add("scroll", "mouse", line.as_ref(), ok, "");
            if line.is_none() {
                end_with_hotkey(from)?;
            }
            sleep(ms(600));

            // A scroll that moves nothing, then 1.5 s of nothing: the hints
            // stay up, so showing them changed no app.
            let from = hints_up(empty)?;
            scroll(0);
            sleep(ms(1500));
            let early = log_since(from).pop();
            let line = match &early {
                Some(l) => l.clone(),
                None => end_with_hotkey(from)?,
            };
            let ok = early.is_none() && line["outcome"].as_str() == Some("cancel");
            add(
                "still scroll, then 1.5 s",
                "cancel",
                Some(&line),
                ok,
                if early.is_some() {
                    "ended by itself"
                } else {
                    ""
                },
            );
            sleep(ms(600));

            // Another app in front, without a key.
            settle_front();
            let from = hints_up(near(c1))?;
            El::app(other).set_bool("AXFrontmost", true);
            let line = line_within(from, ms(1500));
            let ok = line.as_ref().and_then(|l| l["outcome"].as_str()) == Some("app");
            add("another app in front", "app", line.as_ref(), ok, "");
            if line.is_none() {
                end_with_hotkey(from)?;
            }
            settle_front();

            // ⌘Tab with hints up: the grab takes it, or it gets through.
            let from = hints_up(near(c1))?;
            command_tab();
            let line = line_within(from, ms(1200));
            let note = match line.as_ref().and_then(|l| l["outcome"].as_str()) {
                Some("app") => "got past the grab",
                None => "taken by the grab",
                Some(_) => "",
            };
            let line = match line {
                Some(l) => l,
                None => end_with_hotkey(from)?,
            };
            let ok = matches!(line["outcome"].as_str(), Some("app" | "cancel"));
            add("cmd-tab", "app or cancel", Some(&line), ok, note);
            settle_front();

            // The window under the label moved before it was typed.
            let from = hints_up(near(c1))?;
            let start = cursor();
            window.set_frame(Frame {
                x: home.x + 300.0,
                ..home
            });
            sleep(ms(500));
            let line = type_label_a_move(from)?;
            let still = (cursor().0 - start.0).abs() <= 0.5 && (cursor().1 - start.1).abs() <= 0.5;
            let ok = line.as_ref().and_then(|l| l["outcome"].as_str()) == Some("stale") && still;
            add(
                "window moved, label typed",
                "stale",
                line.as_ref(),
                ok,
                if still { "" } else { "the cursor moved" },
            );
            if line.is_none() {
                end_with_hotkey(from)?;
            }
            window.set_frame(home);
            settle_front();
            sleep(ms(2000));

            // Mission Control opened with hints up.
            let from = hints_up(near(c1))?;
            toggle_mission_control()?;
            let opened = wait_for(ms(2000), || mission_control_up().then_some(())).is_some();
            sleep(ms(600));
            let line = match log_since(from).pop() {
                Some(l) => Some(l),
                None => type_label_a_move(from)?,
            };
            let note = if opened {
                ""
            } else {
                "Mission Control not seen"
            };
            add(
                "Mission Control opened",
                "app, space or stale",
                line.as_ref(),
                opened && ends_by_change(line.as_ref()),
                note,
            );
            if line.is_none() {
                end_with_hotkey(from)?;
            }
            if mission_control_up() {
                toggle_mission_control()?;
                let _ = wait_for(ms(2000), || (!mission_control_up()).then_some(()));
            }
            sleep(ms(1000));

            // Hints in Mission Control (D-062), then it closed: the case
            // CodeRabbit found.
            settle_front();
            toggle_mission_control()?;
            if wait_for(ms(2000), || mission_control_up().then_some(())).is_none() {
                return Err("Mission Control didn't open".into());
            }
            sleep(ms(1200));
            let from = hints_up(d.frame.centre())?;
            toggle_mission_control()?;
            let closed = wait_for(ms(2000), || (!mission_control_up()).then_some(())).is_some();
            sleep(ms(800));
            let line = match log_since(from).pop() {
                Some(l) => Some(l),
                None => type_label_a_move(from)?,
            };
            let note = if closed {
                ""
            } else {
                "Mission Control still up"
            };
            add(
                "Mission Control closed",
                "app, space or stale",
                line.as_ref(),
                closed && ends_by_change(line.as_ref()),
                note,
            );
            if line.is_none() {
                end_with_hotkey(from)?;
            }
            if mission_control_up() {
                toggle_mission_control()?;
            }
            Ok(())
        })();
        if mission_control_up() {
            let _ = toggle_mission_control();
            sleep(ms(1000));
        }
        if let Err(e) = close_window(&window) {
            eprintln!("drive: {e}");
        }
        release_modifiers();
        move_cursor(cursor_before);
        if let Some(pid) = front_before {
            El::app(pid).set_bool("AXFrontmost", true);
        }
        let _ = fs::remove_dir_all(&work);
        let bad = rows
            .iter()
            .filter(|r| !r["ok"].as_bool().unwrap_or(false))
            .count();
        println!("{} cases, {bad} not as expected", rows.len());
        result
    }
}
