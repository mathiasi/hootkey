// SPDX-License-Identifier: GPL-3.0-or-later
//! Caps Lock mapped to F18 in `UserKeyMapping`, and put back (D-072), with
//! [`crate::macremap`]'s mapping.
//!
//! - **Setting it** goes through a simple HID event system client, which
//!   needs no root and no entitlement: the keyboard filter restricts
//!   remapping letters, digits and punctuation only (Spike I's run 8). Every
//!   keyboard must read it back within half a second, or the call on each
//!   keyboard service is tried.
//! - **Only Caps Lock's entry is Hootkey's.** Every change reads each
//!   keyboard's mapping as it is now and replaces Caps Lock's entry alone
//!   ([`crate::macremap::undo`], [`crate::macremap::redo`]), so an entry
//!   changed meanwhile, by System Settings or hidutil, stays. A keyboard
//!   where Caps Lock isn't F18 is left alone when the remap is undone. When
//!   a keyboard can't be read, nothing is written.
//! - **Putting it back.** The mapping is system-wide and outlives the
//!   process. [`CapsRemap`] saves where Caps Lock went before to a file,
//!   synced, before anything changes, and deletes it once the keyboards read
//!   Caps Lock back. A run that ended without putting it back leaves the
//!   file for [`restore_leftover`]. The app's guard process calls it when
//!   Hootkey ends, and the app and the examples call it when they start
//!   ([`restore_leftovers`]): every run's file goes in Hootkey's folder,
//!   [`remap_dir`].
//! - **One remapper at a time,** [`RemapLock`]: Hootkey, its examples and
//!   Spike I's `mac-keys` hold it while Caps Lock is theirs, and write their
//!   run's name in its owner record before they install F18, so that a
//!   leftover never puts back over a later run's remap.
//! - **The guard,** [`Guard`]: a process of its own that runs
//!   [`restore_leftover`] when the program that started it ends, whichever
//!   way. It holds a lock beside the file until it's done, so that a new run
//!   waits for it rather than writing the mapping at the same time
//!   ([`wait_for_guard`]).
//! - **Shift + Caps Lock:** [`set_caps_lock`] switches caps lock by hand.
//! - **The client outlives its keyboards.** A keyboard's service client
//!   borrows the event system client it came from: a property set on one
//!   whose client is gone aborts in IOKit (run 8's first try).

#![allow(unsafe_code, reason = "IOKit's HID event system client calls")]

use std::ffi::c_void;
use std::fs;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{CGEventFlags, CGEventSource, CGEventSourceStateID};

use crate::macremap::{
    DST, KEY, Leftover, Mapping, SRC, describe, leftover, owed_first, plan, read_form, redo,
    save_form, undo,
};

/// `kIOHIDServiceCapsLockStateKey`.
const CAPS_STATE: &str = "HIDCapsLockState";

/// How long the remap lock is waited for: one who holds it may just be
/// putting a remap back, which takes about a second at most.
const REMAP_LOCK_WAIT: Duration = Duration::from_secs(3);

/// How long a run waits for an earlier run's guard to finish putting that
/// run's remap back. A guard is done in about a second at most: a read-back
/// takes up to half a second for each of the two ways.
const GUARD_WAIT: Duration = Duration::from_secs(3);

/// How each run's saved file is named in [`remap_dir`], with its process ID.
const RUN_FILE: &str = "caps-lock-remap-";

/// How long a new guard may take to hold its lock and say so.
const GUARD_READY: Duration = Duration::from_secs(3);

/// What a guard writes once it holds its lock.
const READY: u8 = b'R';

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
    fn property(&self, key: &str) -> Option<CFRetained<CFType>> {
        let key = CFString::from_str(key);
        // SAFETY: a live service client and a CFString key; owned result.
        owned(unsafe { IOHIDServiceClientCopyProperty(raw(&*self.service), raw(&*key)) })
    }

    /// Its mapping now ([`read_mapping`]). Never proof of a write:
    /// [`Keyboard::written`] is for that.
    fn mapping(&self) -> Result<Mapping, String> {
        read_mapping(|key| self.property(key))
    }

    /// Whether the keyboard reads `want` back as a value. A mapping that was
    /// written reads back as one, an empty one too, whichever way it was
    /// set (measured 2026-12-12 on both keyboards here), so no value, which
    /// a failed read also gives, never counts as written.
    fn written(&self, want: &Mapping) -> bool {
        self.property(KEY)
            .is_some_and(|value| mapping_from_cf(Some(value)).is_ok_and(|m| m == *want))
    }

    fn set(&self, key: &str, value: Ref) -> bool {
        let key = CFString::from_str(key);
        // SAFETY: a live service client, a CFString key and a CF value.
        unsafe { IOHIDServiceClientSetProperty(raw(&*self.service), raw(&*key), value) != 0 }
    }
}

/// A keyboard's mapping through `read`, its property reads. No value is no
/// mapping only if the keyboard filter, which keeps the mapping, answers for
/// caps lock's state, and the mapping, read again after that, still gives
/// none; anything else is an error, so nothing is written and a saved file
/// stays. A read that failed gives no value too, and taken for "no mapping"
/// it would let a put-back skip a keyboard still on F18 and delete the
/// file; a failed read passing would take two failed mapping reads either
/// side of one that answered. Caps lock's state comes from the filter each
/// time, about 0.2 ms here as the mapping does; `PrimaryUsagePage` comes
/// from the client's copy in 0.01 ms and proves nothing.
///
/// No value can't simply count as unproven: a keyboard connected after the
/// remap reads none (Spike I), and a put-back that could never finish
/// would keep its file, and so refuse the remap, for good.
fn read_mapping(
    mut read: impl FnMut(&str) -> Option<CFRetained<CFType>>,
) -> Result<Mapping, String> {
    if let Some(value) = read(KEY) {
        return mapping_from_cf(Some(value));
    }
    if read(CAPS_STATE).is_none() {
        return Err("the keyboard's mapping can't be read, and its filter doesn't answer".into());
    }
    match read(KEY) {
        Some(value) => mapping_from_cf(Some(value)),
        None => Ok(Mapping::default()),
    }
}

/// Every keyboard's mapping now. An error when there's no keyboard, or one
/// can't be read: then nothing may be written on what the mapping is.
fn read_all<'a>(client: &'a Client) -> Result<Vec<(Keyboard<'a>, Mapping)>, String> {
    let keyboards = client.keyboards();
    if keyboards.is_empty() {
        return Err("no keyboard among the HID services".into());
    }
    keyboards
        .into_iter()
        .map(|k| {
            let m = k
                .mapping()
                .map_err(|e| format!("a keyboard's mapping can't be read: {e}"))?;
            Ok((k, m))
        })
        .collect()
}

/// Every keyboard's mapping now, as [`read_all`].
fn mappings() -> Result<Vec<Mapping>, String> {
    let client = Client::new()?;
    Ok(read_all(&client)?.into_iter().map(|(_, m)| m).collect())
}

/// Whether every keyboard in `want` reads back its mapping, within
/// [`READ_BACK`]; with `want` empty, every keyboard reads back `all`.
fn reads_back(client: &Client, want: &[(Keyboard<'_>, Mapping)], all: Option<&Mapping>) -> bool {
    let start = Instant::now();
    loop {
        let done = match all {
            Some(mapping) => {
                let keyboards = client.keyboards();
                !keyboards.is_empty() && keyboards.iter().all(|k| k.written(mapping))
            }
            None => want.iter().all(|(k, mapping)| k.written(mapping)),
        };
        if done {
            return true;
        }
        if start.elapsed() > READ_BACK {
            return false;
        }
        sleep(Duration::from_millis(20));
    }
}

/// Rewrites each keyboard's mapping through `change`, from its mapping now
/// ([`rewrite_checked`] with nothing to check).
fn rewrite(change: impl Fn(&Mapping) -> Option<Mapping>) -> Result<Option<&'static str>, String> {
    rewrite_checked(|_| Ok(()), change)
}

/// The writes to make: each keyboard that `change` changes, from its mapping
/// now, once `check` has passed those very mappings.
fn writes<'a>(
    client: &'a Client,
    check: &mut impl FnMut(&[Mapping]) -> Result<(), String>,
    change: &impl Fn(&Mapping) -> Option<Mapping>,
) -> Result<(Vec<(Keyboard<'a>, Mapping)>, usize), String> {
    let keyboards = read_all(client)?;
    let live: Vec<Mapping> = keyboards.iter().map(|(_, m)| m.clone()).collect();
    check(&live)?;
    let count = keyboards.len();
    let targets = keyboards
        .into_iter()
        .filter_map(|(k, live)| change(&live).map(|new| (k, new)))
        .collect();
    Ok((targets, count))
}

/// Rewrites each keyboard's mapping through `change`, from its mapping now:
/// `None` leaves that keyboard as it is. `check` sees the mappings each
/// write is built from first, and can refuse them, or save what they
/// replace. When every keyboard changes to the same mapping, the
/// client-level call sets it, as run 8 did; if that doesn't hold, the
/// keyboards are read again, so that a change made meanwhile isn't written
/// over, and each that still needs it is set on its own. Done once every
/// changed keyboard reads its mapping back. Says which way, or `None` when
/// no keyboard needed a change.
fn rewrite_checked(
    mut check: impl FnMut(&[Mapping]) -> Result<(), String>,
    change: impl Fn(&Mapping) -> Option<Mapping>,
) -> Result<Option<&'static str>, String> {
    let client = Client::new()?;
    let (mut targets, count) = writes(&client, &mut check, &change)?;
    let Some((_, first)) = targets.first() else {
        return Ok(None);
    };
    let first = first.clone();
    let mut tried = Vec::new();
    if targets.len() == count && targets.iter().all(|(_, m)| *m == first) {
        let value = mapping_to_cf(&first);
        let set = client.set(KEY, raw(&*value));
        if reads_back(&client, &[], Some(&first)) {
            return Ok(Some("the event system client"));
        }
        tried.push(format!(
            "the event system client {}",
            if set {
                "said yes, but the keyboards don't read it back"
            } else {
                "refused"
            }
        ));
        targets = writes(&client, &mut check, &change)?.0;
        if targets.is_empty() {
            // It held after all, if late.
            return Ok(Some("the event system client"));
        }
    }
    // Every keyboard is tried, refused or not; the read-back says whether it
    // worked.
    let refused = targets
        .iter()
        .filter(|(k, m)| !k.set(KEY, raw(&*mapping_to_cf(m))))
        .count();
    if reads_back(&client, &targets, None) {
        return Ok(Some("each keyboard service"));
    }
    tried.push(format!(
        "each keyboard service: {refused} of {} refused, and the rest don't all read it back",
        targets.len()
    ));
    Err(format!("couldn't change the mapping: {}", tried.join("; ")))
}

/// The saved file's bytes, if there is one. An error only when it can't be
/// read at all; what it holds is [`crate::macremap::read_form`]'s to judge.
fn read_saved(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Saves where Caps Lock went before, to disk and synced, before anything
/// changes. Written to a temporary file first, so the file is whole or
/// absent.
fn save(path: &Path, before: Option<i64>) -> Result<(), String> {
    let temp = path.with_extension("tmp");
    let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| at(dir, e))?;
    }
    let mut file = fs::File::create(&temp).map_err(|e| at(&temp, e))?;
    file.write_all(save_form(before).as_bytes())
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

/// Puts back what a run that ended without doing so saved in `path`:
/// wherever Caps Lock is still F18, it goes back where it went before. Says
/// what it did; `None` if nothing was saved. The file goes only once that
/// is done, or once no keyboard maps Caps Lock to F18; a keyboard that
/// can't be read, or a change that doesn't hold, keeps it for a later try.
pub fn restore_leftover(path: &Path) -> Result<Option<String>, String> {
    let saved = read_saved(path)?;
    let (before, note) = match leftover(saved.as_deref()) {
        Leftover::Nothing => return Ok(None),
        Leftover::Before(before) => (before, String::new()),
        Leftover::Unreadable(e) => (None, format!(", since the saved file can't be read ({e})")),
    };
    let remapper = RemapLock::take()?;
    // Every run writes its name here before it installs F18, so a name
    // other than this one's is a later run's, whose F18 any now is: this
    // run's went before it, and putting this run's entry back would undo
    // that run's remap. A record that can't be read is an error, and the
    // file stays.
    let owner = remapper.owner()?;
    if !owner.is_empty() && owner != remap_owner(Some(path)) {
        remove(path)?;
        return Ok(Some(format!(
            "{owner} remapped Caps Lock since, so any F18 is that run's, and nothing was put back"
        )));
    }
    let what = match rewrite(|live| undo(live, before))? {
        None => "Caps Lock wasn't F18 any more, so nothing was put back".to_string(),
        Some(way) => format!(
            "put Caps Lock back to {} through {way}{note}",
            describe(before)
        ),
    };
    remove(path)?;
    Ok(Some(what))
}

/// [`plan`] on the mappings a write is built from: where Caps Lock went
/// before. A destination that differs from what `saved` holds is saved to
/// `file` first, and becomes what `saved` holds.
fn adopt(
    keyboards: &[Mapping],
    file: Option<&Path>,
    saved: &mut Option<Result<Option<i64>, String>>,
) -> Result<Option<i64>, String> {
    let (before, fresh) = plan(keyboards, saved.clone())?;
    if fresh && saved.as_ref() != Some(&Ok(before)) {
        if let Some(path) = file {
            save(path, before)?;
        }
        *saved = Some(Ok(before));
    }
    Ok(before)
}

/// Caps Lock mapped to F18 until [`CapsRemap::restore`], or until dropped.
#[derive(Debug)]
pub struct CapsRemap {
    /// Held for as long as Caps Lock is this process's to remap.
    _remapper: RemapLock,
    /// Whether Caps Lock is known to be F18 now: not lifted, and not after
    /// a failed reapply. The tap takes F18 for Caps Lock only then.
    mapped: Arc<AtomicBool>,
    /// How many times the mapping was lifted ([`CapsRemap::asked_now`]).
    lifts: Arc<AtomicU64>,
    /// Where `before` waits, for a guard to put back.
    file: Option<PathBuf>,
    /// Where Caps Lock went before the remap.
    before: Option<i64>,
    /// Put back for now, while secure input is on.
    lifted: bool,
    /// The last lift or reapply failed, perhaps halfway: some keyboards may
    /// have changed and others not, so it's tried again.
    unsure: bool,
    done: bool,
}

impl CapsRemap {
    /// Saves where Caps Lock goes now to `file`, if given, then maps Caps
    /// Lock to F18 on every keyboard, keeping their other entries. When some
    /// keyboard has Caps Lock as F18 already, only this run's own file says
    /// where it went before ([`crate::macremap::plan`]). Planned and saved
    /// from the mappings the write is built from ([`adopt`]).
    pub fn apply(file: Option<PathBuf>) -> Result<Self, String> {
        let remapper = RemapLock::take()?;
        let mut saved = match &file {
            Some(path) => read_saved(path)?.map(|bytes| read_form(&bytes)),
            None => None,
        };
        let mut planned = None;
        let owner = remap_owner(file.as_deref());
        let done = rewrite_checked(
            |keyboards| {
                planned = Some(adopt(keyboards, file.as_deref(), &mut saved)?);
                // Before F18 goes in: a leftover of an earlier run then
                // knows that any F18 is this run's.
                remapper.set_owner(&owner)
            },
            redo,
        );
        let Some(before) = planned else {
            // Refused before anything was written.
            return Err(done.err().unwrap_or_default());
        };
        let remap = Self {
            _remapper: remapper,
            mapped: Arc::new(AtomicBool::new(false)),
            lifts: Arc::new(AtomicU64::new(0)),
            file,
            before,
            lifted: false,
            unsure: false,
            done: false,
        };
        // On an error, `remap` is dropped and undoes whatever got set.
        let way = done?.unwrap_or("nothing to change");
        remap.mapped.store(true, Ordering::Release);
        tracing::info!(before = describe(remap.before), way, "Caps Lock is F18");
        Ok(remap)
    }

    /// Whether Caps Lock is known to be F18 now, kept up to date: for the
    /// tap, which takes F18 for Caps Lock only then.
    pub fn mapped(&self) -> Arc<AtomicBool> {
        self.mapped.clone()
    }

    /// How many times the mapping was lifted, for the tap to read before
    /// [`CapsRemap::mapped`] when it asks for caps lock to be switched.
    pub fn lifts(&self) -> Arc<AtomicU64> {
        self.lifts.clone()
    }

    /// Whether a switch of caps lock asked for when [`CapsRemap::lifts`]
    /// read `lifts` is still to be done: Caps Lock is F18, and hasn't been
    /// lifted since. A lift counts after it clears `mapped`, so a press the
    /// tap saw at the new count never took F18 for Caps Lock, and one asked
    /// for before a lift is dropped, even after a reapply.
    pub fn asked_now(&self, lifts: u64) -> bool {
        self.mapped.load(Ordering::Acquire) && self.lifts.load(Ordering::Acquire) == lifts
    }

    /// Whether the mapping is known to follow `secure`: put back while
    /// secure input is on, F18 while it's off.
    pub fn settled(&self, secure: bool) -> bool {
        self.lifted == secure && !self.unsure
    }

    /// Puts Caps Lock back for now, wherever it's F18, keeping the saved
    /// file. Tried again after a failure, which may have changed some
    /// keyboards.
    pub fn lift(&mut self) -> Result<(), String> {
        self.lifted = true;
        self.mapped.store(false, Ordering::Release);
        self.lifts.fetch_add(1, Ordering::AcqRel);
        let done = rewrite(|live| undo(live, self.before)).map(drop);
        self.unsure = done.is_err();
        done
    }

    /// Maps Caps Lock to F18 again after [`CapsRemap::lift`], wherever it
    /// isn't, from each keyboard's mapping now. Where Caps Lock went
    /// meanwhile is the one to put back later: saved first if it changed. A
    /// key that went to F18 meanwhile refuses it. One that fails or is
    /// refused puts Caps Lock back wherever it is F18, as a failed
    /// [`CapsRemap::apply`] does: the tap doesn't take F18 for Caps Lock
    /// then, so a keyboard an earlier try left on F18 would send apps F18.
    /// It's tried again at the next look.
    pub fn reapply(&mut self) -> Result<(), String> {
        self.lifted = false;
        let mut done = self.redo_live();
        if let Err(e) = &done
            && let Err(back) = rewrite(|live| undo(live, self.before))
        {
            done = Err(format!("{e}; putting Caps Lock back failed too: {back}"));
        }
        self.unsure = done.is_err();
        self.mapped.store(done.is_ok(), Ordering::Release);
        done
    }

    /// A keyboard a failed lift left on F18 is put back first if another
    /// sends Caps Lock elsewhere now ([`owed_first`]): it is owed the saved
    /// destination, which mustn't be swapped for the other's.
    fn redo_live(&mut self) -> Result<(), String> {
        if owed_first(&mappings()?, self.before) {
            rewrite(|live| undo(live, self.before))?;
        }
        let mut saved = Some(Ok(self.before));
        let done = rewrite_checked(
            |keyboards| adopt(keyboards, self.file.as_deref(), &mut saved).map(drop),
            redo,
        );
        if let Some(Ok(before)) = saved {
            self.before = before;
        }
        done.map(drop)
    }

    /// Puts Caps Lock back wherever it is still F18, and deletes the saved
    /// file. Says how.
    pub fn restore(mut self) -> Result<&'static str, String> {
        self.done = true;
        self.put_back()
    }

    /// A keyboard that can't be read is an error, and keeps the file: no
    /// mapping is written on a guess.
    fn put_back(&self) -> Result<&'static str, String> {
        self.mapped.store(false, Ordering::Release);
        let way = rewrite(|live| undo(live, self.before))?.unwrap_or("nothing to undo");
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

/// The argument that makes a program the guard: the app, and the examples
/// that remap Caps Lock, check for it first thing.
pub const GUARD_ARG: &str = "caps-lock-guard";

/// The lock beside a run's file, which its guard holds until it's done.
pub fn guard_lock_path(file: &Path) -> PathBuf {
    file.with_extension("lock")
}

/// A lock on `path`'s file, held for as long as the value lives.
#[derive(Debug)]
pub struct FileLock {
    _file: fs::File,
}

impl FileLock {
    /// Takes the lock if it's free: `Ok(None)` while another process holds
    /// it.
    pub fn try_take(path: &Path) -> Result<Option<Self>, String> {
        let at = |e: io::Error| format!("{}: {e}", path.display());
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(at)?;
        }
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(at)?;
        // SAFETY: an open file's descriptor, locked for as long as `file`
        // lives; the lock goes with the process however it ends.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(Self { _file: file }));
        }
        match io::Error::last_os_error() {
            e if e.raw_os_error() == Some(libc::EWOULDBLOCK) => Ok(None),
            e => Err(at(e)),
        }
    }
}

/// How a run is named in the remap lock's owner record: by its saved file,
/// which names one run, or by its process while it has none.
fn remap_owner(file: Option<&Path>) -> String {
    file.map_or_else(
        || format!("process {}", std::process::id()),
        |path| path.display().to_string(),
    )
}

/// Takes the lock at `path`, waiting up to `wait` for it: `None` if it's
/// still held then.
fn wait_lock(path: &Path, wait: Duration) -> Result<Option<FileLock>, String> {
    let start = Instant::now();
    loop {
        if let Some(lock) = FileLock::try_take(path)? {
            return Ok(Some(lock));
        }
        if start.elapsed() > wait {
            return Ok(None);
        }
        sleep(Duration::from_millis(50));
    }
}

/// Waits up to `wait` for the guard of the run that saved `file` to be done,
/// and returns its lock, held. An error if it's still at work then: the
/// caller mustn't write the mapping while it may.
pub fn wait_for_guard(file: &Path, wait: Duration) -> Result<FileLock, String> {
    wait_lock(&guard_lock_path(file), wait)?.ok_or_else(|| {
        format!(
            "its guard still holds its lock after {} s: that run still goes on, or its \
             guard is still putting Caps Lock back",
            wait.as_secs()
        )
    })
}

/// Hootkey's support folder, where the remap's lock, its owner record and
/// every run's saved file go, whichever program remaps: then one look finds
/// what any run left ([`restore_leftovers`]).
pub fn remap_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or("no home folder, so nowhere for the remap's files")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Hootkey"))
}

/// The lock that whoever has Caps Lock remapped holds, Hootkey, one of its
/// examples or Spike I's `mac-keys`, in [`remap_dir`]: the mapping is the
/// whole system's, so one process remaps it at a time, and a leftover is put
/// back only while none does. Beside it, the owner record names the run that
/// last installed F18.
#[derive(Debug)]
pub struct RemapLock {
    _lock: FileLock,
    record: PathBuf,
}

impl RemapLock {
    /// Takes it, waiting up to [`REMAP_LOCK_WAIT`]; an error if it's still
    /// held then.
    pub fn take() -> Result<Self, String> {
        let dir = remap_dir()?;
        let path = dir.join("caps-remap.lock");
        let lock = wait_lock(&path, REMAP_LOCK_WAIT)?.ok_or_else(|| {
            format!(
                "another process, Hootkey, one of its examples or mac-keys, has Caps Lock \
                 remapped ({} is held)",
                path.display()
            )
        })?;
        Ok(Self {
            _lock: lock,
            record: dir.join("caps-remap.owner"),
        })
    }

    /// The run that last installed F18, by its name ([`remap_owner`]);
    /// empty if none has said.
    pub fn owner(&self) -> Result<String, String> {
        match fs::read_to_string(&self.record) {
            Ok(owner) => Ok(owner),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(format!("{}: {e}", self.record.display())),
        }
    }

    /// Names `owner` as the run that installs F18 next. Written to a
    /// temporary file and synced, then renamed over the record, so the
    /// record is always a whole name, the old one or the new.
    pub fn set_owner(&self, owner: &str) -> Result<(), String> {
        let temp = self.record.with_extension("tmp");
        let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
        let mut file = fs::File::create(&temp).map_err(|e| at(&temp, e))?;
        file.write_all(owner.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| at(&temp, e))?;
        fs::rename(&temp, &self.record).map_err(|e| at(&self.record, e))
    }
}

/// Where this process's remap saves where Caps Lock went before, in `dir`,
/// until it's put back: a file for each run, named by its process ID, so
/// that a run's guard only ever puts back its own.
pub fn run_file(dir: &Path) -> PathBuf {
    dir.join(format!("{RUN_FILE}{}.json", std::process::id()))
}

/// Every run's saved file in `dir` that is there, or whose guard's lock is:
/// the file's path either way, one for each run. No folder means none; a
/// folder or an entry that can't be read is an error, since a file in it
/// may hold where Caps Lock went.
pub fn leftover_files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let run = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix(RUN_FILE))
            .and_then(|n| n.strip_suffix(".json").or_else(|| n.strip_suffix(".lock")))
            .filter(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
        if let Some(pid) = run {
            files.push(dir.join(format!("{RUN_FILE}{pid}.json")));
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// What runs that ended without putting Caps Lock back left in `dir`, and
/// their guards did not: for a run to do before each remap, since another
/// program may have left one since, and to remap only if none is left.
/// Every run's file is looked at but `own`, this run's own once its guard
/// holds it: before that, one by this process's ID is an earlier run's.
/// Each run's guard is waited for ([`wait_for_guard`]), so that two
/// processes never write the mapping at once. Says what was done with each;
/// an error leaves that run's files for a later try.
pub fn restore_leftovers(dir: &Path, own: Option<&Path>) -> Vec<Result<String, String>> {
    let files = match leftover_files(dir) {
        Ok(files) => files,
        // The remap's own file goes in the same folder, so applying it
        // fails too, and says so.
        Err(e) => return vec![Err(format!("couldn't look for them: {e}"))],
    };
    files
        .into_iter()
        .filter(|file| Some(file.as_path()) != own)
        .filter_map(|file| restore_run(&file).transpose())
        .collect()
}

fn restore_run(file: &Path) -> Result<Option<String>, String> {
    let at = |e: String| format!("{}: {e}", file.display());
    let lock = wait_for_guard(file, GUARD_WAIT).map_err(at)?;
    let done = restore_leftover(file).map_err(at)?;
    let _ = fs::remove_file(guard_lock_path(file));
    drop(lock);
    Ok(done)
}

/// For an example that remaps Caps Lock: puts back what earlier runs left
/// ([`restore_leftovers`]), then gives where this run saves, in
/// [`remap_dir`], where the next run of any of them looks. Says what was
/// put back; an error while one is still left, as the app then refuses the
/// remap too.
pub fn run_file_after_leftovers() -> Result<(PathBuf, Vec<String>), String> {
    let dir = remap_dir()?;
    let mut done = Vec::new();
    for what in restore_leftovers(&dir, None) {
        done.push(what.map_err(|e| format!("another run's remap of Caps Lock: {e}"))?);
    }
    Ok((run_file(&dir), done))
}

/// The running guard. Its stdin is the pipe it watches; its stdout said it
/// was ready, and is kept open so that it never writes to a closed pipe.
#[derive(Debug)]
pub struct Guard {
    child: Child,
    _ready: ChildStdout,
}

impl Guard {
    /// Starts this program as the guard of the remap that saves in `file`:
    /// in a process group of its own, so that Ctrl+C in a terminal doesn't
    /// end it with the program. Returns once the guard holds the run's lock
    /// and has said so, within [`GUARD_READY`], so that no remap is set
    /// with a guard that may never take it; a guard that didn't is ended.
    pub fn spawn(file: &Path) -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg(GUARD_ARG)
            .arg(file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let ready = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("the guard has no stdout"))
            .and_then(wait_ready);
        match ready {
            Ok(out) => Ok(Self { child, _ready: out }),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(e)
            }
        }
    }

    /// Whether it still runs. One that ended is reaped.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// At the end of a clean run: closes the pipe and waits for the guard,
    /// which finds nothing to put back unless the program couldn't.
    pub fn end(mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

/// Waits up to [`GUARD_READY`] for a new guard's [`READY`].
fn wait_ready(mut out: ChildStdout) -> io::Result<ChildStdout> {
    let mut poll = libc::pollfd {
        fd: out.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let wait = i32::try_from(GUARD_READY.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: one pollfd for an open descriptor that `out` owns.
    match unsafe { libc::poll(&raw mut poll, 1, wait) } {
        0 => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "the guard didn't hold its lock within {} s",
                    GUARD_READY.as_secs()
                ),
            ));
        }
        n if n < 0 => return Err(io::Error::last_os_error()),
        _ => {}
    }
    let mut byte = [0];
    match out.read(&mut byte)? {
        1 if byte[0] == READY => Ok(out),
        _ => Err(io::Error::other(
            "the guard ended without holding its lock (see exits.jsonl)",
        )),
    }
}

/// The guard's work, in the guard's process: holds the run's lock, ignores
/// the quit signals, waits for its stdin to close, which happens when the
/// program that started it ends, whichever way, then puts back what `file`
/// saved ([`restore_leftover`]) and lets the lock go.
///
/// Without the lock it puts nothing back: whoever holds it, a new start
/// putting this run's remap back, is writing the mapping, and two writers
/// could leave a new remap undone. It says it's ready, on stdout, only once
/// it holds the lock and ignores the signals.
pub fn guard(file: &Path) -> Result<Option<String>, GuardFailed> {
    let lock_path = guard_lock_path(file);
    let Some(lock) = FileLock::try_take(&lock_path).map_err(GuardFailed::NoLock)? else {
        return Err(GuardFailed::NoLock(format!(
            "{} is held by another process, which puts this run's remap back itself",
            lock_path.display()
        )));
    };
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: plain call. An ignored signal no longer ends the process.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let mut out = io::stdout().lock();
    out.write_all(&[READY])
        .and_then(|()| out.flush())
        .map_err(|e| GuardFailed::NoLock(format!("couldn't say it's ready: {e}")))?;
    drop(out);
    let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
    let done = restore_leftover(file);
    if done.is_ok() {
        let _ = remove(&lock_path);
    }
    drop(lock);
    done.map_err(GuardFailed::Restore)
}

/// Why [`guard`] ended without putting a remap back.
#[derive(Debug, thiserror::Error)]
pub enum GuardFailed {
    /// It never held the run's lock, so it never started guarding: the
    /// program that started it is told so ([`Guard::spawn`]).
    #[error("the guard didn't start: {0}")]
    NoLock(String),
    /// The program ended, and its remap couldn't be put back.
    #[error("couldn't put it back: {0}")]
    Restore(String),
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use objc2_core_foundation::Type;

    use super::*;

    type Read = Option<CFRetained<CFType>>;

    /// Property reads that answer from `answers` in turn, and note which
    /// keys were asked.
    fn reads(answers: Vec<Read>) -> (impl FnMut(&str) -> Read, Rc<RefCell<Vec<String>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers = answers.into_iter();
        let read = move |key: &str| {
            log.borrow_mut().push(key.to_string());
            answers.next().flatten()
        };
        (read, asked)
    }

    fn state() -> Read {
        let value: &CFType = CFBoolean::new(false);
        Some(value.retain())
    }

    fn array(mapping: &Mapping) -> Read {
        let value: &CFType = &mapping_to_cf(mapping);
        Some(value.retain())
    }

    #[test]
    fn leftover_files_finds_each_run_once_by_its_file_or_its_guard_lock() {
        let dir = std::env::temp_dir().join(format!("hootkey-leftovers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(
            leftover_files(&dir).unwrap().is_empty(),
            "no folder, no files"
        );
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "caps-lock-remap-12.json",
            "caps-lock-remap-12.lock",
            "caps-lock-remap-7.lock",
            "caps-lock-remap-.json",
            "caps-lock-remap-x1.json",
            "caps-lock-remap-3.json.tmp",
            "caps-remap.lock",
            "caps-remap.owner",
        ] {
            fs::write(dir.join(name), "").unwrap();
        }
        let found = leftover_files(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            found,
            [
                dir.join("caps-lock-remap-12.json"),
                dir.join("caps-lock-remap-7.json")
            ]
        );
    }

    #[test]
    fn restore_leftovers_skips_this_runs_own_file_and_waits_on_another_runs_guard() {
        let dir = std::env::temp_dir().join(format!("hootkey-own-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // A run whose guard still holds its lock, and saved nothing: this
        // run's own once skipped, another's otherwise.
        let file = dir.join("caps-lock-remap-41.json");
        let _guard = FileLock::try_take(&guard_lock_path(&file))
            .unwrap()
            .unwrap();
        let start = Instant::now();
        let skipped = restore_leftovers(&dir, Some(&file));
        let quick = start.elapsed();
        let waited = restore_leftovers(&dir, None);
        let _ = fs::remove_dir_all(&dir);
        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(quick < Duration::from_secs(1), "{quick:?}");
        assert!(
            matches!(waited.as_slice(), [Err(e)] if e.contains("still holds its lock")),
            "{waited:?}"
        );
    }

    #[test]
    fn no_mapping_value_counts_only_when_the_filter_answers_and_it_reads_none_again() {
        let f18 = Mapping::default().merged();
        // A value is read as it is.
        let (read, asked) = reads(vec![array(&f18)]);
        assert_eq!(read_mapping(read), Ok(f18.clone()));
        assert_eq!(*asked.borrow(), [KEY]);
        // None, the filter answers, none again: no mapping.
        let (read, asked) = reads(vec![None, state(), None]);
        assert_eq!(read_mapping(read), Ok(Mapping::default()));
        assert_eq!(*asked.borrow(), [KEY, CAPS_STATE, KEY]);
        // The first mapping read failed and the second gives F18: still on
        // F18, not taken for put back.
        let (read, _) = reads(vec![None, state(), array(&f18)]);
        assert_eq!(read_mapping(read), Ok(f18));
        // The filter doesn't answer: an error, so nothing is written and
        // the saved file stays.
        let (read, asked) = reads(vec![None, None]);
        assert!(read_mapping(read).is_err());
        assert_eq!(*asked.borrow(), [KEY, CAPS_STATE]);
    }
}
