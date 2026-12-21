// SPDX-License-Identifier: GPL-3.0-or-later
//! What macOS 27.3 tells an app that someone allowed to control some apps
//! only, not the whole Mac, and whether a running app notices the switch.
//!
//! It's an app of its own, so Hootkey's own permission isn't touched.
//!
//!   watch FILE   prints every answer as it changes, and what a new process
//!                is told at that moment, with an active tap like Hootkey's
//!                that passes every key on; takes commands from FILE:
//!                  ask-any   asks macOS as Hootkey did: the prompt alone
//!                  ask-all   asks for the whole Mac
//!                  tap       makes the tap again
//!                  quit
//!   answers      the answers of this moment, then ends
//!   cost         what each question costs
//!
//! It prints times, answers and how many keys the tap got. Never which.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("mac-access-check needs macOS");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("answers") => println!("{}", ask::Answers::now()),
        Some("cost") => ask::cost(),
        Some("watch") if args.len() == 2 => {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            // An AppKit app with a run loop, as Hootkey is.
            let app = NSApplication::sharedApplication(mtm);
            app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            let file = std::path::PathBuf::from(&args[1]);
            std::thread::spawn(move || {
                watch::run(&file);
                std::process::exit(0);
            });
            app.run();
        }
        _ => {
            eprintln!("usage: mac-access-check watch FILE | answers | cost");
            std::process::exit(2);
        }
    }
}

#[cfg(target_os = "macos")]
mod ask {
    use std::ffi::CStr;
    use std::fmt;
    use std::time::Instant;

    use objc2_application_services::{
        AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
    };
    use objc2_core_foundation::{CFBoolean, CFDictionary, CFString, CFType};
    use objc2_core_graphics::{CGPreflightListenEventAccess, CGPreflightPostEventAccess};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOHIDCheckAccess(request: u32) -> u32;
    }

    /// One of HIServices' string constants; None where macOS lacks it.
    fn constant(name: &CStr) -> Option<&'static CFString> {
        // SAFETY: looks a name up in what is loaded already.
        let at = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
        // SAFETY: the constants asked for here are CFStringRefs that live as
        // long as the process.
        unsafe { at.cast::<*const CFString>().as_ref()?.as_ref() }
    }

    /// The two constants of macOS 27.3's option, looked up each time.
    fn option() -> Option<(&'static CFString, &'static CFString)> {
        Some((
            constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?,
            constant(c"kAXTrustedCheckTargetAllApplications")?,
        ))
    }

    thread_local! {
        /// The same, looked up once, as Hootkey does.
        static OPTION: Option<(&'static CFString, &'static CFString)> = option();
    }

    /// Whether the whole Mac is allowed, by macOS 27.3's own option; None
    /// before 27.3.
    pub fn all(prompt: bool) -> Option<bool> {
        let (target, every) = OPTION.with(|o| *o)?;
        // SAFETY: a constant that lives as long as the process.
        let ask: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
        let values: [&CFType; 2] = [every.as_ref(), CFBoolean::new(prompt).as_ref()];
        let options = CFDictionary::<CFString, CFType>::from_slices(&[target, ask], &values);
        // SAFETY: the options are what the header says.
        Some(unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) })
    }

    /// As Hootkey asked before: the prompt, and nothing about which apps.
    pub fn any_with_prompt() -> bool {
        // SAFETY: a constant that lives as long as the process.
        let ask: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
        let options =
            CFDictionary::<CFString, CFBoolean>::from_slices(&[ask], &[CFBoolean::new(true)]);
        // SAFETY: the options are what the header says.
        unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
    }

    pub fn any() -> bool {
        // SAFETY: takes nothing and reads a permission.
        unsafe { AXIsProcessTrusted() }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct Answers {
        pub any: bool,
        pub all: Option<bool>,
        post: bool,
        listen: bool,
        hid_post: u32,
    }

    impl Answers {
        pub fn now() -> Self {
            Self {
                any: any(),
                all: all(false),
                post: CGPreflightPostEventAccess(),
                listen: CGPreflightListenEventAccess(),
                // SAFETY: takes and returns plain values.
                hid_post: unsafe { IOHIDCheckAccess(0) },
            }
        }
    }

    impl fmt::Display for Answers {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let yes = |b| if b { "yes" } else { "no" };
            write!(
                f,
                "AXIsProcessTrusted {}, all apps {}, post {}, listen {}, IOHID post {}",
                yes(self.any),
                self.all.map_or("(no such option)", yes),
                yes(self.post),
                yes(self.listen),
                ["granted", "denied", "unknown"]
                    .get(self.hid_post as usize)
                    .unwrap_or(&"?"),
            )
        }
    }

    fn time(name: &str, f: impl Fn() -> bool) {
        let mut us: Vec<f64> = (0..2000)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(f());
                start.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        us.sort_by(f64::total_cmp);
        println!(
            "{name:20} median {:6.0} us, 99% {:6.0}, most {:6.0}",
            us[us.len() / 2],
            us[us.len() * 99 / 100],
            us[us.len() - 1]
        );
    }

    /// Two rounds, so that a drift shows.
    pub fn cost() {
        for _ in 0..2 {
            time("AXIsProcessTrusted", any);
            time("all apps", || all(false) == Some(true));
            time("the option's lookup", || option().is_some());
            time("post", || CGPreflightPostEventAccess());
        }
    }
}

#[cfg(target_os = "macos")]
mod watch {
    use std::ffi::c_void;
    use std::path::Path;
    use std::process::Command;
    use std::ptr::{self, NonNull};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{Sender, channel};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use objc2_core_foundation::{CFMachPort, CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_core_graphics::{
        CGEvent, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
        CGEventTapProxy, CGEventType,
    };

    use crate::ask::{self, Answers};

    const EVERY: Duration = Duration::from_millis(200);

    #[derive(Default)]
    struct Seen {
        keys: AtomicU64,
        switched_off: AtomicU64,
        enabled: AtomicBool,
        stop: AtomicBool,
    }

    struct Tap {
        seen: Arc<Seen>,
        thread: JoinHandle<()>,
    }

    impl Tap {
        fn start() -> Option<Self> {
            let seen = Arc::new(Seen::default());
            let (ready, made) = channel();
            let mine = seen.clone();
            let thread = thread::spawn(move || run_tap(&mine, &ready));
            made.recv().ok()?.then_some(Self { seen, thread })
        }

        fn stop(self) {
            self.seen.stop.store(true, Ordering::Relaxed);
            let _ = self.thread.join();
        }
    }

    fn run_tap(seen: &Seen, ready: &Sender<bool>) {
        let mask: CGEventMask = (1 << CGEventType::KeyDown.0)
            | (1 << CGEventType::KeyUp.0)
            | (1 << CGEventType::FlagsChanged.0);
        // SAFETY: the callback has the right type, and `seen` outlives the
        // tap, which is gone before this returns.
        let port = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                mask,
                Some(callback),
                ptr::from_ref(seen).cast_mut().cast::<c_void>(),
            )
        };
        let (Some(port), Some(here)) = (port, CFRunLoop::current()) else {
            let _ = ready.send(false);
            return;
        };
        let source = CFMachPort::new_run_loop_source(None, Some(&port), 0);
        // SAFETY: a constant of Core Foundation's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        here.add_source(source.as_deref(), mode);
        CGEvent::tap_enable(&port, true);
        seen.enabled
            .store(CGEvent::tap_is_enabled(&port), Ordering::Relaxed);
        let _ = ready.send(true);
        while !seen.stop.load(Ordering::Relaxed) {
            CFRunLoop::run_in_mode(mode, 0.1, false);
            seen.enabled
                .store(CGEvent::tap_is_enabled(&port), Ordering::Relaxed);
        }
        CGEvent::tap_enable(&port, false);
        port.invalidate();
    }

    /// Counts the event and passes it on.
    unsafe extern "C-unwind" fn callback(
        _proxy: CGEventTapProxy,
        kind: CGEventType,
        event: NonNull<CGEvent>,
        info: *mut c_void,
    ) -> *mut CGEvent {
        // SAFETY: `info` is the Seen the tap was made with, which outlives it.
        let seen = unsafe { &*info.cast::<Seen>() };
        let off = matches!(
            kind,
            CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
        );
        let count = if off { &seen.switched_off } else { &seen.keys };
        count.fetch_add(1, Ordering::Relaxed);
        event.as_ptr()
    }

    pub fn run(commands: &Path) {
        let start = Instant::now();
        let say = |what: &str| println!("{:7.1} s  {what}", start.elapsed().as_secs_f64());
        let mut last = Answers::now();
        say(&format!("started: {last}"));
        let mut tap: Option<Tap> = None;
        let mut heard = 0;
        let (mut done, mut counted) = (0, Instant::now());
        loop {
            let now = Answers::now();
            if now != last {
                say(&format!("now: {now}"));
                say(&format!("  a new process: {}", fresh()));
                last = now;
            }
            // An active tap must not outlive the permission.
            if !now.any
                && let Some(t) = tap.take()
            {
                t.stop();
                say("the tap is removed: nothing is allowed");
            }
            if now.any && tap.is_none() {
                tap = Tap::start();
                heard = 0;
                say(if tap.is_some() {
                    "a tap is made"
                } else {
                    "macOS gives no tap"
                });
            }
            let text = std::fs::read_to_string(commands).unwrap_or_default();
            // A line still being written has no end yet.
            let whole = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
            for c in whole.lines().skip(done) {
                done += 1;
                match c {
                    "ask-any" => say(&format!("== ask-any: {}", ask::any_with_prompt())),
                    "ask-all" => say(&format!("== ask-all: {:?}", ask::all(true))),
                    "tap" => {
                        if let Some(t) = tap.take() {
                            t.stop();
                        }
                        say("== tap");
                    }
                    "quit" => {
                        if let Some(t) = tap.take() {
                            t.stop();
                        }
                        say("quit");
                        return;
                    }
                    // Notes what the person at the Mac was told to do.
                    note => say(&format!("-- {note}")),
                }
            }
            if counted.elapsed() >= Duration::from_secs(2) {
                counted = Instant::now();
                if let Some(t) = &tap {
                    let n = t.seen.keys.load(Ordering::Relaxed);
                    say(&format!(
                        "the tap: {} key events in 2 s, enabled {}, switched off {} times",
                        n - heard,
                        t.seen.enabled.load(Ordering::Relaxed),
                        t.seen.switched_off.load(Ordering::Relaxed)
                    ));
                    heard = n;
                }
            }
            thread::sleep(EVERY);
        }
    }

    fn fresh() -> String {
        std::env::current_exe()
            .and_then(|me| Command::new(me).arg("answers").output())
            .map_or_else(
                |e| e.to_string(),
                |o| String::from_utf8_lossy(&o.stdout).trim().to_owned(),
            )
    }
}
