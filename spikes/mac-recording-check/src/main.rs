// SPDX-License-Identifier: GPL-3.0-or-later
//! What a running app sees when Screen Recording is switched on and off
//! (docs/plans/M3.md, step 12): whether `CGPreflightScreenCaptureAccess`
//! notices, whether a real try to capture does, and what a running stream
//! says when the permission goes.
//!
//! It's an app of its own, so it starts as one that macOS never asked about,
//! and Hootkey's own permission isn't touched. `run.sh` builds nothing; it
//! starts the app, tells the person at the Mac what to switch, and passes
//! commands through a file:
//!
//!   ask      as Hootkey's window does: `CGRequestScreenCaptureAccess`
//!   try      what can be captured, then a stream on the main display
//!   restart  stops that stream and starts the same one again
//!   quit
//!
//! It prints times, answers, frame counts and error codes. No pixels are
//! read, and nothing is named.

#[cfg(target_os = "macos")]
#[path = "../../mac-capture/src/sck.rs"]
#[allow(dead_code)]
mod sck;
#[cfg(target_os = "macos")]
#[path = "../../mac-capture/src/util.rs"]
#[allow(dead_code)]
mod util;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("mac-recording-check needs macOS");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let Some(commands) = std::env::args().nth(1) else {
        eprintln!("usage: mac-recording-check COMMANDS_FILE");
        std::process::exit(2);
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // An AppKit app with a run loop, as Hootkey is.
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    std::thread::spawn(move || {
        probe::run(std::path::Path::new(&commands));
        std::process::exit(0);
    });
    app.run();
}

#[cfg(target_os = "macos")]
mod probe {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use crate::sck::{self, Cfg, Res, Stream};

    /// How often macOS's answer and the commands are looked at.
    const EVERY: Duration = Duration::from_millis(200);

    struct Probe {
        start: Instant,
        frames: Arc<AtomicU64>,
        stream: Option<Stream>,
    }

    impl Probe {
        fn say(&self, what: &str) {
            println!("{:7.1} s  {what}", self.start.elapsed().as_secs_f64());
        }

        fn start(&mut self) {
            let content = match sck::content() {
                Ok(c) => c,
                Err(e) => return self.say(&format!("what can be captured: {e}")),
            };
            let displays = sck::displays(&content);
            self.say(&format!("what can be captured: {} displays", displays.len()));
            let Some(main) = displays.first() else {
                return;
            };
            let (frames, start) = (self.frames.clone(), self.start);
            let made = Stream::new(
                main,
                sck::filter(main, None),
                &Cfg::new(Res::Points, 3, 60.0),
                Box::new(move |_| {
                    frames.fetch_add(1, Ordering::Relaxed);
                }),
                Box::new(move |event, why| {
                    let why = why.unwrap_or_default();
                    println!("{:7.1} s  the stream: {event} {why}", start.elapsed().as_secs_f64());
                }),
            );
            match made {
                Ok(s) => {
                    self.say(&format!("start: {}", told(s.start())));
                    self.stream = Some(s);
                }
                Err(e) => self.say(&format!("a stream: {e}")),
            }
        }

        fn command(&mut self, c: &str) {
            self.say(&format!("== {c}; preflight says {}", sck::allowed()));
            match c {
                "ask" => self.say(&format!("request says {}", sck::ask())),
                "try" => {
                    if let Some(s) = self.stream.take() {
                        self.say(&format!("stop: {}", told(s.stop())));
                    }
                    self.start();
                }
                "restart" => match &self.stream {
                    Some(s) => {
                        self.say(&format!("stop: {}", told(s.stop())));
                        self.say(&format!("start again: {}", told(s.start())));
                    }
                    None => self.say("no stream to start again"),
                },
                _ => self.say("not a command"),
            }
        }
    }

    fn told(r: Result<f64, String>) -> String {
        r.map_or_else(|e| e, |ms| format!("ok, {ms:.0} ms"))
    }

    /// Runs each line that comes in `commands`, until `quit`.
    pub fn run(commands: &Path) {
        let mut p = Probe {
            start: Instant::now(),
            frames: Arc::default(),
            stream: None,
        };
        let mut allowed = sck::allowed();
        p.say(&format!("started; preflight says {allowed}"));
        let (mut done, mut counted) = (0, Instant::now());
        loop {
            let now = sck::allowed();
            if now != allowed {
                p.say(&format!("preflight now says {now}"));
                allowed = now;
            }
            let text = std::fs::read_to_string(commands).unwrap_or_default();
            // A line still being written has no end yet.
            let whole = &text[..text.rfind('\n').map_or(0, |i| i + 1)];
            for c in whole.lines().skip(done) {
                done += 1;
                if c == "quit" {
                    p.say("quit");
                    return;
                }
                p.command(c);
            }
            if counted.elapsed() >= Duration::from_secs(2) {
                counted = Instant::now();
                if p.stream.is_some() {
                    let n = p.frames.swap(0, Ordering::Relaxed);
                    p.say(&format!("{n} samples in 2 s; preflight says {now}"));
                }
            }
            std::thread::sleep(EVERY);
        }
    }
}
