// SPDX-License-Identifier: GPL-3.0-or-later
//! The event tap, on a thread of its own, as Hootkey's hook would be. It
//! ends itself after its time, and a watchdog process kills this one if it
//! doesn't. For `remap`, the watchdog also puts the Caps Lock mapping back.

use std::ffi::c_void;
use std::io::Write;
use std::process::{Command, Stdio};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use hootkey_core::{Modifiers, PhysicalKey, Timestamp};
use hootkey_input::grab::{Decision, Grab, GrabState, RawKey};
use hootkey_input::scancode::{self, ModifierKey};
use hootkey_input::{HookEvent, Hotkey};
use objc2_app_kit::NSEvent;
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopDefaultMode};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use crate::carbon;
use crate::clock;
use crate::hid;
use crate::keymap::{self, CAPS_LOCK, ESCAPE, F18};

/// No tap lives longer, whatever is asked.
pub const MOST_SECONDS: u64 = 55;
/// `NX_SYSDEFINED`: media and brightness keys.
const SYSTEM_DEFINED: u32 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Passes everything, and notes what Caps Lock sends.
    Observe,
    /// The same, and drops Caps Lock's events.
    SwallowCaps,
    /// M1's grab.rs, with Caps Lock as the hotkey. Two label keys or Esc
    /// end a grab, as the engine would.
    Grab,
    /// Grabbed from the start, for injected keys. Only the test ends it.
    Forced,
    /// Grab's, with Caps Lock remapped to F18 at the HID level and F18 as
    /// the hotkey. Shift + F18 asks for a caps lock toggle, which the test
    /// serves off this thread.
    Remap,
    /// Sleeps longer and longer on each key-down until macOS disables it.
    Slow,
    /// Passes everything; counts what arrives with secure input on.
    Secure,
    /// Passes everything. Keeps the key code of a key-down only for the two
    /// keys ISO and ANSI keyboards swap, and counts the rest. Esc ends it.
    Swap,
}

#[derive(Clone, Debug)]
pub struct CapsEvent {
    pub kind: u32,
    /// Caps lock's state in the event's own flags.
    pub on: bool,
    pub latency_ms: Option<f64>,
    pub at_ns: u64,
    pub dropped: bool,
    /// For a system key event: its subtype, key type, whether it went down,
    /// and data1 as it is.
    pub system: Option<(i16, i64, bool, i64)>,
}

#[derive(Clone, Debug, Default)]
pub struct Log {
    pub events: usize,
    pub downs: usize,
    pub ups: usize,
    pub repeats: usize,
    pub flags: usize,
    pub system: usize,
    pub swallowed: usize,
    /// From the event's timestamp to the callback, for every key event.
    pub latency_ms: Vec<f64>,
    pub caps: Vec<CapsEvent>,
    pub hotkeys: usize,
    pub hotkey_latency_ms: Vec<f64>,
    pub reports: usize,
    /// Label keys in the grab now going on.
    this_grab: usize,
    pub disguises: usize,
    /// When macOS switched the tap off: why, and the delay then.
    pub disabled: Vec<(&'static str, u64)>,
    pub after_enable: usize,
    /// Events seen with secure input on, and off.
    pub secure_on: usize,
    pub secure_off: usize,
    /// In swap mode: when each key-down of [`keymap::ISO_SECTION`] or
    /// [`keymap::ANSI_GRAVE`] came, its code and the keyboard type in the
    /// event. No other key's code is kept.
    pub swap: Vec<(u64, u16, i64)>,
    /// In swap mode: key-downs of every other key, counted only.
    pub other_downs: usize,
    /// In swap mode: the keyboard type in each key-down, and how many.
    pub keyboard_types: Vec<(i64, usize)>,
    /// In grab mode: when each event came, what kind it was and whether it
    /// was swallowed. No key identities.
    pub timeline: Vec<(u64, &'static str, bool)>,
    /// What the timestamps are in: "ticks" or "ns", or None if neither fits.
    pub unit: Option<&'static str>,
    /// Caps Lock's own presses, by its raw system event (subtype 211).
    pub raw_caps: usize,
    /// Caps Lock's modifier changes (FlagsChanged, 0x39).
    pub caps_flags: usize,
    /// F18's key-downs, repeats and key-ups, Shift + F18 included.
    pub f18_downs: usize,
    pub f18_repeats: usize,
    pub f18_ups: usize,
    /// In remap mode: when each Shift + F18 asked for a caps lock toggle.
    pub toggles: Vec<u64>,
}

pub struct Shared {
    pub mode: Mode,
    iso: bool,
    pub grabbed: Arc<Grab>,
    grab: Mutex<GrabState>,
    pub log: Mutex<Log>,
    port: AtomicPtr<CFMachPort>,
    /// The tap thread's run loop, to end it early.
    run_loop: AtomicPtr<CFRunLoop>,
    /// The slow mode's next delay, in ms; 0 once it is done.
    delay_ms: AtomicU64,
    /// In remap mode: the F18 press that is down is Shift + Caps Lock's, a
    /// toggle, so its repeats and key-up are swallowed too.
    shift_f18: AtomicBool,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").field("mode", &self.mode).finish()
    }
}

pub struct Running {
    pub shared: Arc<Shared>,
    thread: JoinHandle<Result<(), String>>,
}

impl Running {
    /// Ends the tap now instead of at its time.
    pub fn stop(&self) {
        let run_loop = self.shared.run_loop.load(Ordering::Acquire);
        // SAFETY: the run loop belongs to the tap thread, which clears this
        // before its run loop goes; stopping a run loop from another thread
        // is allowed.
        if let Some(run_loop) = unsafe { run_loop.as_ref() } {
            run_loop.stop();
        }
    }

    /// Whether the tap has ended, by its time or by [`Running::stop`].
    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits for the tap to end.
    pub fn join(self) -> Result<Arc<Shared>, String> {
        self.thread
            .join()
            .map_err(|_| "the tap thread panicked".to_string())??;
        Ok(self.shared)
    }
}

/// Kills `args[0]` after `args[1]` seconds if it is still this program.
/// With `args[2]` "restore", it also puts the Caps Lock mapping back once
/// that process is gone, however it went.
pub fn watchdog(args: &[String]) {
    let pid: i32 = args.first().and_then(|a| a.parse().ok()).unwrap_or(0);
    let seconds: u64 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(60);
    if args.get(2).is_some_and(|a| a == "restore") {
        restoring_watchdog(pid, seconds);
        return;
    }
    sleep(Duration::from_secs(seconds));
    if is_spike(pid) {
        eprintln!("watchdog: the spike was still running after {seconds} s; killing it");
        // SAFETY: a plain signal to a process that is this program.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// Puts the mapping back once the spike is gone, killing it first if it
/// outlives `seconds`. Its stderr is a log file, and it writes with
/// `writeln!`, which can't panic on a closed pipe as `eprintln!` would.
fn restoring_watchdog(pid: i32, seconds: u64) {
    // Ctrl-C, a closed terminal or a plain kill end the spike, not this.
    // SAFETY: plain signal dispositions, set before any other thread runs.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
    }
    let start = Instant::now();
    let log = |what: String| {
        let at = start.elapsed().as_secs_f64();
        let _ = writeln!(std::io::stderr(), "watchdog for {pid}, {at:6.2} s: {what}");
    };
    let alive = || is_spike(pid);
    let deadline = start + Duration::from_secs(seconds);
    log(format!("watching, for {seconds} s at most"));
    loop {
        if !alive() {
            log("the spike is gone".into());
            break;
        }
        if Instant::now() >= deadline {
            log(format!(
                "the spike was still running after {seconds} s; killing it"
            ));
            // SAFETY: a plain signal to a process that is this program.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            sleep(Duration::from_millis(200));
            break;
        }
        sleep(Duration::from_millis(100));
    }
    // Only this run's own file: another run's is that run's to put back.
    // Under Hootkey's remap lock, which the run held until it ended.
    let remapper = match hid::RemapLock::take() {
        Ok(lock) => lock,
        Err(e) => {
            log(format!(
                "couldn't put the mapping back: {e}; run: mac-keys unmap"
            ));
            return;
        }
    };
    match u32::try_from(pid).map(|pid| hid::restore_run(pid, &remapper)) {
        Ok(Ok(Some(what))) => log(what),
        Ok(Ok(None)) => log("nothing to put back".into()),
        Err(_) => log(format!("no run {pid}")),
        Ok(Err(e)) => log(format!(
            "couldn't put the mapping back: {e}; run: mac-keys unmap"
        )),
    }
}

/// Whether `pid` is a running process of this program. Both paths are
/// canonical: `proc_pidpath` gives the binary's real path, and the spike
/// may have been started through a link.
pub fn is_spike(pid: i32) -> bool {
    let me = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    // SAFETY: signal 0 only asks whether the process exists.
    pid > 0 && unsafe { libc::kill(pid, 0) } == 0 && !me.is_empty() && executable(pid) == me
}

fn executable(pid: i32) -> String {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast::<c_void>(),
            buffer.len() as u32,
        )
    };
    String::from_utf8_lossy(&buffer[..len.max(0) as usize]).into_owned()
}

pub fn spawn_watchdog(seconds: u64) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe)
        .args([
            "watchdog".to_string(),
            std::process::id().to_string(),
            (seconds + 5).to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("no watchdog, so no tap: {e}"))
}

/// A watchdog for `remap`: it kills this process after `seconds` + 10, and
/// puts the mapping back as soon as this process is gone. In a process group
/// of its own, so Ctrl-C in a terminal doesn't reach it.
pub fn spawn_restoring_watchdog(seconds: u64) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = hid::watchdog_log();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let log = std::fs::File::options()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Command::new(exe)
        .args([
            "watchdog".to_string(),
            std::process::id().to_string(),
            (seconds + 10).to_string(),
            "restore".to_string(),
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log))
        .spawn()
        .map(drop)
        .map_err(|e| format!("no watchdog, so no remap: {e}"))
}

/// The hotkeys the grab can be tried with.
pub fn hotkey(name: &str) -> Result<Hotkey, String> {
    let with = |ctrl, alt, shift, meta| Modifiers {
        ctrl,
        alt,
        shift,
        meta,
    };
    Ok(match name {
        "caps" => Hotkey {
            modifiers: Modifiers::NONE,
            key: PhysicalKey::CapsLock,
        },
        "cmd-shift-space" => Hotkey {
            modifiers: with(false, false, true, true),
            key: PhysicalKey::Space,
        },
        "ctrl-option-space" => Hotkey {
            modifiers: with(true, true, false, false),
            key: PhysicalKey::Space,
        },
        // F18 has no name, so it is the Mac code above any PC scan code.
        "f18" => Hotkey {
            modifiers: Modifiers::NONE,
            key: scancode::to_physical(keymap::scan(F18, false)),
        },
        _ => {
            return Err(format!(
                "no hotkey {name}: caps, cmd-shift-space, ctrl-option-space or f18"
            ));
        }
    })
}

/// Starts a tap for `seconds` (at most [`MOST_SECONDS`]).
pub fn start(mode: Mode, seconds: u64, iso: bool) -> Result<Running, String> {
    start_with(mode, seconds, iso, hotkey("caps")?)
}

pub fn start_with(mode: Mode, seconds: u64, iso: bool, hotkey: Hotkey) -> Result<Running, String> {
    spawn_watchdog(seconds.clamp(1, MOST_SECONDS))?;
    begin(mode, seconds, iso, hotkey)
}

/// The remap mode's tap, with F18 as the hotkey. The caller has already
/// started [`spawn_restoring_watchdog`], which also kills this process.
pub fn start_remap(seconds: u64, iso: bool) -> Result<Running, String> {
    begin(Mode::Remap, seconds, iso, hotkey("f18")?)
}

fn begin(mode: Mode, seconds: u64, iso: bool, hotkey: Hotkey) -> Result<Running, String> {
    let seconds = seconds.clamp(1, MOST_SECONDS);
    let grabbed = Arc::<Grab>::default();
    if mode == Mode::Forced {
        grabbed.grab(Timestamp::now());
    }
    let shared = Arc::new(Shared {
        mode,
        iso,
        grabbed: grabbed.clone(),
        grab: Mutex::new(GrabState::new(hotkey, grabbed)),
        log: Mutex::new(Log::default()),
        port: AtomicPtr::new(ptr::null_mut()),
        run_loop: AtomicPtr::new(ptr::null_mut()),
        delay_ms: AtomicU64::new(if mode == Mode::Slow { 100 } else { 0 }),
        shift_f18: AtomicBool::new(false),
    });
    let (ready, started) = mpsc::channel();
    let inner = shared.clone();
    let thread = thread::spawn(move || run(inner, seconds, ready));
    started
        .recv()
        .map_err(|_| "the tap thread ended before starting".to_string())??;
    Ok(Running { shared, thread })
}

fn run(
    shared: Arc<Shared>,
    seconds: u64,
    ready: mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
        | (1 << CGEventType::KeyUp.0)
        | (1 << CGEventType::FlagsChanged.0)
        | (1 << SYSTEM_DEFINED);
    // The callback borrows this for as long as the tap lives; it is freed
    // after the tap is gone.
    let info = Arc::into_raw(shared.clone()).cast_mut().cast::<c_void>();
    // SAFETY: the callback matches the type, and `info` outlives the tap.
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
        // SAFETY: made above, and no tap took it.
        drop(unsafe { Arc::from_raw(info.cast::<Shared>()) });
        let _ = ready.send(Err(
            "macOS refused the tap: is mac-keys switched on under Accessibility?".into(),
        ));
        return Ok(());
    };
    shared
        .port
        .store(CFRetained::as_ptr(&port).as_ptr(), Ordering::Release);
    let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
        .ok_or("no run loop source for the tap")?;
    let run_loop = CFRunLoop::current().ok_or("no run loop")?;
    // SAFETY: a constant of the system's.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    shared
        .run_loop
        .store(CFRetained::as_ptr(&run_loop).as_ptr(), Ordering::Release);
    CGEvent::tap_enable(&port, true);
    let _ = ready.send(Ok(()));
    CFRunLoop::run_in_mode(mode, seconds as f64, false);
    shared.run_loop.store(ptr::null_mut(), Ordering::Release);
    CGEvent::tap_enable(&port, false);
    run_loop.remove_source(Some(&source), mode);
    port.invalidate();
    shared.port.store(ptr::null_mut(), Ordering::Release);
    // SAFETY: the tap is gone, so nothing borrows `info` any more.
    drop(unsafe { Arc::from_raw(info.cast::<Shared>()) });
    Ok(())
}

/// How long ago an event's timestamp was, in ms, and in which unit the
/// timestamp turned out to be.
fn age(ts: u64) -> (Option<f64>, Option<&'static str>) {
    let now = clock::ticks();
    const TEN_SECONDS_IN_TICKS: u64 = 240_000_000;
    if ts <= now && now - ts < TEN_SECONDS_IN_TICKS {
        return (
            Some(clock::ticks_to_ns(now - ts) as f64 / 1e6),
            Some("ticks"),
        );
    }
    let now = clock::ticks_to_ns(now);
    if ts <= now && now - ts < 10_000_000_000 {
        return (Some((now - ts) as f64 / 1e6), Some("ns"));
    }
    (None, None)
}

fn modifier_code(m: ModifierKey) -> u16 {
    use ModifierKey::*;
    match m {
        LeftCtrl => 0x3B,
        RightCtrl => 0x3E,
        LeftShift => 0x38,
        RightShift => 0x3C,
        LeftAlt => 0x3A,
        RightAlt => 0x3D,
        LeftMeta => 0x37,
        RightMeta => 0x36,
    }
}

fn is_down(m: ModifierKey) -> bool {
    CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, modifier_code(m))
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `info` is the Shared this tap was made with, alive until the
    // tap is gone; the event is valid for the length of the call.
    let (shared, e) = unsafe { (&*info.cast::<Shared>(), event.as_ref()) };
    let pass = event.as_ptr();
    let Ok(mut log) = shared.log.lock() else {
        return pass;
    };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        let why = if kind == CGEventType::TapDisabledByTimeout {
            "timeout"
        } else {
            "user input"
        };
        log.disabled
            .push((why, shared.delay_ms.swap(0, Ordering::AcqRel)));
        let port = shared.port.load(Ordering::Acquire);
        // SAFETY: the port is alive while the tap's run loop runs, and this
        // callback runs on that run loop.
        if let Some(port) = unsafe { port.as_ref() } {
            CGEvent::tap_enable(port, true);
        }
        return pass;
    }
    log.events += 1;
    if !log.disabled.is_empty() {
        log.after_enable += 1;
    }
    let code = CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventKeycode) as u16;
    let (latency, unit) = age(CGEvent::timestamp(Some(e)));
    if log.unit.is_none() {
        log.unit = unit;
    }
    if kind.0 == SYSTEM_DEFINED {
        log.system += 1;
        // Media keys, and on some Macs Caps Lock: subtype 8 carries the key
        // type in data1's high half and the state in its third byte.
        let ns = NSEvent::eventWithCGEvent(e);
        let decoded = ns.map(|n| {
            let data = n.data1() as i64;
            (
                n.subtype().0,
                (data >> 16) & 0xFFFF,
                (data >> 8) & 0xFF == 0x0A,
                data,
            )
        });
        // Subtype 8, key type 4: NX_KEYTYPE_CAPS_LOCK.
        let caps_key = decoded.is_some_and(|d| d.0 == 8 && d.1 == 4);
        let dropped = caps_key && shared.mode == Mode::SwallowCaps;
        if matches!(shared.mode, Mode::Observe | Mode::SwallowCaps) {
            log.caps.push(CapsEvent {
                kind: kind.0,
                on: CGEvent::flags(Some(e)).contains(CGEventFlags::MaskAlphaShift),
                latency_ms: latency,
                at_ns: clock::now_ns(),
                dropped,
                system: decoded,
            });
        }
        if decoded.is_some_and(|d| d.0 == 211 && d.3 == 1) {
            log.raw_caps += 1;
        }
        if matches!(shared.mode, Mode::Grab | Mode::Remap) {
            let what = match decoded {
                Some((211, _, _, 1)) => Some("Caps Lock pressed (raw)"),
                Some((211, _, _, 0)) => Some("Caps Lock released (raw)"),
                _ => None,
            };
            if let Some(what) = what {
                log.timeline.push((clock::now_ns(), what, false));
            }
        }
        if dropped {
            log.swallowed += 1;
            return ptr::null_mut();
        }
        return pass;
    }
    log.latency_ms.extend(latency);
    let repeat = CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventAutorepeat) != 0;
    match kind {
        CGEventType::KeyDown if repeat => log.repeats += 1,
        CGEventType::KeyDown => log.downs += 1,
        CGEventType::KeyUp => log.ups += 1,
        _ => log.flags += 1,
    }
    let flags = CGEvent::flags(Some(e));
    let caps = kind == CGEventType::FlagsChanged && code == CAPS_LOCK;
    if caps {
        log.caps_flags += 1;
    }
    if code == F18 {
        match kind {
            CGEventType::KeyDown if repeat => log.f18_repeats += 1,
            CGEventType::KeyDown => log.f18_downs += 1,
            CGEventType::KeyUp => log.f18_ups += 1,
            _ => {}
        }
    }

    match shared.mode {
        Mode::Observe | Mode::SwallowCaps => {
            let dropped = caps && shared.mode == Mode::SwallowCaps;
            if caps || code == CAPS_LOCK {
                log.caps.push(CapsEvent {
                    kind: kind.0,
                    on: flags.contains(CGEventFlags::MaskAlphaShift),
                    latency_ms: latency,
                    at_ns: clock::now_ns(),
                    dropped,
                    system: None,
                });
            }
            if dropped {
                log.swallowed += 1;
                return ptr::null_mut();
            }
            pass
        }
        Mode::Swap => {
            if kind == CGEventType::KeyDown && !repeat {
                let keyboard =
                    CGEvent::integer_value_field(Some(e), CGEventField::KeyboardEventKeyboardType);
                match log.keyboard_types.iter_mut().find(|(k, _)| *k == keyboard) {
                    Some((_, n)) => *n += 1,
                    None => log.keyboard_types.push((keyboard, 1)),
                }
                if code == keymap::ISO_SECTION || code == keymap::ANSI_GRAVE {
                    log.swap.push((clock::now_ns(), code, keyboard));
                } else {
                    log.other_downs += 1;
                }
                if code == ESCAPE {
                    let run_loop = shared.run_loop.load(Ordering::Acquire);
                    // SAFETY: this callback runs on the tap's run loop, which
                    // is alive while it does.
                    if let Some(run_loop) = unsafe { run_loop.as_ref() } {
                        run_loop.stop();
                    }
                }
            }
            pass
        }
        Mode::Secure => {
            // A plain flag read, which is allowed off the main thread.
            if carbon::secure_input() {
                log.secure_on += 1;
            } else {
                log.secure_off += 1;
            }
            pass
        }
        Mode::Slow => {
            let delay = shared.delay_ms.load(Ordering::Acquire);
            if kind == CGEventType::KeyDown && !repeat && delay > 0 {
                drop(log);
                sleep(Duration::from_millis(delay));
                // Only if the timeout hasn't reset it meanwhile.
                let _ = shared.delay_ms.compare_exchange(
                    delay,
                    (delay * 3 / 2).min(4000),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
            pass
        }
        Mode::Grab | Mode::Forced | Mode::Remap => {
            if shared.mode == Mode::Remap && code == F18 {
                // Shift + Caps Lock: a caps lock toggle, asked for here and
                // served by the test, since it is IPC to the HID system.
                // The press picks its owner, the toggle or the grab, and
                // keeps it through its repeats and its release, whatever
                // Shift does meanwhile.
                let down = kind == CGEventType::KeyDown;
                if down && !repeat {
                    let shift = flags.contains(CGEventFlags::MaskShift);
                    shared.shift_f18.store(shift, Ordering::Release);
                    if shift {
                        log.toggles.push(clock::now_ns());
                        log.timeline.push((
                            clock::now_ns(),
                            "Shift + Caps Lock: toggle asked",
                            true,
                        ));
                    }
                }
                if shared.shift_f18.load(Ordering::Acquire) {
                    if !down {
                        shared.shift_f18.store(false, Ordering::Release);
                    }
                    log.swallowed += 1;
                    return ptr::null_mut();
                }
            }
            let at = Timestamp(clock::now_ns());
            let scan = keymap::scan(code, shared.iso);
            // Caps Lock sends one flags change per press and none on release.
            let presses: Vec<RawKey> = if caps {
                vec![
                    RawKey {
                        scan,
                        down: true,
                        at,
                    },
                    RawKey {
                        scan,
                        down: false,
                        at,
                    },
                ]
            } else if kind == CGEventType::FlagsChanged {
                let Some((bit, _)) = keymap::modifier(code) else {
                    return pass;
                };
                vec![RawKey {
                    scan,
                    down: flags.0 & bit != 0,
                    at,
                }]
            } else {
                vec![RawKey {
                    scan,
                    down: kind == CGEventType::KeyDown,
                    at,
                }]
            };
            let Ok(mut grab) = shared.grab.lock() else {
                return pass;
            };
            let mut decisions = presses.into_iter().map(|k| grab.on_key(k, is_down));
            let Some(first) = decisions.next() else {
                return pass;
            };
            decisions.for_each(drop);
            let (swallow, report) = match first {
                Decision::Swallow(report) => (true, report),
                Decision::Pass | Decision::DisguiseRelease => (false, None),
            };
            match report {
                Some(HookEvent::Hotkey { .. }) => {
                    log.hotkeys += 1;
                    log.this_grab = 0;
                    log.hotkey_latency_ms.extend(latency);
                }
                Some(HookEvent::Key(_)) => {
                    log.reports += 1;
                    log.this_grab += 1;
                    // As the engine: a two-key label, or Esc, ends the grab.
                    if matches!(shared.mode, Mode::Grab | Mode::Remap)
                        && (code == ESCAPE || log.this_grab == 2)
                    {
                        shared.grabbed.end();
                    }
                }
                // The grab reports no mouse; the tap's mouse watch would.
                Some(HookEvent::Mouse { .. }) | None => {}
            }
            // M1 holds back a hotkey's Alt or Windows release and injects a
            // harmless key first, against Windows' menus and Start. Nothing
            // on the Mac needs that, and the spike injects nothing, so the
            // release goes through; swallowing it would leave ⌘ stuck.
            if first == Decision::DisguiseRelease {
                log.disguises += 1;
                log.timeline
                    .push((clock::now_ns(), "hotkey modifier released, passed", false));
                return pass;
            }
            if matches!(shared.mode, Mode::Grab | Mode::Remap) {
                let what = match (&report, kind) {
                    (Some(HookEvent::Hotkey { .. }), _) => "HOTKEY",
                    (Some(HookEvent::Key(_)), _) => "label key down",
                    (Some(HookEvent::Mouse { .. }), _) => "mouse",
                    (None, _) if caps => "caps lock switched, no hotkey",
                    (None, CGEventType::KeyDown) if repeat => "repeat",
                    (None, CGEventType::KeyDown) => "key down",
                    (None, CGEventType::KeyUp) => "key up",
                    (None, _) => "modifier",
                };
                log.timeline.push((clock::now_ns(), what, swallow));
            }
            if swallow {
                log.swallowed += 1;
                return ptr::null_mut();
            }
            pass
        }
    }
}

/// Keys the system thinks are down, of the ones a keyboard has.
pub fn stuck() -> Vec<u16> {
    (0..0x80u16)
        .filter(|&c| CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, c))
        .collect()
}

/// Whether caps lock is on, by the system's own state: as the HID system
/// and as the session see it.
pub fn caps_on() -> (bool, bool) {
    let on = |state| CGEventSource::flags_state(state).contains(CGEventFlags::MaskAlphaShift);
    (
        on(CGEventSourceStateID::HIDSystemState),
        on(CGEventSourceStateID::CombinedSessionState),
    )
}
