// SPDX-License-Identifier: GPL-3.0-or-later
//! The event tap, on a thread of its own, as Hootkey's hook would be. It
//! ends itself after its time, and a watchdog process kills this one if it
//! doesn't.

use std::ffi::c_void;
use std::process::{Command, Stdio};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, sleep};
use std::time::Duration;

use hootkey_core::{Modifiers, PhysicalKey, Timestamp};
use hootkey_input::grab::{GrabState, RawKey};
use hootkey_input::scancode::ModifierKey;
use hootkey_input::{HookEvent, Hotkey};
use objc2_app_kit::NSEvent;
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopDefaultMode};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use crate::carbon;
use crate::clock;
use crate::keymap::{self, CAPS_LOCK, ESCAPE};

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
}

pub struct Shared {
    pub mode: Mode,
    iso: bool,
    pub grabbed: Arc<AtomicBool>,
    grab: Mutex<GrabState>,
    pub log: Mutex<Log>,
    port: AtomicPtr<CFMachPort>,
    /// The tap thread's run loop, to end it early.
    run_loop: AtomicPtr<CFRunLoop>,
    /// The slow mode's next delay, in ms; 0 once it is done.
    delay_ms: AtomicU64,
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

    /// Waits for the tap to end.
    pub fn join(self) -> Result<Arc<Shared>, String> {
        self.thread
            .join()
            .map_err(|_| "the tap thread panicked".to_string())??;
        Ok(self.shared)
    }
}

/// Kills `args[0]` after `args[1]` seconds if it is still this program.
pub fn watchdog(args: &[String]) {
    let pid: i32 = args.first().and_then(|a| a.parse().ok()).unwrap_or(0);
    let seconds: u64 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(60);
    let me = std::env::current_exe().ok();
    sleep(Duration::from_secs(seconds));
    // SAFETY: signal 0 only asks whether the process exists.
    if pid <= 0 || unsafe { libc::kill(pid, 0) } != 0 {
        return;
    }
    let path = executable(pid);
    if me.is_some_and(|me| me.to_string_lossy() == path) {
        eprintln!("watchdog: the spike was still running after {seconds} s; killing it");
        // SAFETY: a plain signal to a process that is this program.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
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
        _ => {
            return Err(format!(
                "no hotkey {name}: caps, cmd-shift-space or ctrl-option-space"
            ));
        }
    })
}

/// Starts a tap for `seconds` (at most [`MOST_SECONDS`]).
pub fn start(mode: Mode, seconds: u64, iso: bool) -> Result<Running, String> {
    start_with(mode, seconds, iso, hotkey("caps")?)
}

pub fn start_with(mode: Mode, seconds: u64, iso: bool, hotkey: Hotkey) -> Result<Running, String> {
    let seconds = seconds.clamp(1, MOST_SECONDS);
    spawn_watchdog(seconds)?;
    let grabbed = Arc::new(AtomicBool::new(mode == Mode::Forced));
    let shared = Arc::new(Shared {
        mode,
        iso,
        grabbed: grabbed.clone(),
        grab: Mutex::new(GrabState::new(hotkey, grabbed)),
        log: Mutex::new(Log::default()),
        port: AtomicPtr::new(ptr::null_mut()),
        run_loop: AtomicPtr::new(ptr::null_mut()),
        delay_ms: AtomicU64::new(if mode == Mode::Slow { 100 } else { 0 }),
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
        if shared.mode == Mode::Grab {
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
        Mode::Grab | Mode::Forced => {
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
            match first.report {
                Some(HookEvent::Hotkey { .. }) => {
                    log.hotkeys += 1;
                    log.this_grab = 0;
                    log.hotkey_latency_ms.extend(latency);
                }
                Some(HookEvent::Key(_)) => {
                    log.reports += 1;
                    log.this_grab += 1;
                    // As the engine: a two-key label, or Esc, ends the grab.
                    if shared.mode == Mode::Grab && (code == ESCAPE || log.this_grab == 2) {
                        shared.grabbed.store(false, Ordering::Release);
                    }
                }
                // The grab reports no mouse; the tap's mouse watch would.
                Some(HookEvent::Mouse { .. }) | None => {}
            }
            // M1 holds back a hotkey's Alt or Windows release and injects a
            // harmless key first, against Windows' menus and Start. Nothing
            // on the Mac needs that, and the spike injects nothing, so the
            // release goes through; swallowing it would leave ⌘ stuck.
            if first.disguise_release {
                log.disguises += 1;
                log.timeline
                    .push((clock::now_ns(), "hotkey modifier released, passed", false));
                return pass;
            }
            if shared.mode == Mode::Grab {
                let what = match (&first.report, kind) {
                    (Some(HookEvent::Hotkey { .. }), _) => "HOTKEY",
                    (Some(HookEvent::Key(_)), _) => "label key down",
                    (Some(HookEvent::Mouse { .. }), _) => "mouse",
                    (None, _) if caps => "caps lock switched, no hotkey",
                    (None, CGEventType::KeyDown) if repeat => "repeat",
                    (None, CGEventType::KeyDown) => "key down",
                    (None, CGEventType::KeyUp) => "key up",
                    (None, _) => "modifier",
                };
                log.timeline.push((clock::now_ns(), what, first.swallow));
            }
            if first.swallow {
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
