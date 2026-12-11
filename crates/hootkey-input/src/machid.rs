// SPDX-License-Identifier: GPL-3.0-or-later
//! Caps Lock mapped to F18 in `UserKeyMapping`, and put back (D-072), with
//! [`crate::macremap`]'s mapping.
//!
//! - **Setting it** goes through a simple HID event system client, which
//!   needs no root and no entitlement: the keyboard filter restricts
//!   remapping letters, digits and punctuation only (Spike I's run 8). Every
//!   keyboard must read it back within half a second, or the call on each
//!   keyboard service is tried.
//! - **Putting it back.** The mapping is system-wide and outlives the
//!   process. [`CapsRemap`] saves the original to a file, synced, before
//!   anything changes, and deletes it once the keyboards read the original
//!   back. A run that ended without putting it back leaves the file for
//!   [`restore_leftover`]. The app's guard process calls it when Hootkey
//!   ends, and the app calls it when it starts.
//! - **Undoing only what is Hootkey's.** Whatever puts the original back
//!   first checks that some keyboard still maps Caps Lock to F18
//!   ([`crate::macremap::leftover`]). After a restart, or once something
//!   else replaced the mapping, it changes nothing.
//! - **Shift + Caps Lock:** [`set_caps_lock`] switches caps lock by hand.
//! - **The client outlives its keyboards.** A keyboard's service client
//!   borrows the event system client it came from: a property set on one
//!   whose client is gone aborts in IOKit (run 8's first try).

#![allow(unsafe_code, reason = "IOKit's HID event system client calls")]

use std::ffi::c_void;
use std::fs;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{CGEventFlags, CGEventSource, CGEventSourceStateID};

use crate::macremap::{DST, KEY, Leftover, Mapping, SRC, leftover};

/// `kIOHIDServiceCapsLockStateKey`.
const CAPS_STATE: &str = "HIDCapsLockState";

/// How long every keyboard may take to read a mapping back.
const READ_BACK: Duration = Duration::from_millis(500);

type Ref = *const c_void;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreateSimpleClient(allocator: Ref) -> Ref;
    fn IOHIDEventSystemClientSetProperty(client: Ref, key: Ref, value: Ref) -> u8;
    fn IOHIDEventSystemClientCopyServices(client: Ref) -> Ref;
    fn IOHIDServiceClientCopyProperty(service: Ref, key: Ref) -> Ref;
    fn IOHIDServiceClientSetProperty(service: Ref, key: Ref, value: Ref) -> u8;
    fn IOHIDServiceClientConformsTo(service: Ref, page: u32, usage: u32) -> u32;
}

fn raw<T: ?Sized>(object: &T) -> Ref {
    ptr::from_ref(object).cast()
}

/// Takes ownership of a +1 reference, if there is one.
fn owned(r: Ref) -> Option<CFRetained<CFType>> {
    // SAFETY: every caller passes the result of a Create or Copy call, which
    // the caller owns.
    NonNull::new(r.cast_mut().cast::<CFType>()).map(|p| unsafe { CFRetained::from_raw(p) })
}

fn mapping_from_cf(value: Option<CFRetained<CFType>>) -> Result<Mapping, String> {
    let Some(value) = value else {
        return Ok(Mapping::default());
    };
    let array = value
        .downcast::<CFArray>()
        .map_err(|_| "the mapping isn't an array".to_string())?;
    // SAFETY: an array of CF objects; each is checked before use.
    let array = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(array) };
    let (src, dst) = (CFString::from_str(SRC), CFString::from_str(DST));
    let mut pairs = Vec::new();
    for i in 0..array.len() {
        let entry = array
            .get(i)
            .and_then(|e| e.downcast::<CFDictionary>().ok())
            .ok_or("a mapping entry isn't a dictionary")?;
        // SAFETY: string keys; each value is checked before use.
        let entry = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(entry) };
        let number = |key: &CFString| {
            entry
                .get(key)
                .and_then(|v| v.downcast_ref::<CFNumber>().and_then(CFNumber::as_i64))
        };
        match (number(&src), number(&dst)) {
            (Some(s), Some(d)) => pairs.push((s, d)),
            _ => return Err("a mapping entry lacks a source or destination".into()),
        }
    }
    Ok(Mapping(pairs))
}

fn mapping_to_cf(mapping: &Mapping) -> CFRetained<CFArray<CFDictionary<CFString, CFNumber>>> {
    let (src, dst) = (CFString::from_str(SRC), CFString::from_str(DST));
    let entries: Vec<_> = mapping
        .0
        .iter()
        .map(|&(s, d)| {
            let (s, d) = (CFNumber::new_i64(s), CFNumber::new_i64(d));
            CFDictionary::from_slices(&[&*src, &*dst], &[&*s, &*d])
        })
        .collect();
    CFArray::from_retained_objects(&entries)
}

struct Client(CFRetained<CFType>);

/// A keyboard's service client, which borrows the event system client it
/// came from.
struct Keyboard<'a> {
    service: CFRetained<CFType>,
    client: PhantomData<&'a Client>,
}

impl Client {
    fn new() -> Result<Self, String> {
        // SAFETY: a null allocator is the default one.
        owned(unsafe { IOHIDEventSystemClientCreateSimpleClient(ptr::null()) })
            .map(Self)
            .ok_or_else(|| "no HID event system client".into())
    }

    fn raw(&self) -> Ref {
        raw(&*self.0)
    }

    fn set(&self, key: &str, value: Ref) -> bool {
        let key = CFString::from_str(key);
        // SAFETY: a live client, a CFString key and a CF value.
        unsafe { IOHIDEventSystemClientSetProperty(self.raw(), raw(&*key), value) != 0 }
    }

    /// The HID services that are keyboards (generic desktop, keyboard).
    fn keyboards(&self) -> Vec<Keyboard<'_>> {
        // SAFETY: a live client; the array is owned.
        let Some(services) = owned(unsafe { IOHIDEventSystemClientCopyServices(self.raw()) })
            .and_then(|s| s.downcast::<CFArray>().ok())
        else {
            return Vec::new();
        };
        // SAFETY: an array of service clients, used only through IOKit.
        let services = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(services) };
        (0..services.len())
            .filter_map(|i| services.get(i))
            .filter(|s| {
                // SAFETY: a live service client.
                unsafe { IOHIDServiceClientConformsTo(raw(&**s), 1, 6) != 0 }
            })
            .map(|service| Keyboard {
                service,
                client: PhantomData,
            })
            .collect()
    }
}

impl Keyboard<'_> {
    fn mapping(&self) -> Result<Mapping, String> {
        let key = CFString::from_str(KEY);
        // SAFETY: a live service client and a CFString key; owned result.
        mapping_from_cf(owned(unsafe {
            IOHIDServiceClientCopyProperty(raw(&*self.service), raw(&*key))
        }))
    }

    fn set(&self, key: &str, value: Ref) -> bool {
        let key = CFString::from_str(key);
        // SAFETY: a live service client, a CFString key and a CF value.
        unsafe { IOHIDServiceClientSetProperty(raw(&*self.service), raw(&*key), value) != 0 }
    }
}

/// The mapping the keyboards have now, if they all have the same.
pub fn current() -> Result<Mapping, String> {
    let client = Client::new()?;
    let mut seen: Option<Mapping> = None;
    for k in &client.keyboards() {
        let m = k.mapping()?;
        match &seen {
            Some(first) if *first != m => {
                return Err(format!(
                    "the keyboards' mappings differ ({first} against {m})"
                ));
            }
            _ => seen = Some(m),
        }
    }
    seen.ok_or_else(|| "no keyboard among the HID services".into())
}

/// Whether any keyboard maps Caps Lock to F18 now. Not knowing is an
/// error, not a no: with no keyboard to read, or one whose mapping can't be
/// read, the saved original stays for a later try.
pub fn still_mapped() -> Result<bool, String> {
    let client = Client::new()?;
    let keyboards = client.keyboards();
    if keyboards.is_empty() {
        return Err(
            "no keyboard among the HID services, so whether Caps Lock is F18 isn't known".into(),
        );
    }
    let mut unreadable = None;
    for k in &keyboards {
        match k.mapping() {
            Ok(m) if m.has_remap() => return Ok(true),
            Ok(_) => {}
            Err(e) => unreadable = Some(e),
        }
    }
    match unreadable {
        Some(e) => Err(format!(
            "a keyboard's mapping can't be read ({e}), so whether Caps Lock is F18 isn't known"
        )),
        None => Ok(false),
    }
}

/// Whether every keyboard reads back `mapping`, within [`READ_BACK`].
fn agrees(client: &Client, mapping: &Mapping) -> bool {
    let start = Instant::now();
    loop {
        let keyboards = client.keyboards();
        if !keyboards.is_empty()
            && keyboards
                .iter()
                .all(|k| k.mapping().is_ok_and(|m| m == *mapping))
        {
            return true;
        }
        if start.elapsed() > READ_BACK {
            return false;
        }
        sleep(Duration::from_millis(20));
    }
}

/// Sets `mapping` until every keyboard reads it back, and says which way
/// did it: the client-level call, or the call on each keyboard service.
pub fn apply(mapping: &Mapping) -> Result<&'static str, String> {
    let client = Client::new()?;
    let value = mapping_to_cf(mapping);
    let mut tried = Vec::new();
    for way in ["the event system client", "each keyboard service"] {
        let set = match way {
            "the event system client" => client.set(KEY, raw(&*value)),
            // Every keyboard is tried, refused or not; the read-back says
            // whether it worked.
            _ => {
                let keyboards = client.keyboards();
                let refused = keyboards
                    .iter()
                    .filter(|k| !k.set(KEY, raw(&*value)))
                    .count();
                refused == 0
            }
        };
        if agrees(&client, mapping) {
            return Ok(way);
        }
        tried.push(format!(
            "{way} {}",
            if set {
                "said yes, but the keyboards don't read it back"
            } else {
                "refused"
            }
        ));
    }
    Err(format!("couldn't set {mapping}: {}", tried.join("; ")))
}

fn read_saved(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Saves `original`, to disk and synced, before anything changes. Written
/// to a temporary file first, so the file is whole or absent.
fn save(path: &Path, original: &Mapping) -> Result<(), String> {
    let temp = path.with_extension("tmp");
    let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
    }
    let mut file = fs::File::create(&temp).map_err(|e| at(&temp, e))?;
    file.write_all(original.to_json().as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| at(&temp, e))?;
    fs::rename(&temp, path).map_err(|e| at(path, e))
}

fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// Puts back what a run that ended without doing so saved in `path`, if
/// Caps Lock is still F18. Says what it did; `None` if nothing was saved.
pub fn restore_leftover(path: &Path) -> Result<Option<String>, String> {
    let saved = read_saved(path)?;
    let mapped = saved.is_some() && still_mapped()?;
    let what = match leftover(saved.as_deref(), mapped) {
        Leftover::Nothing => return Ok(None),
        Leftover::Stale => "Caps Lock wasn't F18 any more, so nothing was put back".to_string(),
        Leftover::Restore(original) => {
            let way = apply(&original)?;
            format!("put back the mapping from before, {original}, through {way}")
        }
        Leftover::Unreadable => {
            let without = current()?.without_remap();
            let way = apply(&without)?;
            format!("the saved mapping was unreadable; took Caps Lock to F18 out ({way})")
        }
    };
    remove(path)?;
    Ok(Some(what))
}

/// Caps Lock mapped to F18 until [`CapsRemap::restore`], or until dropped.
#[derive(Debug)]
pub struct CapsRemap {
    /// Where the original waits, for a guard to put back.
    file: Option<PathBuf>,
    original: Mapping,
    /// Put back for now, while secure input is on.
    lifted: bool,
    done: bool,
}

impl CapsRemap {
    /// Saves the original to `file`, if given, then maps Caps Lock to F18.
    /// A file that is already there holds the original of a remap that
    /// couldn't put it back, which is still the one to keep.
    pub fn apply(file: Option<PathBuf>) -> Result<Self, String> {
        let current = current()?;
        if let Some(src) = current.other_to_f18() {
            return Err(format!(
                "0x{src:X} already goes to F18 ({current}), and the tap would take it for Caps Lock"
            ));
        }
        let saved = match &file {
            Some(path) => read_saved(path)?,
            None => None,
        };
        let original = match &saved {
            Some(text) => Mapping::from_json(text).unwrap_or_else(|_| current.without_remap()),
            None => current,
        };
        if saved.is_none()
            && let Some(path) = &file
        {
            save(path, &original)?;
        }
        let remap = Self {
            file,
            original,
            lifted: false,
            done: false,
        };
        // On an error, `remap` is dropped and puts back whatever got set.
        let way = apply(&remap.original.merged())?;
        tracing::info!(original = %remap.original, way, "Caps Lock is F18");
        Ok(remap)
    }

    pub fn lifted(&self) -> bool {
        self.lifted
    }

    /// Puts the original back for now, keeping the saved file.
    pub fn lift(&mut self) -> Result<(), String> {
        if !self.lifted {
            apply(&self.original)?;
            self.lifted = true;
        }
        Ok(())
    }

    /// Maps Caps Lock to F18 again after [`CapsRemap::lift`].
    pub fn reapply(&mut self) -> Result<(), String> {
        if self.lifted {
            apply(&self.original.merged())?;
            self.lifted = false;
        }
        Ok(())
    }

    /// Puts the original back, if Caps Lock is still F18, and deletes the
    /// saved file. Says how.
    pub fn restore(mut self) -> Result<&'static str, String> {
        self.done = true;
        self.put_back()
    }

    fn put_back(&self) -> Result<&'static str, String> {
        // When the keyboards can't be read, put it back anyway.
        let way = if still_mapped().unwrap_or(true) {
            apply(&self.original)?
        } else {
            "nothing to undo"
        };
        if let Some(path) = &self.file {
            remove(path)?;
        }
        Ok(way)
    }
}

impl Drop for CapsRemap {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        match self.put_back() {
            Ok(way) => tracing::info!(way, "Caps Lock put back"),
            Err(e) => tracing::error!("couldn't put Caps Lock back: {e}"),
        }
    }
}

/// Whether caps lock is on, by the HID system's state.
pub fn caps_lock_on() -> bool {
    CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState)
        .contains(CGEventFlags::MaskAlphaShift)
}

/// Switches caps lock on or off by hand, light included: through the
/// client, or failing that on each keyboard service. Says which way.
pub fn set_caps_lock(on: bool) -> Result<&'static str, String> {
    let value = raw(CFBoolean::new(on));
    let client = Client::new()?;
    if client.set(CAPS_STATE, value) {
        return Ok("the event system client");
    }
    let keyboards = client.keyboards();
    let refused = keyboards
        .iter()
        .filter(|k| !k.set(CAPS_STATE, value))
        .count();
    if keyboards.is_empty() || refused > 0 {
        return Err(format!(
            "the client refused, and {refused} of {} keyboards",
            keyboards.len()
        ));
    }
    Ok("each keyboard service")
}
