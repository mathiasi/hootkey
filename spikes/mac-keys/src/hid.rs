// SPDX-License-Identifier: GPL-3.0-or-later
//! Caps Lock remapped to F18 below the layer where macOS handles Caps Lock.
//!
//! macOS holds Caps Lock back and toggles caps lock in `IOHIDKeyboardFilter`,
//! a plugin of the HID event system, before any event tap sees the key
//! (Spike I). The same filter applies `UserKeyMapping` (TN2450, what
//! `hidutil property --set` writes) first, so with Caps Lock mapped to F18 the
//! filter never sees Caps Lock, and the tap gets a plain F18.
//!
//! The mapping is system-wide and outlives this process. So the original is
//! saved to this run's own [`restore_file`] before anything changes, and put
//! back by this process, by its watchdog, or by `mac-keys unmap`; the file
//! goes only once the keyboards read back the original.
//!
//! - **A file per run,** named by its process ID. A watchdog puts back only
//!   its own run's; `remap` and `unmap` only those of runs that are gone
//!   ([`restore_abandoned`]).
//! - **Only what is still set is undone:** with Caps Lock no longer F18 on any
//!   keyboard, the file goes and nothing is applied.
//! - **A file is written whole or not at all,** through a temporary file and
//!   a rename, and [`Mapping::from_json`] refuses a truncated one.
//! - **Hootkey's remap lock** (D-072, [`RemapLock`]): a run holds it while
//!   it runs and names itself in its owner record before it installs F18,
//!   and a run's file is put back only under it, while that record names
//!   the run. So neither undoes the other's remap.

use std::ffi::{c_char, c_void};
use std::fs;
use std::io::Write;
use std::marker::PhantomData;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::ptr::{self, NonNull};
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};

/// Usage page 7 (keyboard) in the high half, the usage in the low half.
pub const CAPS_LOCK: i64 = 0x7_0000_0039;
pub const F18: i64 = 0x7_0000_006D;

const KEY: &str = "UserKeyMapping";
const SRC: &str = "HIDKeyboardModifierMappingSrc";
const DST: &str = "HIDKeyboardModifierMappingDst";
/// `kIOHIDServiceCapsLockStateKey`.
const CAPS_STATE: &str = "HIDCapsLockState";

type Ref = *const c_void;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreateSimpleClient(allocator: Ref) -> Ref;
    fn IOHIDEventSystemClientCopyProperty(client: Ref, key: Ref) -> Ref;
    fn IOHIDEventSystemClientSetProperty(client: Ref, key: Ref, value: Ref) -> u8;
    fn IOHIDEventSystemClientCopyServices(client: Ref) -> Ref;
    fn IOHIDServiceClientCopyProperty(service: Ref, key: Ref) -> Ref;
    fn IOHIDServiceClientSetProperty(service: Ref, key: Ref, value: Ref) -> u8;
    fn IOHIDServiceClientConformsTo(service: Ref, page: u32, usage: u32) -> u32;
    fn IOHIDServiceClientGetRegistryID(service: Ref) -> Ref;
    fn IOServiceMatching(name: *const c_char) -> Ref;
    fn IOServiceGetMatchingService(main_port: u32, matching: Ref) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connect: *mut u32) -> i32;
    fn IOServiceClose(connect: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOHIDSetModifierLockState(connect: u32, selector: i32, state: bool) -> i32;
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

pub use hootkey_input::machid::RemapLock;

const RESTORE_PREFIX: &str = "remap-restore-";

/// How run `pid` is named in Hootkey's owner record: by its file.
pub fn run_name(pid: u32) -> String {
    restore_file(pid).display().to_string()
}

/// Where run `pid`'s original mapping waits to be put back. Outside the
/// repository, so writing it never needs access to a removable volume, and
/// the same for every build.
pub fn restore_file(pid: u32) -> PathBuf {
    support_dir().join(format!("{RESTORE_PREFIX}{pid}.json"))
}

/// The restore files there are, with their runs' process IDs. No folder
/// means none; a folder or an entry that can't be read is an error, since a
/// file in it may hold an original.
pub fn restore_files() -> Result<Vec<(u32, PathBuf)>, String> {
    let dir = support_dir();
    let at = |e: std::io::Error| format!("{}: {e}", dir.display());
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(at(e)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(at)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some(pid) = name
            .strip_prefix(RESTORE_PREFIX)
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(|p| p.parse().ok())
        {
            files.push((pid, entry.path()));
        }
    }
    files.sort();
    Ok(files)
}

pub fn watchdog_log() -> PathBuf {
    support_dir().join("remap-watchdog.log")
}

/// Held by a `remap` run from before it looks for other runs until it ends,
/// so two runs started together can't both pass that look before either
/// has saved its file. The lock goes with the process however it ends; a
/// watchdog doesn't inherit it.
pub struct RunLock(#[allow(dead_code)] fs::File);

impl RunLock {
    pub fn take() -> Result<Self, String> {
        let path = support_dir().join("remap.lock");
        let at = |e: std::io::Error| format!("{}: {e}", path.display());
        fs::create_dir_all(support_dir()).map_err(at)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(at)?;
        // SAFETY: an open file's descriptor, locked for as long as `file`
        // lives.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("another remap is running; wait for it to end".into());
        }
        Ok(Self(file))
    }
}

fn support_dir() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/dev.hootkey.mac-keys")
}

/// A `UserKeyMapping`: pairs of source and destination usages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mapping(pub Vec<(i64, i64)>);

impl Mapping {
    /// This mapping with Caps Lock going to F18, whatever it went to before.
    pub fn merged(&self) -> Self {
        let mut pairs: Vec<(i64, i64)> = self
            .0
            .iter()
            .copied()
            .filter(|(src, _)| *src != CAPS_LOCK)
            .collect();
        pairs.push((CAPS_LOCK, F18));
        Self(pairs)
    }

    pub fn has_remap(&self) -> bool {
        self.0.contains(&(CAPS_LOCK, F18))
    }

    /// What `hidutil property --set` takes, in decimal.
    pub fn to_json(&self) -> String {
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(s, d)| format!("{{\"{SRC}\":{s},\"{DST}\":{d}}}"))
            .collect();
        format!("{{\"{KEY}\":[{}]}}", pairs.join(","))
    }

    /// Reads what [`Mapping::to_json`] wrote.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let numbers = |key: &str| -> Vec<i64> {
            let pattern = format!("\"{key}\":");
            text.match_indices(&pattern)
                .filter_map(|(at, m)| {
                    let rest = text[at + m.len()..].trim_start();
                    let end = rest
                        .find(|c: char| !c.is_ascii_digit())
                        .unwrap_or(rest.len());
                    rest[..end].parse().ok()
                })
                .collect()
        };
        let (sources, destinations) = (numbers(SRC), numbers(DST));
        // A file cut short ends before its closing brackets.
        if !text.contains(KEY)
            || !text.trim_end().ends_with("]}")
            || sources.len() != destinations.len()
        {
            return Err(format!("not a saved mapping: {text}"));
        }
        Ok(Self(sources.into_iter().zip(destinations).collect()))
    }

    fn from_cf(value: Option<CFRetained<CFType>>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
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
            let entry =
                unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(entry) };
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
        Ok(Self(pairs))
    }

    fn to_cf(&self) -> CFRetained<CFArray<CFDictionary<CFString, CFNumber>>> {
        let (src, dst) = (CFString::from_str(SRC), CFString::from_str(DST));
        let entries: Vec<_> = self
            .0
            .iter()
            .map(|&(s, d)| {
                let (s, d) = (CFNumber::new_i64(s), CFNumber::new_i64(d));
                CFDictionary::from_slices(&[&*src, &*dst], &[&*s, &*d])
            })
            .collect();
        CFArray::from_retained_objects(&entries)
    }
}

impl std::fmt::Display for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(s, d)| format!("0x{s:X} -> 0x{d:X}"))
            .collect();
        f.write_str(&pairs.join(", "))
    }
}

struct Client(CFRetained<CFType>);

/// A keyboard's service client. It borrows the event system client it came
/// from: setting a property on a service whose client is gone aborts in
/// IOKit (`__IOHIDEventSystemClientTerminationCallback`, run 8's first try).
struct Keyboard<'a> {
    service: CFRetained<CFType>,
    id: i64,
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
            .map(|service| {
                // SAFETY: a live service client; the ID isn't retained, so
                // it's read while the service lives.
                let id = unsafe {
                    let id = IOHIDServiceClientGetRegistryID(raw(&*service));
                    id.cast::<CFType>()
                        .as_ref()
                        .and_then(|n| n.downcast_ref::<CFNumber>())
                        .and_then(CFNumber::as_i64)
                        .unwrap_or(0)
                };
                Keyboard {
                    service,
                    id,
                    client: PhantomData,
                }
            })
            .collect()
    }

    fn mapping(&self) -> Result<Mapping, String> {
        let key = CFString::from_str(KEY);
        // SAFETY: a live client and a CFString key; the result is owned.
        Mapping::from_cf(owned(unsafe {
            IOHIDEventSystemClientCopyProperty(self.raw(), raw(&*key))
        }))
    }
}

impl Keyboard<'_> {
    fn mapping(&self) -> Result<Mapping, String> {
        let key = CFString::from_str(KEY);
        // SAFETY: a live service client and a CFString key; owned result.
        Mapping::from_cf(owned(unsafe {
            IOHIDServiceClientCopyProperty(raw(&*self.service), raw(&*key))
        }))
    }

    fn set(&self, key: &str, value: Ref) -> bool {
        let key = CFString::from_str(key);
        // SAFETY: a live service client, a CFString key and a CF value.
        unsafe { IOHIDServiceClientSetProperty(raw(&*self.service), raw(&*key), value) != 0 }
    }
}

/// What the event system and each keyboard say the mapping is.
pub fn describe() -> Result<String, String> {
    use std::fmt::Write as _;
    let client = Client::new()?;
    let mut out = String::new();
    let _ = writeln!(out, "event system client: {}", show(&client.mapping()));
    for k in client.keyboards() {
        let _ = writeln!(out, "keyboard 0x{:X}: {}", k.id, show(&k.mapping()));
    }
    Ok(out)
}

fn show(m: &Result<Mapping, String>) -> String {
    match m {
        Ok(m) => m.to_string(),
        Err(e) => format!("unreadable ({e})"),
    }
}

/// The mapping the keyboards have now, if they all have the same.
pub fn current() -> Result<Mapping, String> {
    let client = Client::new()?;
    let keyboards = client.keyboards();
    let mut seen: Option<Mapping> = None;
    for k in &keyboards {
        let m = k.mapping()?;
        match &seen {
            Some(first) if *first != m => {
                return Err(format!(
                    "the keyboards' mappings differ ({first} against {m}); \
                     not changing them"
                ));
            }
            _ => seen = Some(m),
        }
    }
    seen.ok_or_else(|| "no keyboard among the HID services".into())
}

/// Whether every keyboard reads back `mapping`, within half a second.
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
        if start.elapsed() > Duration::from_millis(500) {
            return false;
        }
        sleep(Duration::from_millis(50));
    }
}

/// Sets `mapping`, trying each way in turn until every keyboard reads it
/// back, and says which way that was: the client-level call, or the call on
/// each keyboard service. Both are in this process, so nothing can set the
/// mapping after it is gone: a hidutil child, the third way until #77's
/// review, could have, after a watchdog had put the original back.
pub fn apply(mapping: &Mapping) -> Result<&'static str, String> {
    let client = Client::new()?;
    let value = mapping.to_cf();
    let key = CFString::from_str(KEY);
    let mut tried = Vec::new();
    for way in ["the event system client", "each keyboard service"] {
        let set = match way {
            // SAFETY: a live client, a CFString key and a CFArray value.
            "the event system client" => unsafe {
                IOHIDEventSystemClientSetProperty(client.raw(), raw(&*key), raw(&*value)) != 0
            },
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
            "{way}: {}",
            if set {
                "said yes, but the keyboards don't read it back"
            } else {
                "refused"
            }
        ));
    }
    Err(format!("couldn't set {mapping}: {}", tried.join("; ")))
}

/// Saves this run's original before anything changes, to disk and synced,
/// so the watchdog or `unmap` can put it back if this process can't. Written
/// to a temporary file first, so the restore file is whole or absent.
pub fn save(original: &Mapping) -> Result<(), String> {
    let path = restore_file(std::process::id());
    let temp = path.with_extension("tmp");
    let at = |p: &PathBuf, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(support_dir()).map_err(|e| at(&support_dir(), e))?;
    let mut file = fs::File::create(&temp).map_err(|e| at(&temp, e))?;
    file.write_all(original.to_json().as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| at(&temp, e))?;
    fs::rename(&temp, &path).map_err(|e| at(&path, e))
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

/// Puts back run `pid`'s saved original, if it has one and Caps Lock is
/// still F18, and deletes its file once the keyboards read it back. Done
/// under `remapper`, Hootkey's remap lock: when its owner record names
/// another run, Hootkey's or a later spike's, any F18 is that run's, and the
/// file goes with nothing put back. Says what it did; `None` if that run
/// saved nothing.
pub fn restore_run(pid: u32, remapper: &RemapLock) -> Result<Option<String>, String> {
    let path = restore_file(pid);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let owner = remapper.owner()?;
    let what = if !owner.is_empty() && owner != run_name(pid) {
        format!(
            "{owner} remapped Caps Lock since, so any F18 is that run's, and nothing was put back"
        )
    } else if still_mapped()? {
        let original = Mapping::from_json(&text)?;
        format!("put the mapping back ({})", apply(&original)?)
    } else {
        "Caps Lock wasn't F18 any more, so nothing was put back".into()
    };
    match fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {e}", path.display()))
        }
        _ => Ok(Some(what)),
    }
}

/// Puts back the originals of runs that are gone, for `remap` before it
/// starts and for `unmap`. A run that `alive` says still runs keeps its
/// file, and is returned. A gone run's watchdog gets a second to put its
/// own back first. Fails, having put nothing back, when the restore files
/// can't be listed.
pub fn restore_abandoned(
    remapper: &RemapLock,
    alive: impl Fn(u32) -> bool,
) -> Result<(Vec<String>, Vec<u32>), String> {
    let mut done = Vec::new();
    let mut running = Vec::new();
    for (pid, path) in restore_files()? {
        if alive(pid) {
            running.push(pid);
            continue;
        }
        let start = Instant::now();
        while path.exists() && start.elapsed() < Duration::from_secs(1) {
            sleep(Duration::from_millis(50));
        }
        match restore_run(pid, remapper) {
            Ok(Some(what)) => done.push(format!("run {pid}: {what}")),
            Ok(None) => done.push(format!("run {pid}: its watchdog put it back")),
            Err(e) => done.push(format!("run {pid}: couldn't put it back: {e}")),
        }
    }
    Ok((done, running))
}

/// Puts this run's original back when dropped, if [`Remapped::restore`]
/// didn't. Holds Hootkey's remap lock until then.
pub struct Remapped {
    remapper: RemapLock,
    done: bool,
}

impl Remapped {
    /// After [`save`], and after this run is named in `remapper`'s owner
    /// record: from here on, the original is put back however this scope
    /// ends.
    pub fn new(remapper: RemapLock) -> Self {
        Self {
            remapper,
            done: false,
        }
    }

    pub fn restore(mut self) -> Result<Option<String>, String> {
        self.done = true;
        restore_run(std::process::id(), &self.remapper)
    }
}

impl Drop for Remapped {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let message = match restore_run(std::process::id(), &self.remapper) {
            Ok(Some(what)) => what,
            Ok(None) => "no mapping to put back".into(),
            Err(e) => format!("couldn't put the mapping back: {e}; run: mac-keys unmap"),
        };
        let _ = writeln!(std::io::stderr(), "{message}");
    }
}

/// The ways [`set_caps`] can try, in order.
pub const CAPS_WAYS: [&str; 3] = [
    "each keyboard service",
    "the event system client",
    "IOHIDSystem",
];

/// Switches caps lock on or off by hand, one of [`CAPS_WAYS`]: Shift + Caps
/// Lock, while Caps Lock is F18.
pub fn set_caps(way: &str, on: bool) -> Result<(), String> {
    let value = raw(CFBoolean::new(on));
    match way {
        "each keyboard service" => {
            let client = Client::new()?;
            let keyboards = client.keyboards();
            let refused = keyboards
                .iter()
                .filter(|k| !k.set(CAPS_STATE, value))
                .count();
            if keyboards.is_empty() || refused > 0 {
                return Err(format!(
                    "{refused} of {} keyboards refused",
                    keyboards.len()
                ));
            }
            Ok(())
        }
        "the event system client" => {
            let client = Client::new()?;
            let key = CFString::from_str(CAPS_STATE);
            // SAFETY: a live client, a CFString key and a CFBoolean.
            if unsafe { IOHIDEventSystemClientSetProperty(client.raw(), raw(&*key), value) } != 0 {
                Ok(())
            } else {
                Err("refused".into())
            }
        }
        _ => caps_by_hid_system(on),
    }
}

/// The old way: `IOHIDSetModifierLockState` on a connection to IOHIDSystem.
#[allow(
    deprecated,
    reason = "libc points to the mach2 crate for mach_task_self"
)]
fn caps_by_hid_system(on: bool) -> Result<(), String> {
    // SAFETY: the matching dictionary is consumed by the lookup; the service
    // and the connection are released here.
    unsafe {
        let service = IOServiceGetMatchingService(0, IOServiceMatching(c"IOHIDSystem".as_ptr()));
        if service == 0 {
            return Err("no IOHIDSystem".into());
        }
        let mut connect = 0u32;
        // kIOHIDParamConnectType.
        let opened = IOServiceOpen(service, libc::mach_task_self(), 1, &raw mut connect);
        IOObjectRelease(service);
        if opened != 0 {
            return Err(format!("IOServiceOpen: 0x{opened:X}"));
        }
        // kIOHIDCapsLockState.
        let set = IOHIDSetModifierLockState(connect, 1, on);
        IOServiceClose(connect);
        if set != 0 {
            return Err(format!("IOHIDSetModifierLockState: 0x{set:X}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trips() {
        for m in [
            Mapping::default(),
            Mapping(vec![(CAPS_LOCK, F18)]),
            Mapping(vec![(0x7_0000_0004, 0x7_0000_0005), (CAPS_LOCK, F18)]),
        ] {
            assert_eq!(Mapping::from_json(&m.to_json()), Ok(m));
        }
    }

    #[test]
    fn merging_replaces_caps_lock_and_keeps_the_rest() {
        let other = (0x7_0000_0004, 0x7_0000_0005);
        let m = Mapping(vec![(CAPS_LOCK, 0x7_0000_0029), other]).merged();
        assert_eq!(m, Mapping(vec![other, (CAPS_LOCK, F18)]));
        assert!(m.has_remap());
    }

    #[test]
    fn a_stranger_file_is_refused() {
        assert!(Mapping::from_json("{\"Other\":[]}").is_err());
    }

    #[test]
    fn a_file_cut_short_is_refused() {
        let whole = Mapping(vec![(0x7_0000_0004, 0x7_0000_0005), (CAPS_LOCK, F18)]).to_json();
        for end in 1..whole.len() {
            assert!(
                Mapping::from_json(&whole[..end]).is_err(),
                "{}",
                &whole[..end]
            );
        }
        assert!(Mapping::from_json(&whole).is_ok());
        assert_eq!(
            Mapping::from_json(&Mapping::default().to_json()),
            Ok(Mapping::default())
        );
    }
}
