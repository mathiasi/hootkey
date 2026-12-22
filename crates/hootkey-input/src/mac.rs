// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS backends (D-032): the event tap around [`GrabState`], keyboard
//! layouts through `UCKeyTranslate`, and mouse input through enigo
//! ([`MacInjector`]).
//!
//! - The tap is active, at the session level, at the head, on a thread of
//!   its own with its own run loop, at the user-interactive QoS, and needs
//!   Accessibility only. Its callback does what M1's hook does and no more:
//!   about 0.2 ms in Spike I, where macOS switched a tap off when one key
//!   held it for 1.7 s. Nothing else runs on that thread, and before the
//!   hotkey is reported the callback makes no call that waits on another
//!   process.
//! - Key codes become `grab.rs`'s scan codes through [`mackeys`], by each
//!   event's own keyboard type.
//! - Whether a modifier is down, when the hotkey's key comes, is read from
//!   that event's own flags ([`mackeys::down_in`]), not from the system's
//!   live key state. That state runs ahead of a tap that gets its events
//!   late: in M3 step 7's driven run a hotkey was missed, most likely
//!   because the tap got it late and found ⌘ and ⇧ already up there, and the
//!   label keys after it went to the app in front. Reading it also waits on
//!   another process, which took up to 32 ms.
//! - The hotkey's ⌘ and ⌥ releases go through. `grab.rs` asks for its
//!   Windows disguise there, and nothing on the Mac needs one; swallowing the
//!   release would leave ⌘ stuck.
//! - Text that another program types comes with some key's code, A's or
//!   Space's in those looked at, and macOS doesn't mark it. The callback
//!   compares its text with the key's own, which the main thread reads with
//!   the layout ([`MacLayout`]), and passes it on if they differ (D-qars4).
//!   An "a" sent alone with A's code can't be told from the key, and text
//!   sent with a modifier down or caps lock on isn't looked at: both are read
//!   as keys. It compares only what the grab could take, so before the hotkey
//!   nothing, unless the hotkey's own key is A or Space.
//! - When macOS switches the tap off, for a slow callback or for user input,
//!   it is switched on again at once, and counted for the log.
//! - A panic in a callback ends there ([`catch_panic`]): the event is passed
//!   on, unless it's a remapped Caps Lock, and the keyboard's tap ends its
//!   grab.
//! - The tap counts its events, its own time, how old events are when it
//!   gets them, and its hotkeys, for the app's minute line
//!   ([`MacKeyboard::take_stats`]).
//! - With Caps Lock in the hotkey, Caps Lock is mapped to F18 while the tap
//!   runs (D-072, [`machid`]). macOS switches caps lock before any tap sees
//!   Caps Lock, but it applies the mapping first, so the tap gets F18 and
//!   gives `grab.rs` Caps Lock. A remapped Caps Lock that the hotkey doesn't
//!   take, such as Shift + Caps Lock, is swallowed too, and a thread of its
//!   own switches caps lock by hand. The callback itself makes no call to
//!   another process for it.
//! - Once a second, a thread of its own checks that Hootkey is still allowed
//!   under Accessibility, and removes the tap as soon as it isn't. Input is
//!   reported to freeze system-wide when Accessibility is revoked while an
//!   active tap runs. Whether a second is soon enough isn't known: that
//!   freeze isn't tested, as agreed in the spike plan. The check asks
//!   another process and took up to 55 ms, which is why it isn't on the
//!   tap's thread. Since macOS 27.3 it asks about the whole Mac: 4 µs at
//!   the median, 4–12 µs at the 99th percentile and 0.35 ms at most, in two
//!   processes of 2 × 2,000 calls with nothing allowed. Each process's first
//!   call, which was `AXIsProcessTrusted`'s, took 29–52 ms (D-hht88).
//! - Carbon's keyboard calls abort the process off the main thread (Spike
//!   I), so [`MacKeyboard::new`] and [`MacLayout`] check that they're on it.
//!
//! [`ClickWatch`] is a second, listen-only tap, for the mouse buttons and
//! the wheel: it reports whether the clicks [`MacInjector`] sends reach an
//! app, for the invoke log, and the user's own button-downs and scrolls
//! while the keyboard is grabbed, which end the hints (D-064).
//!
//! With secure input on (a password field has the keyboard), macOS shows a
//! tap almost no keys, so the hotkey can't work; [`secure_input`] says when.
//! A remapped Caps Lock would do nothing there either. So while Caps Lock is
//! remapped, the same thread checks four times a second, or once a second
//! after a minute without input (D-un76w), and puts the mapping back until
//! secure input goes off. It also puts the mapping back when Accessibility
//! goes.

#![allow(
    unsafe_code,
    reason = "the event tap, Carbon's keyboard layout calls and the run loop"
)]

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::{CStr, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use enigo::{Button, Coordinate, Direction, Enigo, Mouse, NewConError, Settings};
use hootkey_core::{GlobalPoint, PhysicalKey, Timestamp};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource,
    CFRunLoopSourceContext, CFString, CFType, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use crate::grab::{Decision, GrabState, RawKey};
use crate::machid::{self, CapsRemap};
use crate::mackeys::{self, KeyboardKind, KindTable, OwnText};
use crate::macremap::{self, CapsPress, F18};
use crate::scancode::ModifierKey;
use crate::{
    HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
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
    ) -> i32;
    fn LMGetKbdType() -> u8;
    fn KBGetLayoutType(keyboard_type: i16) -> u32;
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(object: *const c_void);
}

/// `mach_timebase_info_data_t`: mach ticks times `numer / denom` are
/// nanoseconds.
#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

// libSystem's.
unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
    fn clock_gettime_nsec_np(clock: u32) -> u64;
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
}

/// `CLOCK_UPTIME_RAW`: the time since startup, less sleep, in nanoseconds.
const CLOCK_UPTIME_RAW: u32 = 8;
/// `QOS_CLASS_USER_INTERACTIVE`.
const QOS_USER_INTERACTIVE: u32 = 0x21;

/// `kUCKeyActionDisplay`: what a key shows, not what it types.
const DISPLAY: u16 = 3;
/// `kUCKeyTranslateNoDeadKeysMask`.
const NO_DEAD_KEYS: u32 = 1;

/// What someone let Hootkey control, under Privacy & Security. The list is
/// Accessibility, which macOS 27.3 calls System & App Protection Override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Off,
    /// Single apps only, which macOS 27.3 offers. A tap can be made then, but
    /// none of the keys typed in two trials reached it (D-hht88).
    SomeApps,
    /// What the tap and the clicks need.
    WholeMac,
}

impl Access {
    /// From macOS's answer about the whole Mac, which is None before 27.3,
    /// and `AXIsProcessTrusted`'s. Since 27.3 the latter is also yes when a
    /// single app is allowed; before, it can only mean the whole Mac.
    fn of(whole_mac: Option<bool>, trusted: impl Fn() -> bool) -> Self {
        match whole_mac {
            Some(true) => Self::WholeMac,
            Some(false) if trusted() => Self::SomeApps,
            None if trusted() => Self::WholeMac,
            _ => Self::Off,
        }
    }
}

/// What Hootkey is allowed to control now.
pub fn accessibility() -> Access {
    // SAFETY: takes nothing and reads a permission.
    Access::of(whole_mac(false), || unsafe { AXIsProcessTrusted() })
}

/// Whether Hootkey may control the whole Mac. Allowed for some apps only,
/// the answer is no.
pub fn accessibility_trusted() -> bool {
    accessibility() == Access::WholeMac
}

/// Like [`accessibility_trusted`], but when Hootkey isn't allowed, macOS may
/// ask the user, or list it, switched off. It may also do neither, as on
/// macOS 27.3, which logged `notEntitled` and showed nothing (D-hht88), so the
/// user needs a way to the switch as well.
pub fn ask_for_accessibility() -> bool {
    if let Some(allowed) = whole_mac(true) {
        return allowed;
    }
    // SAFETY: a CFString constant that lives as long as the process.
    let prompt: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
    let options =
        CFDictionary::<CFString, CFBoolean>::from_slices(&[prompt], &[CFBoolean::new(true)]);
    // SAFETY: the options hold what the call reads: the prompt key, with a
    // CFBoolean.
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
}

/// Whether macOS can allow an app for some apps only, so that the user has
/// to choose the whole Mac: since 27.3.
pub fn can_allow_some_apps() -> bool {
    some_apps_option().is_some()
}

/// Asks about the whole Mac. None before macOS 27.3, which has no such
/// question.
fn whole_mac(prompt: bool) -> Option<bool> {
    let SomeApps(target, all_apps) = some_apps_option()?;
    // SAFETY: a CFString constant that lives as long as the process.
    let ask: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
    let values: [&CFType; 2] = [all_apps.as_ref(), CFBoolean::new(prompt).as_ref()];
    let options = CFDictionary::<CFString, CFType>::from_slices(&[target, ask], &values);
    // SAFETY: the options hold what the call reads: the target key, with a
    // CFString, and the prompt key, with a CFBoolean.
    Some(unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) })
}

/// `kAXTrustedCheckOptionTargetBundleIdentifier` and its value for every
/// app, `kAXTrustedCheckTargetAllApplications`.
#[derive(Clone, Copy)]
struct SomeApps(&'static CFString, &'static CFString);

// SAFETY: CFString isn't marked Send or Sync, since a CFMutableString is
// one too, but these two are constants of HIServices that never change and
// live as long as the process, and Core Foundation objects that nobody
// changes may be read from any thread.
unsafe impl Send for SomeApps {}
// SAFETY: as for Send.
unsafe impl Sync for SomeApps {}

/// The constants, looked up by name once: linked against, they would keep
/// Hootkey from starting before macOS 27.3, and each lookup searches every
/// library that is loaded.
fn some_apps_option() -> Option<SomeApps> {
    static FOUND: OnceLock<Option<SomeApps>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let constant = |name: &CStr| {
            // SAFETY: looks a name up in the libraries that are loaded.
            let at = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
            // SAFETY: both names are CFStringRef constants of HIServices,
            // which live as long as the process; a missing one is null.
            unsafe { at.cast::<*const CFString>().as_ref()?.as_ref() }
        };
        Some(SomeApps(
            constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?,
            constant(c"kAXTrustedCheckTargetAllApplications")?,
        ))
    })
}

/// Whether secure input is on: a password field (or an app that asked for
/// it) has the keyboard, and taps see almost no keys.
pub fn secure_input() -> bool {
    // SAFETY: takes nothing and reads a flag.
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// The system's time since the last input of any kind; none if its answer
/// makes no sense, so that the Mac counts as in use.
fn system_idle() -> Duration {
    /// `kCGAnyInputEventType`.
    const ANY_INPUT: u32 = !0;
    let seconds = CGEventSource::seconds_since_last_event_type(
        CGEventSourceStateID::CombinedSessionState,
        CGEventType(ANY_INPUT),
    );
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}

/// How long since the last input: the `system`'s time, or since the tap's
/// last key if that is shorter. The system doesn't count the keys that the
/// tap swallows, so capture's idle rule counts Hootkey's use as well.
fn input_idle(system: Duration, last_key: Option<Timestamp>, now: Timestamp) -> Duration {
    last_key.map_or(system, |t| system.min(now.duration_since(t)))
}

/// The Mac key codes the system counts as down, of the ones a keyboard has.
/// For checking that nothing is left stuck.
pub fn keys_down() -> Vec<u16> {
    (0..0x80u16)
        .filter(|&c| CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, c))
        .collect()
}

fn on_main_thread() -> bool {
    match (CFRunLoop::main(), CFRunLoop::current()) {
        (Some(main), Some(this)) => CFRetained::as_ptr(&main) == CFRetained::as_ptr(&this),
        _ => false,
    }
}

/// The keyboard type of the keyboard last typed on, from any source.
fn last_keyboard_type() -> u8 {
    // SAFETY: takes nothing and returns a plain value.
    unsafe { LMGetKbdType() }
}

fn kind_of(keyboard_type: u8) -> KeyboardKind {
    // SAFETY: takes and returns plain values.
    KeyboardKind::from_layout_type(unsafe { KBGetLayoutType(i16::from(keyboard_type)) })
}

/// Where the tap is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapState {
    /// Not started, or stopped.
    Off,
    Running,
    /// Removed because Hootkey was no longer allowed under Accessibility.
    LostAccess,
}

impl TapState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Running,
            2 => Self::LostAccess,
            _ => Self::Off,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Running => 1,
            Self::LostAccess => 2,
        }
    }
}

/// What the tap's thread and the rest share.
#[derive(Debug)]
struct Status {
    state: AtomicU8,
    /// Times macOS switched the tap off and it was switched on again.
    reenabled: AtomicU64,
    /// When it last did, in ms since 1970, or 0.
    reenabled_unix_ms: AtomicU64,
    /// The keyboard type of the newest key event, or -1 before the first.
    keyboard_type: AtomicI64,
    /// When the tap got its newest key event ([`Timestamp`]), or 0 before
    /// the first.
    last_key: AtomicU64,
    /// What each of [`mackeys::TEXT_CODES`] gives by itself, an [`OwnText`]
    /// each: unknown until a [`MacLayout`] has read it.
    own_texts: [AtomicU64; mackeys::TEXT_CODES.len()],
    counts: Counts,
}

impl Status {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(TapState::Off.to_u8()),
            reenabled: AtomicU64::new(0),
            reenabled_unix_ms: AtomicU64::new(0),
            keyboard_type: AtomicI64::new(-1),
            last_key: AtomicU64::new(0),
            own_texts: Default::default(),
            counts: Counts::default(),
        }
    }

    /// Notes what the keys that text comes with give by themselves.
    fn set_own_texts(&self, own: impl Fn(u16) -> OwnText) {
        for (code, text) in mackeys::TEXT_CODES.into_iter().zip(&self.own_texts) {
            text.store(own(code).0, Ordering::Relaxed);
        }
    }

    /// What the key with this code gives by itself, if that is known.
    fn own_text(&self, code: u16) -> OwnText {
        mackeys::TEXT_CODES
            .iter()
            .position(|&c| c == code)
            .map_or_else(OwnText::default, |i| {
                OwnText(self.own_texts[i].load(Ordering::Relaxed))
            })
    }

    /// The tap got a key event.
    fn got_key(&self, at: Timestamp) {
        self.last_key.store(at.0.max(1), Ordering::Relaxed);
    }

    /// When it last did.
    fn last_key(&self) -> Option<Timestamp> {
        match self.last_key.load(Ordering::Relaxed) {
            0 => None,
            at => Some(Timestamp(at)),
        }
    }

    fn set(&self, state: TapState) {
        self.state.store(state.to_u8(), Ordering::Release);
    }
}

/// A callback that took this long or longer counts as slow.
pub const SLOW_CALLBACK: Duration = Duration::from_millis(5);
/// An event this old or older when the callback gets it counts as late.
/// The driver's hotkey lets ⇧ go 37 ms after Space goes down.
pub const LATE: Duration = Duration::from_millis(20);

/// How the tap did since it was last asked ([`MacKeyboard::take_stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapStats {
    /// Key and modifier events the callback got.
    pub events: u64,
    /// The callback's own time: the longest, and how many took
    /// [`SLOW_CALLBACK`] or more.
    pub callback_max: Duration,
    pub callbacks_slow: u64,
    /// How long ago events happened, by their own timestamps, when the
    /// callback got them: the longest, and how many were [`LATE`] or more.
    /// It is the time in the system and in the taps ahead of this one, and
    /// any wait for this tap's thread.
    pub age_max: Duration,
    pub late: u64,
    /// Hotkeys matched, and the oldest of them when the callback got it.
    pub hotkeys: u64,
    pub hotkey_age_max: Duration,
    /// Hotkeys the system's live key state, read just after, would have
    /// missed: it had one of their modifiers up while the hotkey's own
    /// flags had it down. The tap read that state before 2026-12-04.
    pub hotkeys_state_up: u64,
    /// Times macOS switched the tap off, for a callback too slow and for
    /// user input. It is switched on again each time.
    pub timeouts: u64,
    pub user_input: u64,
    /// The Accessibility check's longest time, on its own thread.
    pub trust_max: Duration,
}

/// [`TapStats`] as the threads count them, times in microseconds.
#[derive(Debug, Default)]
struct Counts {
    events: AtomicU64,
    callback_max_us: AtomicU64,
    callbacks_slow: AtomicU64,
    age_max_us: AtomicU64,
    late: AtomicU64,
    hotkeys: AtomicU64,
    hotkey_age_max_us: AtomicU64,
    hotkeys_state_up: AtomicU64,
    timeouts: AtomicU64,
    user_input: AtomicU64,
    trust_max_us: AtomicU64,
}

fn us(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

impl Counts {
    fn callback(&self, took: Duration) {
        self.events.fetch_add(1, Ordering::Relaxed);
        self.callback_max_us.fetch_max(us(took), Ordering::Relaxed);
        if took >= SLOW_CALLBACK {
            self.callbacks_slow.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn age(&self, age: Duration) {
        self.age_max_us.fetch_max(us(age), Ordering::Relaxed);
        if age >= LATE {
            self.late.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn hotkey(&self, age: Option<Duration>, state_up: bool) {
        self.hotkeys.fetch_add(1, Ordering::Relaxed);
        if let Some(age) = age {
            self.hotkey_age_max_us.fetch_max(us(age), Ordering::Relaxed);
        }
        if state_up {
            self.hotkeys_state_up.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn take(&self) -> TapStats {
        let n = |a: &AtomicU64| a.swap(0, Ordering::Relaxed);
        let t = |a: &AtomicU64| Duration::from_micros(a.swap(0, Ordering::Relaxed));
        TapStats {
            events: n(&self.events),
            callback_max: t(&self.callback_max_us),
            callbacks_slow: n(&self.callbacks_slow),
            age_max: t(&self.age_max_us),
            late: n(&self.late),
            hotkeys: n(&self.hotkeys),
            hotkey_age_max: t(&self.hotkey_age_max_us),
            hotkeys_state_up: n(&self.hotkeys_state_up),
            timeouts: n(&self.timeouts),
            user_input: n(&self.user_input),
            trust_max: t(&self.trust_max_us),
        }
    }
}

/// How long ago `ts`, an event's timestamp, was, given the clocks now:
/// the time since startup in nanoseconds, mach ticks and their timebase.
/// Core Graphics documents the timestamp in nanoseconds since startup, and
/// on Apple silicon it has been seen in mach ticks. Read the other way it
/// is hours off, or in the future, so the smaller age that isn't negative
/// is the one. `None` for an event without a timestamp.
fn age_from(ts: u64, uptime_ns: u64, ticks: u64, timebase: (u32, u32)) -> Option<Duration> {
    if ts == 0 {
        return None;
    }
    let as_ns = uptime_ns.checked_sub(ts);
    let as_ticks = ticks.checked_sub(ts).map(|t| {
        let ns = u128::from(t) * u128::from(timebase.0) / u128::from(timebase.1.max(1));
        u64::try_from(ns).unwrap_or(u64::MAX)
    });
    let ns = match (as_ns, as_ticks) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    Some(Duration::from_nanos(ns))
}

fn timebase() -> (u32, u32) {
    let mut t = Timebase { numer: 1, denom: 1 };
    // SAFETY: fills in the struct it is given.
    unsafe { mach_timebase_info(&raw mut t) };
    (t.numer, t.denom.max(1))
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// Runs a tap thread's run loop until another thread stops it, whenever that
/// is. `CFRunLoopStop` alone does nothing to a run loop that isn't running
/// yet, so a thread stopped just before would have to look now and then. A
/// signalled source stays signalled until its run loop handles it, so this
/// one sleeps until there is an event or a stop.
#[derive(Clone)]
struct StopSignal {
    stopped: Arc<AtomicBool>,
    run_loop: CFRetained<CFRunLoop>,
    source: CFRetained<CFRunLoopSource>,
}

// SAFETY: other threads only call `CFRunLoopSourceSignal` and
// `CFRunLoopWakeUp` through it, which Core Foundation allows from any thread,
// as it does retain and release.
unsafe impl Send for StopSignal {}

impl StopSignal {
    /// For the calling thread's run loop.
    fn new() -> Option<Self> {
        let run_loop = CFRunLoop::current()?;
        let mut context = CFRunLoopSourceContext {
            version: 0,
            info: ptr::null_mut(),
            retain: None,
            release: None,
            copyDescription: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(on_stop),
        };
        // SAFETY: a valid version 0 context, which the call copies.
        let source = unsafe { CFRunLoopSource::new(None, 0, &raw mut context) }?;
        // SAFETY: a constant of Core Foundation's.
        run_loop.add_source(Some(&source), unsafe { kCFRunLoopDefaultMode });
        Some(Self {
            stopped: Arc::default(),
            run_loop,
            source,
        })
    }

    /// Ends [`Self::run`], also if it hasn't begun yet. From any thread.
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.source.signal();
        self.run_loop.wake_up();
    }

    /// Runs the run loop until [`Self::stop`]. On the thread that made this.
    fn run(&self) {
        // SAFETY: a constant of Core Foundation's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        while !self.stopped.load(Ordering::Acquire) {
            // So long that Core Foundation sets no timer for it.
            CFRunLoop::run_in_mode(mode, 1e9, false);
        }
        self.source.invalidate();
    }
}

/// The stop source's callback, on the run loop's thread. Unlike the taps'
/// callbacks, it catches no panic. Its two calls go straight to Core
/// Foundation and can't panic, and a caught one would leave the run loop
/// asleep, with whoever stops the tap waiting for its thread for good.
unsafe extern "C-unwind" fn on_stop(_: *mut c_void) {
    if let Some(run_loop) = CFRunLoop::current() {
        run_loop.stop();
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// What the tap needs of a remap of Caps Lock ([`MacKeyboard::remap_caps_lock`]).
struct CapsLink {
    toggle: Sender<u64>,
    mapped: Arc<AtomicBool>,
    lifts: Arc<AtomicU64>,
}

/// What the tap's callback works with. It lives on the tap's thread only.
struct TapContext {
    grab: RefCell<GrabState>,
    events: Sender<HookEvent>,
    waker: Option<Waker>,
    kinds: Arc<KindTable>,
    status: Arc<Status>,
    /// The tap itself, to switch it on again from its callback.
    port: OnceCell<CFRetained<CFMachPort>>,
    /// While Caps Lock is F18: where a press of it that the hotkey doesn't
    /// take asks for caps lock to be switched, with the remap's lift count
    /// ([`CapsRemap::asked_now`]).
    caps_toggle: Option<Sender<u64>>,
    /// The press of the remapped Caps Lock that is down, if one is.
    caps_press: Cell<CapsPress>,
    /// Whether Caps Lock is F18 now ([`CapsRemap::mapped`]): not while
    /// secure input has lifted it, or a reapply was refused, when an F18 is
    /// some other key's.
    caps_mapped: Arc<AtomicBool>,
    /// How many times the remap was lifted ([`CapsRemap::lifts`]).
    caps_lifts: Arc<AtomicU64>,
    /// For the age of events.
    timebase: (u32, u32),
    /// Whether the callback has panicked, which is logged once.
    panicked: Cell<bool>,
}

/// The global keyboard hook on macOS: an event tap on a thread of its own.
pub struct MacKeyboard {
    grabbed: Arc<AtomicBool>,
    waker: Option<Waker>,
    /// Where the tap reports, once started, for [`MacKeyboard::mouse_report`].
    events: Option<Sender<HookEvent>>,
    kinds: Arc<KindTable>,
    status: Arc<Status>,
    thread: Option<(StopSignal, JoinHandle<()>)>,
    /// The Accessibility check's thread, which ends when its sender goes.
    trust: Option<(Sender<()>, JoinHandle<()>)>,
    /// Where a remap saves the original mapping, for the app's guard to put
    /// back if Hootkey can't.
    restore_file: Option<PathBuf>,
    /// Caps Lock mapped to F18, while a hotkey with Caps Lock runs. Shared
    /// with the Accessibility check's thread, which follows secure input.
    remap: Arc<Mutex<Option<CapsRemap>>>,
    /// The thread that switches caps lock for the tap; it ends when the
    /// tap's sender goes.
    caps: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for MacKeyboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacKeyboard")
            .field("grabbed", &self.grabbed.load(Ordering::Acquire))
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl MacKeyboard {
    /// On the main thread only: it asks Carbon what kind each keyboard type
    /// is, once, for the tap to look up.
    pub fn new() -> Result<Self, InputError> {
        if !on_main_thread() {
            return Err(InputError::Os(
                "the keyboard is set up on the main thread only".into(),
            ));
        }
        Ok(Self {
            grabbed: Arc::new(AtomicBool::new(false)),
            waker: None,
            events: None,
            kinds: Arc::new(KindTable::new(kind_of)),
            status: Arc::new(Status::new()),
            thread: None,
            trust: None,
            restore_file: None,
            remap: Arc::new(Mutex::new(None)),
            caps: None,
        })
    }

    /// Where a Caps Lock remap saves where Caps Lock went before it changes
    /// anything ([`CapsRemap::apply`]). Without one, only this process puts
    /// it back.
    pub fn set_restore_file(&mut self, path: PathBuf) {
        self.restore_file = Some(path);
    }

    /// Maps Caps Lock to F18, and starts the thread that switches caps lock
    /// for the presses the hotkey doesn't take. Returns what the tap needs.
    fn remap_caps_lock(&mut self) -> Result<CapsLink, InputError> {
        let mut remap = CapsRemap::apply(self.restore_file.clone()).map_err(InputError::Remap)?;
        let (mapped, lifts) = (remap.mapped(), remap.lifts());
        // On the lock screen, say, rather than at the watch thread's first
        // look.
        follow_secure_input(&mut remap, &mut None);
        *lock(&self.remap) = Some(remap);
        let (toggle, requests) = channel();
        let held = self.remap.clone();
        let spawned = thread::Builder::new()
            .name("hootkey-caps".into())
            .spawn(move || switch_caps_lock(&requests, &held));
        match spawned {
            Ok(handle) => {
                self.caps = Some(handle);
                Ok(CapsLink {
                    toggle,
                    mapped,
                    lifts,
                })
            }
            Err(e) => {
                self.end_remap();
                Err(InputError::Os(format!(
                    "spawning the caps lock thread: {e}"
                )))
            }
        }
    }

    /// Once the tap's thread is gone: ends the caps lock thread, and puts
    /// Caps Lock back.
    fn end_remap(&mut self) {
        if let Some(handle) = self.caps.take() {
            let _ = handle.join();
        }
        if let Some(remap) = lock(&self.remap).take() {
            put_back(remap);
        }
    }

    /// `waker` runs on the tap's thread after each event is sent, for
    /// example to wake the main thread's run loop. It must be quick.
    pub fn with_waker(waker: impl Fn() + Send + Sync + 'static) -> Result<Self, InputError> {
        let mut keyboard = Self::new()?;
        keyboard.waker = Some(Arc::new(waker));
        Ok(keyboard)
    }

    pub fn state(&self) -> TapState {
        TapState::from_u8(self.status.state.load(Ordering::Acquire))
    }

    /// Times macOS switched the tap off and it was switched on again.
    pub fn reenabled(&self) -> u64 {
        self.status.reenabled.load(Ordering::Relaxed)
    }

    /// When macOS last switched the tap off, in ms since 1970; 0 if never.
    pub fn reenabled_unix_ms(&self) -> u64 {
        self.status.reenabled_unix_ms.load(Ordering::Relaxed)
    }

    /// How the tap did since this was last called, or since it started.
    pub fn take_stats(&self) -> TapStats {
        self.status.counts.take()
    }

    /// Which keyboard the tap saw last, for a [`MacLayout`].
    pub fn last_keyboard(&self) -> LastKeyboard {
        LastKeyboard {
            status: self.status.clone(),
            kinds: self.kinds.clone(),
        }
    }

    /// For another thread to end a grab: the app's watchdog, when the main
    /// thread stops answering.
    pub fn grab_release(&self) -> GrabRelease {
        GrabRelease(self.grabbed.clone())
    }

    /// For a [`ClickWatch`] to report the user's mouse to the engine, with
    /// the keys, while this keyboard is grabbed. `None` until started.
    pub fn mouse_report(&self) -> Option<MouseReport> {
        Some(MouseReport {
            grab: self.grab_release(),
            events: self.events.clone()?,
            waker: self.waker.clone(),
        })
    }
}

/// Where a [`ClickWatch`] reports the user's mouse while the keyboard is
/// grabbed: into the keyboard's channel, waking its reader as a key does.
#[derive(Clone)]
pub struct MouseReport {
    grab: GrabRelease,
    events: Sender<HookEvent>,
    waker: Option<Waker>,
}

impl std::fmt::Debug for MouseReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MouseReport")
            .field("grabbed", &self.grab.is_grabbed())
            .finish_non_exhaustive()
    }
}

impl MouseReport {
    /// Reports a mouse event of the user's, if the keyboard is grabbed.
    /// `at` is when the event came, read before the grab is: a hotkey
    /// after the check, with hints of its own, then comes after it too, and
    /// the engine leaves those hints up.
    fn user_mouse(&self, at: Timestamp) {
        if !self.grab.is_grabbed() {
            return;
        }
        // A closed channel means nobody listens any more.
        let _ = self.events.send(HookEvent::Mouse { at });
        if let Some(wake) = &self.waker {
            wake();
        }
    }
}

/// Ends a [`MacKeyboard`]'s grab from any thread, as `set_grabbed(false)`
/// does. The tap then lets keys through again.
#[derive(Clone, Debug)]
pub struct GrabRelease(Arc<AtomicBool>);

impl GrabRelease {
    pub fn is_grabbed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn release(&self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Which keyboard a tap saw last: its keyboard type and kind. A layout
/// translates for that keyboard, so the key left of 1 shows what it does on
/// the keyboard the hotkey came from.
#[derive(Clone, Debug)]
pub struct LastKeyboard {
    status: Arc<Status>,
    kinds: Arc<KindTable>,
}

impl KeyboardGrab for MacKeyboard {
    fn start(&mut self, hotkey: Hotkey, events: Sender<HookEvent>) -> Result<(), InputError> {
        if self.thread.is_some() {
            return Err(InputError::AlreadyStarted);
        }
        if !accessibility_trusted() {
            return Err(InputError::NotAllowed);
        }
        let caps = if macremap::needs_remap(hotkey) {
            Some(self.remap_caps_lock()?)
        } else {
            None
        };
        let started = self.start_tap(hotkey, events, caps);
        if started.is_err() {
            self.end_remap();
        }
        started
    }

    fn set_grabbed(&self, grabbed: bool) {
        self.grabbed.store(grabbed, Ordering::Release);
    }

    fn stop(&mut self) {
        if let Some((quit, handle)) = self.trust.take() {
            drop(quit);
            let _ = handle.join();
        }
        if let Some((tap, handle)) = self.thread.take() {
            tap.stop();
            let _ = handle.join();
        }
        self.end_remap();
        self.grabbed.store(false, Ordering::Release);
    }
}

impl MacKeyboard {
    fn start_tap(
        &mut self,
        hotkey: Hotkey,
        events: Sender<HookEvent>,
        caps: Option<CapsLink>,
    ) -> Result<(), InputError> {
        let (caps_toggle, caps_mapped, caps_lifts) = match caps {
            Some(link) => (Some(link.toggle), link.mapped, link.lifts),
            None => (None, Arc::default(), Arc::default()),
        };
        self.events = Some(events.clone());
        let grab = GrabState::new(hotkey, self.grabbed.clone());
        let waker = self.waker.clone();
        let kinds = self.kinds.clone();
        let status = self.status.clone();
        let (ready_tx, ready_rx) = channel();
        let spawned = thread::Builder::new()
            .name("hootkey-keys".into())
            .spawn(move || {
                // SAFETY: sets this thread's own QoS class; no pointers.
                unsafe { pthread_set_qos_class_self_np(QOS_USER_INTERACTIVE, 0) };
                let ctx = TapContext {
                    grab: RefCell::new(grab),
                    events,
                    waker,
                    kinds,
                    status,
                    port: OnceCell::new(),
                    caps_toggle,
                    caps_press: Cell::default(),
                    caps_mapped,
                    caps_lifts,
                    timebase: timebase(),
                    panicked: Cell::new(false),
                };
                run_tap(&ctx, &ready_tx);
            })
            .map_err(|e| InputError::Os(format!("spawning the tap thread: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(tap)) => {
                self.thread = Some((tap.clone(), spawned));
                let (quit, quitting) = channel();
                let status = self.status.clone();
                let grabbed = self.grabbed.clone();
                let remap = self.remap.clone();
                let trust = thread::Builder::new()
                    .name("hootkey-keys-trust".into())
                    .spawn(move || watch(&status, &grabbed, &tap, &remap, &quitting));
                match trust {
                    Ok(handle) => {
                        self.trust = Some((quit, handle));
                        Ok(())
                    }
                    Err(e) => {
                        self.stop();
                        Err(InputError::Os(format!(
                            "spawning the Accessibility check: {e}"
                        )))
                    }
                }
            }
            Ok(Err(e)) => {
                let _ = spawned.join();
                Err(e)
            }
            Err(_) => {
                let _ = spawned.join();
                Err(InputError::Os("the tap thread died".into()))
            }
        }
    }
}

impl Drop for MacKeyboard {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How often the watch looks for secure input while Caps Lock is F18 and the
/// Mac is in use.
const SECURE_EVERY: Duration = Duration::from_millis(250);
/// After this long with no input, the Mac isn't in use (D-un76w): the same
/// time as `power::IDLE`, after which capture parks.
const IDLE: Duration = Duration::from_secs(60);
/// How often the watch checks Accessibility.
const TRUST_EVERY: Duration = Duration::from_secs(1);

/// When the watch looks, and at which looks it checks Accessibility.
#[derive(Default)]
struct Looks {
    since_trust: Duration,
}

impl Looks {
    /// How long until the next look, given the time since the last input.
    /// Each look wakes the processor. So without a remapped Caps Lock to
    /// follow secure input for, or with nobody there to press it, there is
    /// one only when Accessibility is due.
    fn every(remapped: bool, input_idle: Duration) -> Duration {
        if remapped && input_idle < IDLE {
            SECURE_EVERY
        } else {
            TRUST_EVERY
        }
    }

    /// Counts a look made after `waited`. True if it checks Accessibility.
    fn trust_due(&mut self, waited: Duration) -> bool {
        self.since_trust += waited;
        let due = self.since_trust >= TRUST_EVERY;
        if due {
            self.since_trust = Duration::ZERO;
        }
        due
    }
}

/// The Accessibility check's thread, until `quit` goes.
/// - Once a second it checks Accessibility. When Hootkey is no longer
///   allowed, the grab ends, the tap's thread is stopped, which removes the
///   tap, and Caps Lock is put back.
/// - Four times a second, while Caps Lock is F18, it puts Caps Lock back
///   while secure input is on, and maps it again after. After a minute
///   without input, it looks once a second.
fn watch(
    status: &Status,
    grabbed: &AtomicBool,
    tap: &StopSignal,
    remap: &Mutex<Option<CapsRemap>>,
    quit: &Receiver<()>,
) {
    let mut looks = Looks::default();
    let mut failed = None;
    loop {
        let idle = input_idle(system_idle(), status.last_key(), Timestamp::now());
        let wait = Looks::every(lock(remap).is_some(), idle);
        let Err(RecvTimeoutError::Timeout) = quit.recv_timeout(wait) else {
            return;
        };
        if looks.trust_due(wait) {
            let start = Instant::now();
            let trusted = accessibility_trusted();
            status
                .counts
                .trust_max_us
                .fetch_max(us(start.elapsed()), Ordering::Relaxed);
            if !trusted {
                grabbed.store(false, Ordering::Release);
                status.set(TapState::LostAccess);
                tap.stop();
                if let Some(remap) = lock(remap).take() {
                    put_back(remap);
                }
                return;
            }
        }
        if let Some(remap) = lock(remap).as_mut() {
            follow_secure_input(remap, &mut failed);
        }
    }
}

/// Puts Caps Lock back while secure input is on, so that Caps Lock switches
/// caps lock where the tap sees no keys, and maps it to F18 again after.
/// A lift or reapply that failed, perhaps on some keyboards only, is tried
/// again at each look until it holds, even if secure input went back
/// meanwhile. An error is logged once until something changes.
fn follow_secure_input(remap: &mut CapsRemap, failed: &mut Option<String>) {
    let secure = secure_input();
    if remap.settled(secure) {
        return;
    }
    let done = if secure {
        remap.lift()
    } else {
        remap.reapply()
    };
    match done {
        Ok(()) => {
            *failed = None;
            let caps_lock = if secure { "itself" } else { "F18 again" };
            tracing::info!(secure, "secure input: Caps Lock is {caps_lock}");
        }
        Err(e) if failed.as_ref() != Some(&e) => {
            tracing::warn!(secure, "secure input: Caps Lock: {e}");
            *failed = Some(e);
        }
        Err(_) => {}
    }
}

fn put_back(remap: CapsRemap) {
    match remap.restore() {
        Ok(way) => tracing::info!(way, "Caps Lock put back"),
        Err(e) => tracing::error!("couldn't put Caps Lock back: {e}"),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long the system takes to show a switch of caps lock, at most: a
/// request sooner than this after the last switch starts from the state
/// that switch set. Run 8 saw 20–40 ms from request to change.
const CAPS_SETTLE: Duration = Duration::from_millis(300);

/// The caps lock thread: one switch for each request from the tap, until
/// the tap's sender goes. Each is done under `remap`'s lock, and only while
/// the remap is there and hasn't been lifted since the press
/// ([`CapsRemap::asked_now`]). So a request still queued when secure input
/// lifts the mapping is dropped, even if it's mapped again by the time the
/// request is read, and one queued when losing Accessibility takes the
/// remap to put back, which lets go of the remap lock, is dropped too, so
/// caps lock isn't switched after another process may have Caps Lock.
fn switch_caps_lock(requests: &Receiver<u64>, remap: &Mutex<Option<CapsRemap>>) {
    let mut last: Option<(bool, Instant)> = None;
    while let Ok(lifts) = requests.recv() {
        let held = lock(remap);
        if !held.as_ref().is_some_and(|r| r.asked_now(lifts)) {
            continue;
        }
        let was = match last {
            Some((on, at)) if at.elapsed() < CAPS_SETTLE => on,
            _ => machid::caps_lock_on(),
        };
        match machid::set_caps_lock(!was) {
            Ok(_) => last = Some((!was, Instant::now())),
            Err(e) => tracing::warn!("couldn't switch caps lock: {e}"),
        }
    }
}

/// The tap's thread: makes the tap, runs it until it is stopped, then
/// removes it.
fn run_tap(ctx: &TapContext, ready: &Sender<Result<StopSignal, InputError>>) {
    let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0);
    let info = ptr::from_ref(ctx).cast_mut().cast::<c_void>();
    // SAFETY: the callback has the tap callback's type, and `info` points at
    // `ctx`, which outlives the tap: the tap is gone before this returns.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(callback),
            info,
        )
    };
    let Some(port) = port else {
        let _ = ready.send(Err(InputError::NotAllowed));
        return;
    };
    let (Some(source), Some(run_loop), Some(stop)) = (
        CFMachPort::new_run_loop_source(None, Some(&port), 0),
        CFRunLoop::current(),
        StopSignal::new(),
    ) else {
        port.invalidate();
        let _ = ready.send(Err(InputError::Os("no run loop for the tap".into())));
        return;
    };
    // SAFETY: a constant of Core Foundation's.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    let _ = ctx.port.set(port.clone());
    CGEvent::tap_enable(&port, true);
    ctx.status.set(TapState::Running);
    if ready.send(Ok(stop.clone())).is_ok() {
        stop.run();
    }
    CGEvent::tap_enable(&port, false);
    run_loop.remove_source(Some(&source), mode);
    port.invalidate();
    if ctx.status.state.load(Ordering::Acquire) == TapState::Running.to_u8() {
        ctx.status.set(TapState::Off);
    }
}

/// Runs a tap callback's `body`. A panic in it ends here: past the callback
/// it would unwind through CoreGraphics' own frames. `instead` then says
/// what becomes of the event, and the first panic is logged. The process's
/// panic hook has run by then, each time: the app's writes what panicked and
/// where to disk, so a callback that panics at every key slows them all.
fn catch_panic(
    tap: &str,
    panicked: &Cell<bool>,
    body: impl FnOnce() -> *mut CGEvent,
    instead: impl FnOnce() -> *mut CGEvent,
) -> *mut CGEvent {
    // What the body was changing when it panicked is whole, if not up to
    // date: cells and channels, and the grab, which `after_panic` sets back.
    catch_unwind(AssertUnwindSafe(body)).unwrap_or_else(|_| {
        let event = instead();
        if !panicked.replace(true) {
            tracing::error!(
                tap,
                "caught a panic in a tap's callback; later ones of this tap aren't logged here"
            );
        }
        event
    })
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the TapContext the tap was made with. It is alive
    // until the tap is gone, and only this thread uses it.
    let ctx = unsafe { &*info.cast::<TapContext>() };
    catch_panic(
        "keyboard",
        &ctx.panicked,
        // SAFETY: the event is valid for the length of the call.
        || unsafe { on_key_event(ctx, kind, event) },
        // SAFETY: as above.
        || unsafe { ctx.after_panic(kind, event) },
    )
}

/// The keyboard tap's callback: gives the event to pass it on, or null to
/// swallow it.
///
/// # Safety
/// `event` is valid for the length of the call, unless `kind` says that the
/// tap was switched off.
unsafe fn on_key_event(
    ctx: &TapContext,
    kind: CGEventType,
    event: NonNull<CGEvent>,
) -> *mut CGEvent {
    let pass = event.as_ptr();
    let timeout = kind == CGEventType::TapDisabledByTimeout;
    if timeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = ctx.port.get() {
            CGEvent::tap_enable(port, true);
        }
        let counts = &ctx.status.counts;
        let count = if timeout {
            &counts.timeouts
        } else {
            &counts.user_input
        };
        count.fetch_add(1, Ordering::Relaxed);
        ctx.status
            .reenabled_unix_ms
            .store(unix_ms(), Ordering::Relaxed);
        ctx.status.reenabled.fetch_add(1, Ordering::Relaxed);
        return pass;
    }
    let start = Instant::now();
    // SAFETY: the event is valid for the length of the call.
    let e = unsafe { event.as_ref() };
    let swallow = ctx.swallow(kind, e);
    ctx.status.counts.callback(start.elapsed());
    if swallow { ptr::null_mut() } else { pass }
}

impl TapContext {
    /// After a panic on `event`: the keyboard is let go of, so that keys
    /// reach the apps until the next hotkey, this one included. Gives what
    /// the callback then does. A remapped Caps Lock is still swallowed, as
    /// its key-up will be: no app gets it as F18 (D-072).
    ///
    /// # Safety
    /// As for [`on_key_event`].
    unsafe fn after_panic(&self, kind: CGEventType, event: NonNull<CGEvent>) -> *mut CGEvent {
        // Not borrowed: the panic has unwound past whoever had it.
        if let Ok(mut grab) = self.grab.try_borrow_mut() {
            grab.let_go();
        }
        let is_key = kind == CGEventType::KeyDown || kind == CGEventType::KeyUp;
        // SAFETY: a key's event is valid for the length of the call.
        if is_key && self.is_remapped_caps(kind, key_code(unsafe { event.as_ref() })) {
            return ptr::null_mut();
        }
        event.as_ptr()
    }

    /// Whether an event with this key code is Caps Lock's, while it's F18
    /// (D-072), or the rest of a press that began then.
    fn is_remapped_caps(&self, kind: CGEventType, code: u16) -> bool {
        self.is_f18(kind, code)
            && (self.caps_mapped.load(Ordering::Acquire) || self.caps_press.get() != CapsPress::Up)
    }

    /// Whether an event with this key code is an F18 that could be Caps
    /// Lock's.
    fn is_f18(&self, kind: CGEventType, code: u16) -> bool {
        self.caps_toggle.is_some() && kind != CGEventType::FlagsChanged && code == macremap::KVK_F18
    }

    /// How long ago the event happened, by its own timestamp.
    fn age(&self, e: &CGEvent) -> Option<Duration> {
        let ts = CGEvent::timestamp(Some(e));
        // SAFETY: both take nothing and read a clock.
        let (uptime, ticks) = unsafe {
            (
                clock_gettime_nsec_np(CLOCK_UPTIME_RAW),
                mach_absolute_time(),
            )
        };
        age_from(ts, uptime, ticks, self.timebase)
    }

    /// Whether `grab.rs` could swallow A or Space, whose `code` this is.
    /// They are the same key on every kind of keyboard.
    fn may_take(&self, code: u16) -> bool {
        let scan = mackeys::to_scan(code, KeyboardKind::default());
        self.grab.try_borrow().is_ok_and(|g| g.may_take(scan))
    }

    /// Runs one key event through `grab.rs`; true if it is swallowed.
    fn swallow(&self, kind: CGEventType, e: &CGEvent) -> bool {
        let at = Timestamp::now();
        self.status.got_key(at);
        let age = self.age(e);
        if let Some(age) = age {
            self.status.counts.age(age);
        }
        let flags = CGEvent::flags(Some(e)).0;
        let code = key_code(e);
        if mackeys::may_be_text(code, flags)
            && self.may_take(code)
            && is_text(kind, e, self.status.own_text(code))
        {
            // Not a key, so it goes on to the app, also while hints are up.
            // Swallowing it would lose it, which is why D-064 lets clicks
            // through too.
            return false;
        }
        // Caps Lock's, or another key's: `on_f18` says which.
        let is_f18 = self.is_f18(kind, code);
        let repeat = is_f18
            && CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventAutorepeat) != 0;
        // Before `caps_mapped`: a lift clears that, then counts.
        let lifts = self.caps_lifts.load(Ordering::Acquire);
        // Caps Lock, while it's F18 (D-072), and the rest of a press that
        // began then.
        let f18 = if is_f18 {
            let mapped = self.caps_mapped.load(Ordering::Acquire);
            let mut press = self.caps_press.get();
            let f18 = press.on_f18(kind == CGEventType::KeyDown, repeat, mapped);
            self.caps_press.set(press);
            f18
        } else {
            F18::Itself
        };
        let keyboard_type =
            CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventKeyboardType);
        self.status
            .keyboard_type
            .store(keyboard_type, Ordering::Relaxed);
        if f18 == F18::Rest {
            return true;
        }
        let remapped_caps = f18 == F18::CapsLock;
        let key = if kind == CGEventType::FlagsChanged {
            // Only the eight modifiers. Caps Lock and fn change the flags
            // too, and pass: macOS toggles caps lock whatever a tap does.
            // A remapped Caps Lock comes as F18 instead.
            let Some(m) = mackeys::modifier(code) else {
                return false;
            };
            let down = flags & m.device_flag != 0;
            RawKey {
                scan: m.scan,
                down,
                at,
            }
        } else if kind == CGEventType::KeyDown || kind == CGEventType::KeyUp {
            let scan = if remapped_caps {
                macremap::CAPS_LOCK_SCAN
            } else {
                mackeys::to_scan(code, self.kinds.get(keyboard_type))
            };
            RawKey {
                scan,
                down: kind == CGEventType::KeyDown,
                at,
            }
        } else {
            return false;
        };
        let Ok(mut grab) = self.grab.try_borrow_mut() else {
            return false;
        };
        // The modifiers asked about that the event has down, a bit each.
        let asked = Cell::new(0u8);
        let decision = grab.on_key(key, |m| {
            let down = mackeys::down_in(flags, m);
            if down {
                asked.set(asked.get() | 1 << m as u8);
            }
            down
        });
        drop(grab);
        if let Decision::Swallow(Some(event)) = decision {
            // A closed channel means nobody listens any more; the key is
            // still ours.
            let _ = self.events.send(event);
            if let Some(wake) = &self.waker {
                wake();
            }
            if matches!(event, HookEvent::Hotkey { .. }) {
                // After the report, so that it doesn't hold the hotkey up.
                let state_up = ALL_MODIFIERS
                    .iter()
                    .any(|&m| asked.get() & 1 << m as u8 != 0 && !system_has_down(m));
                self.status.counts.hotkey(age, state_up);
            }
        }
        let swallow = match decision {
            Decision::Swallow(_) => true,
            // `grab.rs` wants the hotkey's own ⌘ or ⌥ release disguised, as
            // Windows needs; the Mac lets it through.
            Decision::Pass | Decision::DisguiseRelease => false,
        };
        if remapped_caps {
            if macremap::toggles_caps_lock(swallow, kind == CGEventType::KeyDown, repeat)
                && let Some(toggle) = &self.caps_toggle
            {
                self.caps_press.set(CapsPress::Switched);
                // A closed channel means the keyboard is stopping.
                let _ = toggle.send(lifts);
            }
            return true;
        }
        swallow
    }
}

/// A key event's `kVK_*` code.
fn key_code(e: &CGEvent) -> u16 {
    let code = CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventKeycode);
    u16::try_from(code).unwrap_or(u16::MAX)
}

/// Whether a key event that [`mackeys::may_be_text`] is text that another
/// program types (`CGEventKeyboardSetUnicodeString`), not a key (D-qars4).
///
/// An event from no process is a keyboard's, as far as is known, and its text
/// is never looked at. So a dead key or an unusual layout can't make one of
/// those text.
///
/// `own` is what its key gives by itself. The tap's thread can't ask for that:
/// an event made off the main thread may have no text at all.
fn is_text(kind: CGEventType, e: &CGEvent, own: OwnText) -> bool {
    let is_key = kind == CGEventType::KeyDown || kind == CGEventType::KeyUp;
    let process = CGEventField::EventSourceUnixProcessID;
    if !is_key || CGEvent::integer_value_field(Some(e), process) == 0 {
        return false;
    }
    mackeys::is_text(text_of(e, &mut [0; MAX_TEXT]), own)
}

/// Room for as much of an event's text as [`mackeys::is_text`] needs, in
/// UTF-16 units. macOS gives the start of a longer one.
const MAX_TEXT: usize = OwnText::MAX + 1;

/// The text a key event carries, or its start. A program's is only compared,
/// never kept or logged.
fn text_of<'a>(e: &CGEvent, text: &'a mut [u16; MAX_TEXT]) -> &'a [u16] {
    let mut length = 0;
    // SAFETY: both pointers are valid for the call, and the buffer has the
    // length passed.
    unsafe {
        CGEvent::keyboard_get_unicode_string(
            Some(e),
            MAX_TEXT as _,
            &raw mut length,
            text.as_mut_ptr(),
        );
    }
    &text[..usize::try_from(length).map_or(MAX_TEXT, |n| n.min(MAX_TEXT))]
}

/// Every modifier, in the order of their values.
const ALL_MODIFIERS: [ModifierKey; 8] = {
    use ModifierKey::*;
    [
        LeftCtrl, RightCtrl, LeftShift, RightShift, LeftAlt, RightAlt, LeftMeta, RightMeta,
    ]
};

/// Whether the system's live key state has a modifier down: what the tap
/// asked before 2026-12-04, now only to count the hotkeys that would have
/// been missed ([`TapStats::hotkeys_state_up`]). It waits on another
/// process.
fn system_has_down(m: ModifierKey) -> bool {
    CGEventSource::key_state(
        CGEventSourceStateID::HIDSystemState,
        mackeys::modifier_code(m),
    )
}

/// The keyboard layout in use, read when the hotkey fires and then used to
/// draw every label. On the main thread only.
pub struct MacLayout {
    /// The input source (`TISInputSourceRef`), retained, or null.
    source: *const c_void,
    /// Its `'uchr'` layout data, which belongs to the source.
    data: *const c_void,
    /// The keyboard type to translate for, and its kind.
    keyboard_type: u8,
    kind: KeyboardKind,
    last: LastKeyboard,
    /// For events of its own: private, meant to keep the modifiers of the
    /// hotkey just pressed out of them.
    events: Option<CFRetained<CGEventSource>>,
    /// Whether the tap can tell text from A and Space, as last logged.
    tells_text: bool,
}

impl std::fmt::Debug for MacLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacLayout")
            .field("keyboard_type", &self.keyboard_type)
            .field("kind", &self.kind)
            .field("has_layout", &!self.data.is_null())
            .finish_non_exhaustive()
    }
}

impl MacLayout {
    /// The current layout, for the keyboard a tap saw last
    /// ([`MacKeyboard::last_keyboard`]).
    pub fn new(last: LastKeyboard) -> Result<Self, InputError> {
        if !on_main_thread() {
            return Err(InputError::Os(
                "the keyboard layout can be read on the main thread only".into(),
            ));
        }
        let mut layout = Self {
            source: ptr::null(),
            data: ptr::null(),
            keyboard_type: 0,
            kind: KeyboardKind::Ansi,
            last,
            events: CGEventSource::new(CGEventSourceStateID::Private),
            tells_text: true,
        };
        layout.read();
        if layout.data.is_null() {
            return Err(InputError::Os("no keyboard layout".into()));
        }
        Ok(layout)
    }

    /// Callers are on the main thread.
    fn read(&mut self) {
        self.release();
        // SAFETY: on the main thread, where the input source calls work.
        // The copy is released in `release`.
        let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
        if !source.is_null() {
            // SAFETY: a property of a live input source, which lives as long
            // as the source; the key is Carbon's constant.
            self.data =
                unsafe { TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) };
        }
        self.source = source;
        // The keyboard of the newest key event: the hotkey's, at an invoke.
        let newest = self.last.status.keyboard_type.load(Ordering::Relaxed);
        self.keyboard_type = u8::try_from(newest).unwrap_or_else(|_| last_keyboard_type());
        self.kind = self.last.kinds.get(i64::from(self.keyboard_type));
        self.read_own_texts();
    }

    /// Hands the tap what A and Space give by themselves. Where that isn't
    /// known, text with the key's code is read as the key.
    fn read_own_texts(&mut self) {
        let status = &self.last.status;
        status.set_own_texts(|code| self.own_text(code));
        let known = |code| status.own_text(code) != OwnText::default();
        let tells_text = mackeys::TEXT_CODES.into_iter().all(known);
        if tells_text != self.tells_text {
            tracing::info!(tells_text, "telling typed text from A and Space");
            self.tells_text = tells_text;
        }
    }

    /// What a key gives by itself: the text macOS gives a new event with its
    /// code, as it does for a program that posts one (D-qars4). Callers are on
    /// the main thread: before it has made one, an event made elsewhere had no
    /// text on macOS 26.
    fn own_text(&self, code: u16) -> OwnText {
        let Some(events) = &self.events else {
            return OwnText::default();
        };
        let label = self.label(mackeys::to_physical(code, self.kind));
        CGEvent::new_keyboard_event(Some(events), code, true)
            .map(|e| OwnText::of_key(text_of(&e, &mut [0; MAX_TEXT]), label))
            .unwrap_or_default()
    }

    /// Whether the tap would read A and Space as keys from whichever source a
    /// program makes them, and other text with their codes as text. For the
    /// test on the main thread, where [`MacLayout::refresh`] can read what the
    /// keys give.
    #[doc(hidden)]
    pub fn check_text_rule(&mut self) -> Result<(), String> {
        self.last.status.set_own_texts(|_| OwnText::default());
        self.refresh();
        let made = |state| CGEventSource::new(state).ok_or("no source");
        let sources = [
            None,
            Some(made(CGEventSourceStateID::Private)?),
            Some(made(CGEventSourceStateID::CombinedSessionState)?),
            Some(made(CGEventSourceStateID::HIDSystemState)?),
        ];
        for code in mackeys::TEXT_CODES {
            let own = self.last.status.own_text(code);
            for (i, source) in sources.iter().enumerate() {
                for (kind, down) in [(CGEventType::KeyDown, true), (CGEventType::KeyUp, false)] {
                    let e = CGEvent::new_keyboard_event(source.as_deref(), code, down)
                        .ok_or("no event")?;
                    let mut text = [0; MAX_TEXT];
                    let gives = text_of(&e, &mut text);
                    // As the tap asks: with caps lock on it is a key.
                    let flags = CGEvent::flags(Some(&e)).0;
                    let key = !mackeys::may_be_text(code, flags) || !is_text(kind, &e, own);
                    let other = [0xE9];
                    // SAFETY: the text is valid for the call, with that length.
                    unsafe { CGEvent::keyboard_set_unicode_string(Some(&e), 1, other.as_ptr()) };
                    if gives.is_empty() || !key || !is_text(kind, &e, own) {
                        return Err(format!(
                            "{code:#x}, source {i}, down: {down}: own {own:x?}, gives {gives:x?}"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn release(&mut self) {
        if !self.source.is_null() {
            // SAFETY: copied in `read` and released once.
            unsafe { CFRelease(self.source) };
        }
        self.source = ptr::null();
        self.data = ptr::null();
    }
}

impl KeyboardLayout for MacLayout {
    fn refresh(&mut self) {
        if on_main_thread() {
            self.read();
        }
    }

    fn label(&self, key: PhysicalKey) -> Option<char> {
        if self.data.is_null() {
            return None;
        }
        let code = mackeys::code_of(key, self.kind)?;
        let mut dead = 0u32;
        let mut length = 0usize;
        let mut text = [0u16; 4];
        // SAFETY: `data` is the source's layout data, alive while the source
        // is, and the buffers have the lengths passed.
        let status = unsafe {
            UCKeyTranslate(
                CFDataGetBytePtr(self.data).cast(),
                code,
                DISPLAY,
                0,
                u32::from(self.keyboard_type),
                NO_DEAD_KEYS,
                &raw mut dead,
                text.len(),
                &raw mut length,
                text.as_mut_ptr(),
            )
        };
        if status != 0 {
            return None;
        }
        char::decode_utf16(text[..length.min(text.len())].iter().copied())
            .next()?
            .ok()
            .filter(|c| !c.is_control())
    }
}

impl Drop for MacLayout {
    fn drop(&mut self) {
        self.release();
    }
}

/// Mouse input through enigo 0.6.1, as on Windows (D-012, D-032), in global
/// points: the space the accessibility tree uses too. Spike I clicked 40 of
/// 40 targets on two displays with it, 0 points off.
///
/// enigo counts a click as the second of a double click whenever it comes
/// within the double-click interval of the one before, wherever it lands.
/// macOS counts only clicks close together, so a click somewhere new starts
/// a fresh enigo, and with it a fresh count.
///
/// enigo clicks wherever it reads the cursor to be, and right after a move
/// the window server may not have moved it yet: one click of three went to
/// the click before's place, 79 points away (2026-12-03, seen by
/// [`ClickWatch`]). So a move isn't done until the cursor is there. If it
/// isn't within [`MOVE_WAIT`], the move fails, so that nothing is clicked.
pub struct MacInjector {
    enigo: Enigo,
    /// Where the newest click went, in whole points.
    last_click: Option<(i32, i32)>,
}

impl std::fmt::Debug for MacInjector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacInjector")
            .field("last_click", &self.last_click)
            .finish_non_exhaustive()
    }
}

/// Marks the mouse events [`MacInjector`] sends, so that [`ClickWatch`]
/// knows them: "Hoot" in ASCII.
pub const CLICK_MARKER: i64 = 0x486F_6F74;

fn new_enigo() -> Result<Enigo, InputError> {
    let settings = Settings {
        // Hootkey explains Accessibility itself before asking for it.
        open_prompt_to_get_permissions: false,
        event_source_user_data: Some(CLICK_MARKER),
        ..Settings::default()
    };
    Enigo::new(&settings).map_err(|e| match e {
        NewConError::NoPermission => InputError::NotAllowed,
        other => InputError::Os(other.to_string()),
    })
}

/// The longest a move waits for the cursor to get there.
pub const MOVE_WAIT: Duration = Duration::from_millis(50);

/// Reads the cursor until it is within a point of `to`, for up to `wait`.
fn wait_until_at(
    to: (i32, i32),
    wait: Duration,
    mut read: impl FnMut() -> Option<(i32, i32)>,
) -> Result<(), InputError> {
    let start = Instant::now();
    loop {
        if read().is_some_and(|(x, y)| (x - to.0).abs() <= 1 && (y - to.1).abs() <= 1) {
            return Ok(());
        }
        if start.elapsed() >= wait {
            return Err(InputError::CursorNotThere);
        }
        thread::sleep(Duration::from_micros(250));
    }
}

fn input_error<E: std::fmt::Display>(e: E) -> InputError {
    InputError::Os(e.to_string())
}

impl MacInjector {
    pub fn new() -> Result<Self, InputError> {
        Ok(Self {
            enigo: new_enigo()?,
            last_click: None,
        })
    }
}

impl InputInjector for MacInjector {
    fn cursor(&self) -> Result<GlobalPoint, InputError> {
        let (x, y) = self.enigo.location().map_err(input_error)?;
        Ok(GlobalPoint::new(f64::from(x), f64::from(y)))
    }

    fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError> {
        let (x, y) = (to.x.round() as i32, to.y.round() as i32);
        self.enigo
            .move_mouse(x, y, Coordinate::Abs)
            .map_err(input_error)?;
        let enigo = &self.enigo;
        wait_until_at((x, y), MOVE_WAIT, || enigo.location().ok())
    }

    fn click(&mut self, button: MouseButton, count: u8) -> Result<(), InputError> {
        let here = self.enigo.location().map_err(input_error)?;
        if self.last_click.is_some_and(|before| before != here) {
            self.enigo = new_enigo()?;
        }
        self.last_click = Some(here);
        let button = match button {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        };
        for _ in 0..count {
            self.enigo
                .button(button, Direction::Click)
                .map_err(input_error)?;
        }
        Ok(())
    }
}

/// A mouse button event that [`MacInjector`] sent, as it passed the
/// session: where it was, its click count, and the process the window server
/// sent it to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickSeen {
    pub at: Timestamp,
    pub down: bool,
    pub button: MouseButton,
    /// In global points.
    pub point: GlobalPoint,
    /// The click count macOS gave it: 2 for a double click's second.
    pub count: i64,
    /// The process it went to; 0 if the window server didn't say.
    pub to_pid: i32,
}

/// Reports whether each of Hootkey's clicks reached an app: a listen-only
/// tap for the mouse buttons and the wheel, on a thread of its own, at the
/// annotated session level, where each event says which process it goes
/// to. The user's own button-downs, and scrolls that move something, go to
/// a [`MouseReport`] while the keyboard is grabbed (D-064); the rest pass
/// unread. It never holds an event up, and it sees no mouse moves.
pub struct ClickWatch {
    thread: Option<(StopSignal, JoinHandle<()>)>,
}

impl std::fmt::Debug for ClickWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickWatch")
            .field("running", &self.thread.is_some())
            .finish_non_exhaustive()
    }
}

/// What the watch's callback works with. It lives on the watch's thread.
struct WatchContext {
    seen: Sender<ClickSeen>,
    user: Option<MouseReport>,
    me: i64,
    port: OnceCell<CFRetained<CFMachPort>>,
    /// Whether the callback has panicked, which is logged once.
    panicked: Cell<bool>,
}

impl ClickWatch {
    /// Needs Accessibility, as the keyboard's tap does. Without `user`, the
    /// user's own mouse isn't reported.
    pub fn start(seen: Sender<ClickSeen>, user: Option<MouseReport>) -> Result<Self, InputError> {
        if !accessibility_trusted() {
            return Err(InputError::NotAllowed);
        }
        let (ready_tx, ready_rx) = channel();
        let spawned = thread::Builder::new()
            .name("hootkey-clicks".into())
            .spawn(move || {
                let ctx = WatchContext {
                    seen,
                    user,
                    me: i64::from(std::process::id()),
                    port: OnceCell::new(),
                    panicked: Cell::new(false),
                };
                run_watch(&ctx, &ready_tx);
            })
            .map_err(|e| InputError::Os(format!("spawning the click watch: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(stop)) => Ok(Self {
                thread: Some((stop, spawned)),
            }),
            Ok(Err(e)) => {
                let _ = spawned.join();
                Err(e)
            }
            Err(_) => {
                let _ = spawned.join();
                Err(InputError::Os("the click watch's thread died".into()))
            }
        }
    }
}

impl Drop for ClickWatch {
    fn drop(&mut self) {
        if let Some((stop, handle)) = self.thread.take() {
            stop.stop();
            let _ = handle.join();
        }
    }
}

fn run_watch(ctx: &WatchContext, ready: &Sender<Result<StopSignal, InputError>>) {
    let mask: CGEventMask = [
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseUp,
        CGEventType::RightMouseDown,
        CGEventType::RightMouseUp,
        CGEventType::OtherMouseDown,
        CGEventType::OtherMouseUp,
        CGEventType::ScrollWheel,
    ]
    .iter()
    .fold(0, |m, t| m | (1 << t.0));
    let info = ptr::from_ref(ctx).cast_mut().cast::<c_void>();
    // SAFETY: the callback has the tap callback's type, and `info` points at
    // `ctx`, which outlives the tap: the tap is gone before this returns.
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::AnnotatedSessionEventTap,
            CGEventTapPlacement::TailAppendEventTap,
            CGEventTapOptions::ListenOnly,
            mask,
            Some(watch_callback),
            info,
        )
    };
    let Some(port) = port else {
        let _ = ready.send(Err(InputError::NotAllowed));
        return;
    };
    let (Some(source), Some(run_loop), Some(stop)) = (
        CFMachPort::new_run_loop_source(None, Some(&port), 0),
        CFRunLoop::current(),
        StopSignal::new(),
    ) else {
        port.invalidate();
        let _ = ready.send(Err(InputError::Os(
            "no run loop for the click watch".into(),
        )));
        return;
    };
    // SAFETY: a constant of Core Foundation's.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    let _ = ctx.port.set(port.clone());
    CGEvent::tap_enable(&port, true);
    if ready.send(Ok(stop.clone())).is_ok() {
        stop.run();
    }
    CGEvent::tap_enable(&port, false);
    run_loop.remove_source(Some(&source), mode);
    port.invalidate();
}

unsafe extern "C-unwind" fn watch_callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the WatchContext the tap was made with. It is alive
    // until the tap is gone, and only this thread uses it.
    let ctx = unsafe { &*info.cast::<WatchContext>() };
    catch_panic(
        "mouse",
        &ctx.panicked,
        // SAFETY: the event is valid for the length of the call.
        || unsafe { on_mouse_event(ctx, kind, event) },
        || event.as_ptr(),
    )
}

/// The click watch's callback. It always passes the event on.
///
/// # Safety
/// `event` is valid for the length of the call, unless `kind` says that the
/// tap was switched off.
unsafe fn on_mouse_event(
    ctx: &WatchContext,
    kind: CGEventType,
    event: NonNull<CGEvent>,
) -> *mut CGEvent {
    let at = Timestamp::now();
    let pass = event.as_ptr();
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(port) = ctx.port.get() {
            CGEvent::tap_enable(port, true);
        }
        return pass;
    }
    // SAFETY: the event is valid for the length of the call.
    let e = Some(unsafe { event.as_ref() });
    let field = |f| CGEvent::integer_value_field(e, f);
    if kind == CGEventType::ScrollWheel {
        let deltas = SCROLL_DELTAS.map(field);
        if scroll_moves(deltas)
            && let Some(user) = &ctx.user
        {
            user.user_mouse(at);
        }
        return pass;
    }
    let (down, button) = match kind {
        CGEventType::LeftMouseDown => (true, MouseButton::Left),
        CGEventType::LeftMouseUp => (false, MouseButton::Left),
        CGEventType::RightMouseDown => (true, MouseButton::Right),
        CGEventType::RightMouseUp => (false, MouseButton::Right),
        CGEventType::OtherMouseDown => (true, MouseButton::Middle),
        CGEventType::OtherMouseUp => (false, MouseButton::Middle),
        _ => return pass,
    };
    let ours = field(CGEventField::EventSourceUserData) == CLICK_MARKER
        || field(CGEventField::EventSourceUnixProcessID) == ctx.me;
    if !ours {
        if down && let Some(user) = &ctx.user {
            user.user_mouse(at);
        }
        return pass;
    }
    let p = CGEvent::location(e);
    let _ = ctx.seen.send(ClickSeen {
        at,
        down,
        button,
        point: GlobalPoint::new(p.x, p.y),
        count: field(CGEventField::MouseEventClickState),
        to_pid: i32::try_from(field(CGEventField::EventTargetUnixProcessID)).unwrap_or(0),
    });
    pass
}

/// A scroll's distances, in lines and in points, on both axes.
const SCROLL_DELTAS: [CGEventField; 4] = [
    CGEventField::ScrollWheelEventDeltaAxis1,
    CGEventField::ScrollWheelEventDeltaAxis2,
    CGEventField::ScrollWheelEventPointDeltaAxis1,
    CGEventField::ScrollWheelEventPointDeltaAxis2,
];

/// Whether a scroll moves anything. Two fingers put on the trackpad send
/// scroll events that move nothing, to stop a scroll's momentum; those
/// don't end the hints.
fn scroll_moves(deltas: [i64; 4]) -> bool {
    deltas.iter().any(|&d| d != 0)
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::CGPoint;
    use objc2_core_graphics::{CGEventFlags, CGMouseButton};

    use super::*;

    /// A waker that panics while `on`, as code in a tap's callback might.
    fn panics_while(on: &Arc<AtomicBool>) -> Waker {
        let on = on.clone();
        Arc::new(move || assert!(!on.load(Ordering::Relaxed), "forced by a test"))
    }

    /// Calls the keyboard tap's callback with an event of the test's own, as
    /// macOS would. True if it passes the event on.
    fn passes(ctx: &TapContext, code: u16, down: bool) -> bool {
        let kind = if down {
            CGEventType::KeyDown
        } else {
            CGEventType::KeyUp
        };
        let e = CGEvent::new_keyboard_event(None, code, down).unwrap();
        CGEvent::set_flags(Some(&e), CGEventFlags(0));
        let info = ptr::from_ref(ctx).cast_mut().cast::<c_void>();
        // SAFETY: the event and the context both outlive the call.
        let out = unsafe { callback(ptr::null_mut(), kind, CFRetained::as_ptr(&e), info) };
        assert!(out.is_null() || out == CFRetained::as_ptr(&e).as_ptr());
        !out.is_null()
    }

    /// A tap's context with `key` alone as the hotkey, Caps Lock mapped to
    /// F18, whose callback panics while `panics`; and what it reports.
    fn tap(
        key: PhysicalKey,
        grabbed: &Arc<AtomicBool>,
        panics: &Arc<AtomicBool>,
    ) -> (TapContext, Receiver<HookEvent>) {
        let hotkey = Hotkey {
            modifiers: hootkey_core::Modifiers::NONE,
            key,
        };
        let (events, reported) = channel();
        let ctx = TapContext {
            grab: RefCell::new(GrabState::new(hotkey, grabbed.clone())),
            events,
            waker: Some(panics_while(panics)),
            kinds: Arc::new(KindTable::new(|_| KeyboardKind::Ansi)),
            status: Arc::new(Status::new()),
            port: OnceCell::new(),
            caps_toggle: Some(channel().0),
            caps_press: Cell::default(),
            caps_mapped: Arc::new(AtomicBool::new(true)),
            caps_lifts: Arc::default(),
            timebase: timebase(),
            panicked: Cell::new(false),
        };
        (ctx, reported)
    }

    /// `AXIsProcessTrusted` says yes there too, so Hootkey's tap ran and got
    /// no keys.
    #[test]
    fn some_apps_are_not_the_whole_mac() {
        assert_eq!(Access::of(Some(false), || true), Access::SomeApps);
        assert_eq!(Access::of(Some(true), || true), Access::WholeMac);
        assert_eq!(Access::of(Some(false), || false), Access::Off);
    }

    /// There, macOS has no question about the whole Mac.
    #[test]
    fn before_macos_27_3_its_one_answer_counts() {
        assert_eq!(Access::of(None, || true), Access::WholeMac);
        assert_eq!(Access::of(None, || false), Access::Off);
    }

    #[test]
    fn a_panic_on_a_remapped_caps_lock_gives_no_app_an_f18() {
        let grabbed = Arc::new(AtomicBool::new(false));
        let panics = Arc::new(AtomicBool::new(true));
        let (ctx, reported) = tap(PhysicalKey::CapsLock, &grabbed, &panics);
        assert!(!passes(&ctx, macremap::KVK_F18, true));
        assert!(ctx.panicked.get() && !grabbed.load(Ordering::Acquire));
        assert!(!passes(&ctx, macremap::KVK_F18, false), "its key-up");
        assert_eq!(reported.try_iter().count(), 1);
        // Once nothing panics any more, it's the hotkey again.
        panics.store(false, Ordering::Relaxed);
        assert!(!passes(&ctx, macremap::KVK_F18, true));
        assert!(matches!(reported.try_recv(), Ok(HookEvent::Hotkey { .. })));
        assert!(grabbed.load(Ordering::Acquire));
    }

    #[test]
    fn a_panic_after_caps_lock_got_its_key_back_gives_no_app_an_f18() {
        let (mut ctx, _reported) = tap(PhysicalKey::CapsLock, &Arc::default(), &Arc::default());
        // The mapping is lifted during the press, and then the callback panics.
        let mapped = ctx.caps_mapped.clone();
        ctx.waker = Some(Arc::new(move || {
            mapped.store(false, Ordering::Release);
            panic!("forced by a test");
        }));
        assert!(!passes(&ctx, macremap::KVK_F18, true));
        assert!(ctx.panicked.get() && !ctx.caps_mapped.load(Ordering::Acquire));
        assert!(!passes(&ctx, macremap::KVK_F18, false), "its key-up");
        // From then on F18 is another key's.
        assert!(passes(&ctx, macremap::KVK_F18, true));
        assert!(passes(&ctx, macremap::KVK_F18, false));
    }

    #[test]
    fn a_panic_in_the_keyboard_taps_callback_lets_go_of_the_keyboard() {
        let grabbed = Arc::new(AtomicBool::new(false));
        let panics = Arc::new(AtomicBool::new(false));
        let (ctx, reported) = tap(PhysicalKey::Space, &grabbed, &panics);
        let a = mackeys::code_of(PhysicalKey::KeyA, KeyboardKind::Ansi).unwrap();
        assert!(!passes(&ctx, mackeys::SPACE, true), "the hotkey");
        assert!(!passes(&ctx, mackeys::SPACE, false));
        assert!(!passes(&ctx, a, true), "a label's key");
        assert!(!passes(&ctx, a, false));
        assert!(grabbed.load(Ordering::Acquire) && !ctx.panicked.get());

        panics.store(true, Ordering::Relaxed);
        assert!(passes(&ctx, a, true), "the key it panicked on");
        assert!(!grabbed.load(Ordering::Acquire));
        assert!(ctx.panicked.get());
        // The rest of that key, and the next ones, reach the app too.
        assert!(passes(&ctx, a, false));
        assert!(passes(&ctx, a, true) && passes(&ctx, a, false));
        // Again, at the hotkey itself.
        assert!(passes(&ctx, mackeys::SPACE, true));
        assert!(!grabbed.load(Ordering::Acquire));
        assert!(passes(&ctx, mackeys::SPACE, false));

        // Once nothing panics any more, the hotkey works again.
        panics.store(false, Ordering::Relaxed);
        reported.try_iter().count();
        assert!(!passes(&ctx, mackeys::SPACE, true));
        assert!(matches!(reported.try_recv(), Ok(HookEvent::Hotkey { .. })));
    }

    #[test]
    fn a_panic_in_the_click_watchs_callback_passes_the_click_on() {
        let panics = Arc::new(AtomicBool::new(true));
        let (events, reported) = channel();
        let (seen, _clicks) = channel();
        let ctx = WatchContext {
            seen,
            user: Some(MouseReport {
                grab: GrabRelease(Arc::new(AtomicBool::new(true))),
                events,
                waker: Some(panics_while(&panics)),
            }),
            // None of the test's own events, so they count as the user's.
            me: -1,
            port: OnceCell::new(),
            panicked: Cell::new(false),
        };
        let down = CGEventType::LeftMouseDown;
        let at = CGPoint { x: 1.0, y: 1.0 };
        let e = CGEvent::new_mouse_event(None, down, at, CGMouseButton::Left).unwrap();
        let info = ptr::from_ref(&ctx).cast_mut().cast::<c_void>();
        for panicking in [true, false] {
            panics.store(panicking, Ordering::Relaxed);
            ctx.panicked.set(false);
            // SAFETY: the event and the context both outlive the call.
            let out =
                unsafe { watch_callback(ptr::null_mut(), down, CFRetained::as_ptr(&e), info) };
            assert_eq!(out, CFRetained::as_ptr(&e).as_ptr());
            assert_eq!(ctx.panicked.get(), panicking);
            assert!(matches!(reported.try_recv(), Ok(HookEvent::Mouse { .. })));
        }
    }

    /// A tap's context with Caps Lock as the hotkey, mapped to F18, and what
    /// it reports and which switches of caps lock it asks for. No tap is
    /// made: the tests hand it events of their own, which go nowhere else.
    fn caps_tap() -> (TapContext, Receiver<HookEvent>, Receiver<u64>) {
        let (events, reported) = channel();
        let (toggle, switches) = channel();
        let ctx = TapContext {
            grab: RefCell::new(GrabState::new(Hotkey::CAPS_LOCK, Arc::default())),
            events,
            waker: None,
            kinds: Arc::new(KindTable::new(|_| KeyboardKind::Ansi)),
            status: Arc::new(Status::new()),
            port: OnceCell::new(),
            caps_toggle: Some(toggle),
            caps_press: Cell::default(),
            caps_mapped: Arc::new(AtomicBool::new(true)),
            caps_lifts: Arc::default(),
            timebase: timebase(),
            panicked: Cell::new(false),
        };
        (ctx, reported, switches)
    }

    /// `kVK_Shift`.
    const SHIFT: u16 = 0x38;

    /// Hands `ctx` a key event with left Shift down or not. True if the tap
    /// swallows it.
    fn key(ctx: &TapContext, kind: CGEventType, code: u16, shift: bool, repeat: bool) -> bool {
        let e = CGEvent::new_keyboard_event(None, code, kind != CGEventType::KeyUp).unwrap();
        let left_shift = mackeys::modifier(SHIFT).unwrap();
        let flags = if shift {
            left_shift.generic_flag | left_shift.device_flag
        } else {
            0
        };
        CGEvent::set_flags(Some(&e), CGEventFlags(flags));
        let field = CGEventField::KeyboardEventAutorepeat;
        CGEvent::set_integer_value_field(Some(&e), field, i64::from(repeat));
        ctx.swallow(kind, &e)
    }

    #[test]
    fn caps_lock_is_the_hotkey_again_after_a_switch_whose_key_up_was_lost() {
        let (ctx, reported, switches) = caps_tap();
        let f18 = macremap::KVK_F18;
        assert!(!key(&ctx, CGEventType::FlagsChanged, SHIFT, true, false));
        assert!(key(&ctx, CGEventType::KeyDown, f18, true, false));
        assert_eq!(switches.try_iter().count(), 1, "Shift + Caps Lock");
        assert!(!key(&ctx, CGEventType::FlagsChanged, SHIFT, false, false));
        // Held on past Shift, it's neither the hotkey nor another switch.
        assert!(key(&ctx, CGEventType::KeyDown, f18, false, true));
        assert_eq!(reported.try_iter().count(), 0);
        // The key-up never comes, and then Caps Lock is pressed.
        assert!(key(&ctx, CGEventType::KeyDown, f18, false, false));
        assert!(matches!(reported.try_recv(), Ok(HookEvent::Hotkey { .. })));
        assert!(key(&ctx, CGEventType::KeyUp, f18, false, false));
        assert_eq!(reported.try_iter().count(), 0);
        assert_eq!(switches.try_iter().count(), 0);
    }

    /// A key event as a program posts it: from a process, unlike a
    /// keyboard's, with no modifier down, and with `text`. An ordinary key's
    /// is what the key gives, or nothing.
    fn posted(code: u16, down: bool, text: &str) -> CFRetained<CGEvent> {
        let e = CGEvent::new_keyboard_event(None, code, down).unwrap();
        CGEvent::set_flags(Some(&e), CGEventFlags(0));
        from_process(&e, 4242);
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: the string is valid for the call, with that length.
        unsafe {
            CGEvent::keyboard_set_unicode_string(Some(&e), units.len() as _, units.as_ptr());
        }
        let mut has = [0; MAX_TEXT];
        assert_eq!(text_of(&e, &mut has), &units[..units.len().min(MAX_TEXT)]);
        e
    }

    /// Says that `e` comes from process `pid`; 0 is a keyboard's.
    fn from_process(e: &CGEvent, pid: i64) {
        let field = CGEventField::EventSourceUnixProcessID;
        CGEvent::set_integer_value_field(Some(e), field, pid);
        let set = CGEvent::integer_value_field(Some(e), field);
        assert_eq!(set, pid, "the test can't set an event's process");
    }

    fn kind(down: bool) -> CGEventType {
        if down {
            CGEventType::KeyDown
        } else {
            CGEventType::KeyUp
        }
    }

    const A: u16 = 0x00;

    /// What a [`MacLayout`] would have read on a US layout. Tests don't run on
    /// the main thread, where it can.
    fn us_texts(code: u16) -> OwnText {
        if code == A {
            OwnText::of_key(&[0x61], Some('a'))
        } else {
            OwnText::of_key(&[0x20], Some(' '))
        }
    }

    /// Text as programs send it: whole, or a character at a time, with A's
    /// code or Space's.
    const TEXTS: [(u16, &str); 6] = [
        (A, "hello there"),
        (A, "é"),
        (A, " "),
        (mackeys::SPACE, "hello there"),
        (mackeys::SPACE, "a"),
        (mackeys::SPACE, ":"),
    ];

    /// A and Space as programs post them, such as a remote control: with the
    /// key's own text, with its capital, or with none, as from a program
    /// whose main thread has made no event.
    const KEYS: [(u16, &str, PhysicalKey); 5] = [
        (A, "a", PhysicalKey::KeyA),
        (A, "A", PhysicalKey::KeyA),
        (A, "", PhysicalKey::KeyA),
        (mackeys::SPACE, " ", PhysicalKey::Space),
        (mackeys::SPACE, "", PhysicalKey::Space),
    ];

    #[test]
    fn another_programs_text_reaches_the_app_while_hints_are_up() {
        let (ctx, reported, _switches) = caps_tap();
        ctx.status.set_own_texts(us_texts);
        let send = |e: &CGEvent, down| ctx.swallow(kind(down), e);
        let all_pass = |when: &str| {
            for (code, text) in TEXTS {
                for down in [true, false] {
                    let e = posted(code, down, text);
                    assert!(!send(&e, down), "{text:?}, down: {down}, {when}");
                }
            }
            assert_eq!(reported.try_iter().count(), 0, "{when}");
        };
        all_pass("before the hotkey");
        let f18 = macremap::KVK_F18;
        assert!(key(&ctx, CGEventType::KeyDown, f18, false, false));
        assert!(matches!(reported.try_recv(), Ok(HookEvent::Hotkey { .. })));
        all_pass("with hints up");

        // Not compared with caps lock on: a key, as any other.
        let caps_lock_on = posted(A, true, "é");
        CGEvent::set_flags(Some(&caps_lock_on), CGEventFlags(0x0001_0000));
        assert!(send(&caps_lock_on, true));
        assert!(matches!(reported.try_recv(), Ok(HookEvent::Key(k)) if k.key == PhysicalKey::KeyA));
        assert!(send(&posted(A, false, "a"), false));

        for (code, text, is) in KEYS {
            assert!(send(&posted(code, true, text), true), "{is:?}, {text:?}");
            let label = reported.try_recv();
            assert!(
                matches!(label, Ok(HookEvent::Key(k)) if k.key == is),
                "{text:?}: {label:?}"
            );
            // Text between its key-down and its key-up is neither's.
            all_pass("with a label key held");
            assert!(send(&posted(code, false, text), false), "{is:?}'s key-up");
        }
    }

    #[test]
    fn a_keyboards_key_is_never_text() {
        for (code, text) in TEXTS {
            for down in [true, false] {
                let e = posted(code, down, text);
                let own = us_texts(code);
                assert!(is_text(kind(down), &e, own), "{text:?} from a program");
                // As a dead key before it might make it.
                from_process(&e, 0);
                assert!(!is_text(kind(down), &e, own), "{text:?} from a keyboard");
            }
        }
    }

    #[test]
    fn text_is_a_key_until_the_layout_has_been_read() {
        let (ctx, reported, _switches) = caps_tap();
        assert!(key(
            &ctx,
            CGEventType::KeyDown,
            macremap::KVK_F18,
            false,
            false
        ));
        assert!(matches!(reported.try_recv(), Ok(HookEvent::Hotkey { .. })));
        let text = posted(A, true, "é");
        assert!(ctx.swallow(CGEventType::KeyDown, &text));
        ctx.status.set_own_texts(us_texts);
        assert!(!ctx.swallow(CGEventType::KeyDown, &text));
    }

    /// The callback's time by kind of event, before the hotkey and with
    /// hints up: what telling text from keys adds is the difference to D,
    /// whose code rules text out. A measurement: `scripts/mac-test.sh -p
    /// hootkey-input -- --ignored --nocapture text_check_cost`.
    #[test]
    #[ignore = "a measurement"]
    fn text_check_cost() {
        let (ctx, _reported, _switches) = caps_tap();
        ctx.status.set_own_texts(us_texts);
        let keyboards = |code, text| {
            let e = posted(code, true, text);
            from_process(&e, 0);
            e
        };
        let d = mackeys::code_of(PhysicalKey::KeyD, KeyboardKind::Ansi).unwrap();
        let events = [
            ("a keyboard's D", keyboards(d, "d")),
            ("a keyboard's A", keyboards(A, "a")),
            ("a program's D", posted(d, true, "d")),
            ("a program's A", posted(A, true, "a")),
            ("a program's text", posted(A, true, "hello there")),
        ];
        let measure = |when: &str| {
            for (what, e) in &events {
                let mut took: Vec<Duration> = (0..5_000)
                    .map(|_| {
                        let start = Instant::now();
                        std::hint::black_box(ctx.swallow(CGEventType::KeyDown, e));
                        start.elapsed()
                    })
                    .collect();
                let first = took[0];
                took.sort_unstable();
                let at = |p: usize| took[(took.len() - 1) * p / 100];
                let (p50, p99, max) = (at(50), at(99), at(100));
                println!("{when}, {what}: {p50:?} p50, {p99:?} p99, {max:?} max, {first:?} first");
            }
        };
        for _ in 0..2 {
            measure("before the hotkey");
        }
        assert!(key(
            &ctx,
            CGEventType::KeyDown,
            macremap::KVK_F18,
            false,
            false
        ));
        for _ in 0..2 {
            measure("with hints up");
        }
    }

    /// Runs `body` with a stop signal on a thread of its own, and gives the
    /// signal and what `body` returns, once it does.
    fn on_a_run_loop<T: Send + 'static>(
        body: impl FnOnce(&StopSignal) -> T + Send + 'static,
    ) -> (StopSignal, Receiver<T>) {
        let (ready, made) = channel();
        let (done, returned) = channel();
        thread::spawn(move || {
            let stop = StopSignal::new().unwrap();
            ready.send(stop.clone()).unwrap();
            let _ = done.send(body(&stop));
        });
        (made.recv().unwrap(), returned)
    }

    const SOON: Duration = Duration::from_secs(5);

    #[test]
    fn a_stop_just_before_the_run_loop_runs_is_not_lost() {
        // As if it came right after `run` saw that there was none yet.
        let (_, returned) = on_a_run_loop(|stop| {
            stop.stop();
            let start = Instant::now();
            // SAFETY: a constant of Core Foundation's.
            CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 4.0, false);
            start.elapsed()
        });
        let ran = returned.recv_timeout(SOON).unwrap();
        assert!(ran < Duration::from_secs(2), "ran on for {ran:?}");
    }

    #[test]
    fn a_stop_ends_a_run_loop_that_sleeps() {
        let (stop, returned) = on_a_run_loop(StopSignal::run);
        assert!(
            returned.recv_timeout(Duration::from_millis(1500)).is_err(),
            "it stopped by itself"
        );
        stop.stop();
        assert!(returned.recv_timeout(SOON).is_ok());
        // As when Accessibility goes and then the app quits.
        stop.stop();
    }

    #[test]
    fn a_stop_ends_the_run_loop_whenever_it_comes() {
        for i in 0..400 {
            let (stop, returned) = on_a_run_loop(StopSignal::run);
            // From before the run loop runs to a little after it began.
            let until = Instant::now() + Duration::from_micros(i / 4);
            while Instant::now() < until {
                std::hint::spin_loop();
            }
            stop.stop();
            assert!(returned.recv_timeout(SOON).is_ok(), "round {i} ran on");
        }
    }

    const IN_USE: Duration = Duration::from_millis(59_999);

    #[test]
    fn the_watch_looks_four_times_a_second_only_for_a_remapped_caps_lock_in_use() {
        let (quick, slow) = (Duration::from_millis(250), Duration::from_secs(1));
        assert_eq!(Looks::every(true, Duration::ZERO), quick);
        assert_eq!(Looks::every(true, IN_USE), quick);
        assert_eq!(Looks::every(true, Duration::from_secs(60)), slow);
        assert_eq!(Looks::every(false, Duration::ZERO), slow);
        assert_eq!(Looks::every(false, Duration::from_secs(60)), slow);
    }

    #[test]
    fn a_key_the_tap_got_counts_as_input_when_the_system_did_not_count_it() {
        let status = Status::new();
        let now = Timestamp(100_000_000_000);
        let idle = |system| input_idle(system, status.last_key(), now);
        let (minute, half) = (Duration::from_secs(62), Duration::from_millis(500));
        assert_eq!(idle(minute), minute, "no key yet");
        status.got_key(Timestamp(98_000_000_000));
        assert_eq!(idle(minute), Duration::from_secs(2), "a swallowed key");
        assert_eq!(idle(half), half, "the mouse since");
        status.got_key(Timestamp(0));
        assert_eq!(
            status.last_key(),
            Some(Timestamp(1)),
            "at the clock's start"
        );
    }

    #[test]
    fn the_watch_checks_accessibility_once_a_second_at_either_pace() {
        let mut l = Looks::default();
        let mut due = |remapped, idle, looks: usize| -> Vec<bool> {
            (0..looks)
                .map(|_| l.trust_due(Looks::every(remapped, idle)))
                .collect()
        };
        let second = [false, false, false, true];
        assert_eq!(due(true, IN_USE, 8), [second, second].concat());
        assert_eq!(due(true, IDLE, 3), [true; 3]);
        // Going idle in the middle of a second doesn't put the check off.
        assert_eq!(due(true, IN_USE, 2), [false; 2]);
        assert_eq!(due(true, IDLE, 2), [true; 2]);
        assert_eq!(due(false, IN_USE, 3), [true; 3]);
    }

    #[test]
    fn only_a_scroll_that_moves_counts() {
        assert!(!scroll_moves([0; 4]), "fingers put down, or lifted");
        assert!(scroll_moves([0, 0, -3, 0]), "a few points up");
        assert!(scroll_moves([1, 0, 0, 0]), "a wheel's line");
        assert!(scroll_moves([0, 0, 0, 12]), "sideways");
    }

    #[test]
    fn an_events_age_is_read_in_nanoseconds_or_in_ticks() {
        // Apple silicon: 125/3 ns a tick.
        let tb = (125, 3);
        let ticks = 6_269_524_568_212;
        let uptime = ticks * 125 / 3;
        let ms = |a: Option<Duration>| a.map(|d| d.as_millis());
        // 30 ms ago, in nanoseconds.
        assert_eq!(
            ms(age_from(uptime - 30_000_000, uptime, ticks, tb)),
            Some(30)
        );
        // 30 ms ago, in ticks.
        assert_eq!(ms(age_from(ticks - 720_000, uptime, ticks, tb)), Some(30));
        // Intel: a tick is a nanosecond.
        assert_eq!(
            ms(age_from(uptime - 5_000_000, uptime, uptime, (1, 1))),
            Some(5)
        );
        assert_eq!(age_from(0, uptime, ticks, tb), None, "no timestamp");
    }

    #[test]
    fn every_modifier_has_its_own_bit() {
        for (i, &m) in ALL_MODIFIERS.iter().enumerate() {
            assert_eq!(m as usize, i);
        }
    }

    #[test]
    fn a_move_waits_until_the_cursor_is_there() {
        let mut reads = [(10, 10), (10, 10), (99, 51)].into_iter();
        // Longer than MOVE_WAIT, which one sleep can outlast on a busy machine.
        let wait = Duration::from_secs(10);
        let there = wait_until_at((100, 50), wait, || reads.next());
        assert_eq!(there, Ok(()));
        assert_eq!(reads.next(), None, "read until it got there, and no more");
    }

    #[test]
    fn a_move_that_never_gets_there_fails() {
        let start = Instant::now();
        let wait = Duration::from_millis(5);
        let there = wait_until_at((100, 50), wait, || Some((10, 10)));
        assert_eq!(there, Err(InputError::CursorNotThere));
        assert!(start.elapsed() >= wait);
    }
}
