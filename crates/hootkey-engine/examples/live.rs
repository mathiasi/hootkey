// SPDX-License-Identifier: GPL-3.0-or-later
//! A manual test of hints from the real accessibility provider: Windows'
//! UI Automation for M1 step 5, the Mac's for M3 step 5.
//!
//!   live [seconds] [quiet]                  on Windows (default 300)
//!   live [seconds] [hints|quiet|quiet-nopoll|drill|scan] [walks] [app]
//!                                           on the Mac (default 300, at most 1800)
//!
//! Runs the engine with the real accessibility provider, overlay, keyboard
//! hook and layout. Press the hotkey, Caps Lock (on the Mac it is F18 while
//! the example runs, D-072, and a guard, this example started again in a
//! process of its own, puts it back if the example is killed; it refuses
//! while Hootkey or another example has Caps Lock remapped): hints appear
//! on the clickable elements of every window you can see. Type a label and the mouse cursor moves to that element's click
//! point; nothing is clicked. Esc, or the hotkey again, cancels.
//!
//! `quiet` runs only the provider: no hook, no overlay, no input. On
//! Windows it composes every 2 s, as an invoke would, and prints the
//! counts; on the Mac it composes only for each summary, so what it costs
//! while nobody uses it shows, with this process's CPU each minute.
//! `quiet-nopoll` is the Mac's `quiet` without the front window's walks
//! that come without a notification, to measure what those cost; and
//! `LIVE_RELIST_MS` in the environment sets how often the windows are
//! listed, `LIVE_IDLE_AFTER_MS` how long without input the provider waits
//! to go idle, and `LIVE_DEBUG` logs its notices and menu lookups.
//!
//! It prints each invoke's timings and counts, and every 15 s a summary of
//! the background walks per app. Only executable names, window classes or
//! kinds, roles, counts and times: never titles, element names or text.
//!
//! `drill`, on the Mac, tests menus by itself: it brings `app` (Google
//! Chrome unless named) to the front, and with real clicks opens its menus,
//! slides along its menu bar, right-clicks its window and opens the Wi-Fi,
//! Bluetooth and battery status items' menus, and at set times after each
//! asks for hints as the hotkey does. Then it walks each open menu afresh
//! and compares, presses Esc, and at the end prints a table of what each
//! press found. It moves the mouse: hands off while it runs. `scan` prints
//! what the status items say about themselves (roles, frames and lengths
//! only) and which the drill would open, then walks the menu bar 30 times
//! with the status item bars to depth 1 and 30 to the worker's depth, in
//! turn: the times, and the hints per app with status items (D-076).
//!
//! On the Mac it is built as an app with `scripts/mac-build.sh --bundle
//! --example live -p hootkey-engine`, allowed under Accessibility, and
//! started with `open`. After each invoke it walks the front window once
//! more and says how many hints differ from that fresh walk, which is how
//! stale they were. `walks` names a file that gets one JSON line per walk
//! and per invoke. A shell started first kills it 5 s after its time if it
//! hasn't ended, and its tap goes with it.

#![allow(
    unsafe_code,
    reason = "reading Core Foundation's run loop mode, on the Mac"
)]

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("this example needs Windows or macOS");
}

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    if let Err(e) = live::run() {
        eprintln!("{e}");
    }
}

#[cfg(windows)]
mod live {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    use hootkey_a11y::win::{Config as A11yConfig, WalkOutcome, WalkReport, WinA11y};
    use hootkey_core::{DEFAULT_ALPHABET, GlobalPoint, MonitorId, Timestamp};
    use hootkey_engine::{Config, Engine, Outcome, Parts};
    use hootkey_gaze::NoGaze;
    use hootkey_input::win::{WinInjector, WinKeyboard, WinLayout};
    use hootkey_input::{
        HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
    };
    use hootkey_overlay::win::{Style, WinOverlay, monitors, set_dpi_aware};
    use hootkey_overlay::{Presented, label_texts};

    const SUMMARY_EVERY: Duration = Duration::from_secs(15);

    /// Moves the cursor, never clicks.
    struct CursorOnly(WinInjector);

    impl InputInjector for CursorOnly {
        fn cursor(&self) -> Result<GlobalPoint, InputError> {
            self.0.cursor()
        }

        fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError> {
            self.0.move_to(to)
        }

        fn click(&mut self, _: MouseButton, _: u8) -> Result<(), InputError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct PerApp {
        ms: Vec<f64>,
        clickable: Vec<usize>,
        changed: u32,
        events: u32,
        gave_up: u32,
    }

    fn ms(d: Duration) -> f64 {
        d.as_secs_f64() * 1000.0
    }

    pub fn run() -> Result<(), String> {
        set_dpi_aware();
        let seconds: u64 = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(300);

        let monitors = monitors().map_err(|e| format!("monitors: {e}"))?;
        for m in &monitors {
            println!(
                "{} (id {}): {}x{} at ({}, {}), {:.0}%",
                m.name,
                m.id.0,
                m.size_px.0,
                m.size_px.1,
                m.origin.x,
                m.origin.y,
                m.scale * 100.0
            );
        }

        let (walks_tx, walks_rx) = channel();
        let config = A11yConfig {
            walks: Some(walks_tx),
            ..A11yConfig::default()
        };
        let t = Instant::now();
        let a11y = Arc::new(WinA11y::start(&monitors, config).map_err(|e| e.to_string())?);
        println!(
            "accessibility provider started in {:.1} ms",
            ms(t.elapsed())
        );
        if std::env::args().nth(2).is_some_and(|a| a == "quiet") {
            quiet(&a11y, &walks_rx, Duration::from_secs(seconds));
            return Ok(());
        }

        let layout = WinLayout::foreground();
        let glyphs: Vec<char> = DEFAULT_ALPHABET
            .iter()
            .map(|&k| {
                layout
                    .label(k)
                    .and_then(|c| c.to_uppercase().next())
                    .unwrap_or('?')
            })
            .collect();
        let (presented_tx, presented_rx) = channel::<Presented>();
        let mut overlay = WinOverlay::new(Style::default(), Some(presented_tx));
        overlay.set_warm_up(label_texts(&glyphs, 3));

        let (keys_tx, keys_rx) = channel();
        let mut keyboard = WinKeyboard::new();
        keyboard
            .start(Hotkey::DEFAULT, keys_tx)
            .map_err(|e| format!("keyboard hook: {e}"))?;
        let injector = WinInjector::new().map_err(|e| format!("mouse input: {e}"))?;

        let parts = Parts {
            a11y: a11y.clone(),
            injector: CursorOnly(injector),
            overlay,
            keyboard,
            gaze: NoGaze,
            layout,
        };
        let mut engine =
            Engine::new(Config::default(), monitors, parts).map_err(|e| e.to_string())?;
        // The warm-up is done once its frame has been presented.
        while presented_rx
            .recv_timeout(Duration::from_millis(500))
            .is_ok()
        {}
        println!(
            "running for {seconds} s. Caps Lock shows hints; typing a label moves the cursor \
             there without clicking; Esc cancels."
        );

        let end = Instant::now() + Duration::from_secs(seconds);
        let mut apps: BTreeMap<String, PerApp> = BTreeMap::new();
        let mut last_summary = Instant::now();
        while Instant::now() < end {
            match keys_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(event) => {
                    let at = match event {
                        HookEvent::Hotkey { at } => at,
                        HookEvent::Key(k) => k.at,
                        HookEvent::Mouse { at } => at,
                    };
                    while presented_rx.try_recv().is_ok() {}
                    let outcome = engine.handle(event);
                    let done = Timestamp::now();
                    match outcome {
                        Ok(Outcome::Shown { hints, target }) => {
                            invoke_line(&a11y, hints, target, at, done, &presented_rx);
                        }
                        Ok(Outcome::Clicked { at, action, .. }) => {
                            println!(
                                "  {action:?}: moved the cursor to ({:.0}, {:.0}); no click",
                                at.x, at.y
                            );
                        }
                        Ok(Outcome::Narrowed { remaining }) => println!("  {remaining} left"),
                        Ok(Outcome::NoMatch) => println!("  no label goes on like that"),
                        Ok(Outcome::Cancelled) => println!("  cancelled"),
                        Ok(Outcome::Mouse) => println!("  the mouse took the hints down"),
                        Ok(Outcome::Stale { .. }) => {
                            println!("  another window is under that label now; nothing done");
                        }
                        Ok(Outcome::NothingToHint) => println!("hotkey: nothing to hint"),
                        Ok(Outcome::Ignored) => {}
                        Err(e) => println!("engine: {e}"),
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            for r in walks_rx.try_iter() {
                record(&mut apps, &r);
            }
            if last_summary.elapsed() >= SUMMARY_EVERY {
                summary(&apps);
                apps.clear();
                last_summary = Instant::now();
            }
        }
        for r in walks_rx.try_iter() {
            record(&mut apps, &r);
        }
        summary(&apps);
        Ok(())
    }

    /// Composes every 2 s as an invoke would, without hook or overlay.
    fn quiet(a11y: &WinA11y, walks_rx: &Receiver<WalkReport>, length: Duration) {
        let end = Instant::now() + length;
        let mut apps: BTreeMap<String, PerApp> = BTreeMap::new();
        let mut last_summary = Instant::now();
        while Instant::now() < end {
            std::thread::sleep(Duration::from_secs(2));
            for r in walks_rx.try_iter() {
                record(&mut apps, &r);
            }
            match a11y.compose_now() {
                Ok(c) => {
                    let counts: Vec<String> = c
                        .monitors
                        .iter()
                        .map(|(id, s)| {
                            let state = if s.complete { "" } else { ", incomplete" };
                            format!("monitor {}: {}{state}", id.0, s.elements.len())
                        })
                        .collect();
                    println!(
                        "composed: {}; {} windows listed in {:.2} ms, composed in {:.2} ms, {} covered, {} not walked yet",
                        counts.join("; "),
                        c.windows,
                        ms(c.list_time),
                        ms(c.compose_time),
                        c.occluded,
                        c.unwalked
                    );
                }
                Err(why) => println!("composed: nothing, {}", why.name()),
            }
            if last_summary.elapsed() >= SUMMARY_EVERY {
                summary(&apps);
                apps.clear();
                last_summary = Instant::now();
            }
        }
        summary(&apps);
    }

    fn invoke_line(
        a11y: &WinA11y,
        hints: usize,
        target: MonitorId,
        at: Timestamp,
        done: Timestamp,
        presented: &Receiver<Presented>,
    ) {
        let frame = presented
            .recv_timeout(Duration::from_millis(500))
            .ok()
            .filter(|p| p.drawn)
            .map(|p| p.at.duration_since(at));
        println!(
            "hotkey: {hints} hints, cursor on monitor {}; engine done after {:.1} ms, \
             first frame to the compositor after {}",
            target.0,
            ms(done.duration_since(at)),
            frame.map_or("?".into(), |d| format!("{:.1} ms", ms(d)))
        );
        let Some(c) = a11y.last_composed() else {
            return;
        };
        println!(
            "  {} windows listed in {:.2} ms, composed in {:.2} ms; {} elements dropped as \
             covered, {} visible windows not walked yet",
            c.windows,
            ms(c.list_time),
            ms(c.compose_time),
            c.occluded,
            c.unwalked
        );
        let now = Timestamp::now();
        for (id, s) in &c.monitors {
            println!(
                "  monitor {}: {} elements, oldest walk {:.1} s ago, {}",
                id.0,
                s.elements.len(),
                now.duration_since(s.taken_at).as_secs_f64(),
                if s.complete { "complete" } else { "incomplete" }
            );
        }
    }

    fn record(apps: &mut BTreeMap<String, PerApp>, r: &WalkReport) {
        let a = apps.entry(format!("{} ({})", r.exe, r.class)).or_default();
        a.events += r.events;
        // Its window moved meanwhile: walked again once it stands still.
        if r.outcome == WalkOutcome::Moved {
            return;
        }
        if r.outcome != WalkOutcome::Ok {
            a.gave_up += 1;
            println!(
                "walk: {:?} after {:.0} ms for {} ({})",
                r.outcome,
                ms(r.duration),
                r.exe,
                r.class
            );
            return;
        }
        a.ms.push(ms(r.duration));
        a.clickable.push(r.clickable);
        if r.changed > 0 {
            a.changed += 1;
        }
    }

    fn summary(apps: &BTreeMap<String, PerApp>) {
        if apps.is_empty() {
            return;
        }
        println!("walks since the last summary:");
        println!(
            "  {:<52} {:>5} {:>7} {:>7} {:>9} {:>7} {:>6} {:>7}",
            "app (window class)",
            "walks",
            "p50 ms",
            "max ms",
            "clickable",
            "changed",
            "events",
            "gave up"
        );
        for (name, a) in apps {
            let mut times = a.ms.clone();
            times.sort_by(f64::total_cmp);
            let p50 = times.get(times.len() / 2).copied().unwrap_or(f64::NAN);
            let max = times.last().copied().unwrap_or(f64::NAN);
            let clickable = a.clickable.last().copied().unwrap_or(0);
            println!(
                "  {name:<52} {:>5} {p50:>7.0} {max:>7.0} {clickable:>9} {:>7} {:>6} {:>7}",
                a.ms.len(),
                a.changed,
                a.events,
                a.gave_up
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod live {
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant};

    use enigo::{Direction, Enigo, Key, Keyboard, Settings};
    use hootkey_a11y::AccessibilityProvider;
    use hootkey_a11y::geom::ScreenRect;
    use hootkey_a11y::mac::{
        Composed, Config as A11yConfig, DrillTargets, Freshness, MacA11y, WalkOutcome, WalkReport,
        What, drill_targets, menu_windows, process_cycles,
    };
    use hootkey_core::{DEFAULT_ALPHABET, GlobalPoint, MonitorId, Timestamp};
    use hootkey_engine::{Config, Engine, Outcome, Parts};
    use hootkey_gaze::NoGaze;
    use hootkey_input::mac::{MacInjector, MacKeyboard, MacLayout};
    use hootkey_input::{
        HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
        machid,
    };
    use hootkey_overlay::mac::{MacOverlay, monitors};
    use hootkey_overlay::{Presented, Style, label_texts};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};

    const SUMMARY_EVERY: Duration = Duration::from_secs(15);
    const MAX_SECONDS: u64 = 1800;

    /// Moves the cursor, never clicks.
    struct CursorOnly(MacInjector);

    impl InputInjector for CursorOnly {
        fn cursor(&self) -> Result<GlobalPoint, InputError> {
            self.0.cursor()
        }

        fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError> {
            self.0.move_to(to)
        }

        fn click(&mut self, _: MouseButton, _: u8) -> Result<(), InputError> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct PerApp {
        ms: Vec<f64>,
        messages: Vec<u64>,
        elements: Vec<usize>,
        clickable: usize,
        changed: u32,
        polls: u32,
        polls_changed: u32,
        notices: u32,
        gave_up: u32,
        truncated: u32,
    }

    /// Everything the run saw, for the end.
    #[derive(Default)]
    struct Totals {
        apps: BTreeMap<String, PerApp>,
        /// Per notification: walks it led to, and those that found a change.
        notices: BTreeMap<&'static str, (u32, u32)>,
        /// Per reason: walks, and those that found a change.
        reasons: BTreeMap<String, (u32, u32)>,
        fresh: Vec<Freshness>,
        /// Window walks stopped for a menu that opened.
        stopped: u32,
    }

    fn ms(d: Duration) -> f64 {
        d.as_secs_f64() * 1000.0
    }

    fn pct(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return f64::NAN;
        }
        let i = ((sorted.len() - 1) as f64 * p / 100.0).round() as usize;
        sorted[i.min(sorted.len() - 1)]
    }

    /// This process's CPU time, from `ps`.
    fn cpu_seconds() -> Option<f64> {
        let out = Command::new("/bin/ps")
            .args(["-o", "cputime=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        // [[dd-]hh:]mm:ss.ss
        let mut seconds = 0.0;
        for part in text.trim().split(':') {
            let part = part.rsplit('-').next()?;
            seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
        }
        Some(seconds)
    }

    fn quoted(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if c.is_control() => out.push(' '),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }

    struct Log(Option<BufWriter<File>>);

    impl Log {
        fn line(&mut self, json: &str) {
            if let Some(f) = &mut self.0 {
                let _ = writeln!(f, "{{\"at\":\"{}\",{json}}}", clock());
            }
        }

        fn walk(&mut self, r: &WalkReport) {
            if self.0.is_none() {
                return;
            }
            let notices = r
                .notices
                .iter()
                .map(|(n, c)| format!("{}:{c}", quoted(n)))
                .collect::<Vec<_>>()
                .join(",");
            self.line(&format!(
                "\"walk\":{},\"what\":\"{:?}\",\"subrole\":{},\"reason\":\"{:?}\",\
                 \"outcome\":\"{:?}\",\"ms\":{:.2},\"elements\":{},\"messages\":{},\
                 \"clickable\":{},\"changed\":{},\"truncated\":{},\"web_area\":{},\
                 \"woke\":{},\"found\":{},\"notices\":{{{notices}}}",
                quoted(&r.exe),
                r.what,
                r.subrole.as_deref().map_or("null".into(), quoted),
                r.reason,
                r.outcome,
                ms(r.duration),
                r.elements,
                r.messages,
                r.clickable,
                r.changed,
                r.truncated,
                r.web_area,
                r.woke.is_some(),
                r.found.map_or("null".into(), quoted),
            ));
        }
    }

    pub fn run() -> Result<(), String> {
        let args: Vec<String> = std::env::args().collect();
        // Started again as the Caps Lock guard of a hints run.
        if args.get(1).map(String::as_str) == Some(machid::GUARD_ARG) {
            if let Some(file) = args.get(2) {
                let _ = machid::guard(std::path::Path::new(file));
            }
            return Ok(());
        }
        let seconds: u64 = args
            .get(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(300)
            .clamp(1, MAX_SECONDS);
        let no_poll = args.get(2).is_some_and(|a| a == "quiet-nopoll");
        let quiet = no_poll || args.get(2).is_some_and(|a| a == "quiet");
        let drill = args.get(2).is_some_and(|a| a == "drill");
        if args.get(2).is_some_and(|a| a == "scan") {
            for (exe, items) in hootkey_a11y::mac::status_shapes() {
                println!("{exe}:");
                for item in items {
                    println!("  {item}");
                }
            }
            for (exe, kind, f) in drill_targets().status {
                if let Some(kind) = kind {
                    println!(
                        "drill would open {exe} {kind} at {},{} {}x{}",
                        f.left,
                        f.top,
                        f.right - f.left,
                        f.bottom - f.top
                    );
                }
            }
            menu_bar_lines();
            return Ok(());
        }
        let drill_app = args.get(4).map_or("Google Chrome", String::as_str);
        let mut log = Log(match args.get(3) {
            Some(path) => Some(BufWriter::new(
                File::create(path).map_err(|e| format!("{path}: {e}"))?,
            )),
            None => None,
        });
        // `LIVE_DEBUG` shows the provider's notices and how each menu was
        // found.
        let level = if std::env::var_os("LIVE_DEBUG").is_some() {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        };
        tracing_subscriber::fmt()
            .with_max_level(level)
            .with_writer(std::io::stderr)
            .init();

        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        // Since macOS 27.3, some apps only isn't enough (D-hht88).
        if !hootkey_input::mac::accessibility_trusted() {
            // May list this app under Accessibility, switched off, for you
            // to switch on.
            hootkey_input::mac::ask_for_accessibility();
            return Err(
                "this app may not control the whole Mac: allow it under Privacy & Security, \
                        Accessibility (System & App Protection Override since macOS 27.3)"
                    .into(),
            );
        }
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();

        let monitors = monitors(mtm);
        for m in &monitors {
            println!(
                "{} (id {}): {}x{} px at ({}, {}) points, {:.0}%",
                m.name,
                m.id.0,
                m.size_px.0,
                m.size_px.1,
                m.origin.x,
                m.origin.y,
                m.scale * 100.0
            );
        }

        let (walks_tx, walks_rx) = channel();
        let mut config = A11yConfig {
            walks: Some(walks_tx),
            ..A11yConfig::default()
        };
        if no_poll {
            config.poll_every = Duration::from_secs(MAX_SECONDS * 2);
            config.max_poll_gap = config.poll_every;
        }
        // For measuring what the listing costs.
        if let Some(ms) = std::env::var("LIVE_RELIST_MS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            config.relist_every = Duration::from_millis(ms);
            println!("listing every {ms} ms");
        }
        if let Some(ms) = std::env::var("LIVE_IDLE_AFTER_MS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            config.idle_after = Duration::from_millis(ms);
            println!("idle after {ms} ms without input");
        }
        // A busy thread's pace, before the provider's threads start, to
        // turn cycles into a share of a core.
        let busy_hz = if quiet { busy_hz() } else { None };
        if let Some(hz) = busy_hz {
            println!("a busy thread: {:.2} GHz", hz / 1e9);
        }
        let cpu_start = cpu_seconds();
        let started = Instant::now();
        let a11y = Arc::new(MacA11y::start(&monitors, config).map_err(|e| e.to_string())?);
        println!(
            "accessibility provider started in {:.1} ms",
            ms(started.elapsed())
        );
        let mut totals = Totals::default();
        if drill {
            let run = Drill {
                app: drill_app,
                monitors: &monitors,
                seconds,
            };
            drill_run(&a11y, &run, &walks_rx, &mut totals, &mut log)?;
        } else if quiet {
            quiet_run(
                &a11y,
                &walks_rx,
                Duration::from_secs(seconds),
                busy_hz,
                &mut totals,
                &mut log,
            );
        } else {
            hints_run(&a11y, monitors, &walks_rx, seconds, &mut totals, &mut log)?;
        }
        for r in walks_rx.try_iter() {
            record(&mut totals, &r, &mut log);
        }
        let cpu = cpu_seconds().zip(cpu_start).map(|(b, a)| b - a);
        end_summary(&totals, started.elapsed(), cpu);
        Ok(())
    }

    /// Rounds of the scan's menu bar walks at each depth.
    const MENU_BAR_ROUNDS: usize = 30;

    /// The scan's walks of the menu bar, with the status item bars to
    /// depth 1, as before D-076, and as the worker walks them now, taking
    /// turns: the time of each, and the hints per app with status items.
    fn menu_bar_lines() {
        let depths = [1, hootkey_a11y::mac::STATUS_DEPTH];
        for w in hootkey_a11y::mac::menu_bar_walks(&depths, MENU_BAR_ROUNDS) {
            let mut times: Vec<f64> = w.times.iter().map(|&t| ms(t)).collect();
            times.sort_by(f64::total_cmp);
            let gaps: Vec<String> = w
                .gaps
                .iter()
                .map(|g| format!("{:.1}%", g * 100.0))
                .collect();
            println!(
                "menu bar, status items to depth {}: {} walks, p50 {:.1} ms, p95 {:.1}, max {:.1}; \
                 {} elements, {} hints; gap per strip under rule D {}",
                w.depth,
                times.len(),
                pct(&times, 50.0),
                pct(&times, 95.0),
                times.last().copied().unwrap_or(0.0),
                w.elements,
                w.hints,
                gaps.join(", ")
            );
            for o in &w.owners {
                println!(
                    "  {}: {} status items, {} hints, {} on an item's frame",
                    o.exe, o.items, o.hints, o.on_items
                );
            }
        }
    }

    /// The provider alone: no tap, no overlay. A composition with each
    /// summary.
    fn quiet_run(
        a11y: &MacA11y,
        walks_rx: &Receiver<WalkReport>,
        length: Duration,
        busy_hz: Option<f64>,
        totals: &mut Totals,
        log: &mut Log,
    ) {
        println!("running quietly for {} s", length.as_secs());
        let end = Instant::now() + length;
        let mut since: BTreeMap<String, PerApp> = BTreeMap::new();
        let mut last_summary = Instant::now();
        let mut minute = Minute::new(busy_hz);
        while Instant::now() < end {
            match walks_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(r) => {
                    record(totals, &r, log);
                    add(&mut since, &r);
                    minute.walks += 1;
                    minute.messages += r.messages;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let still = CGEventSource::seconds_since_last_event_type(
                CGEventSourceStateID::CombinedSessionState,
                CGEventType(ANY_INPUT),
            );
            if still < minute.start.elapsed().as_secs_f64() {
                minute.input = true;
            }
            if last_summary.elapsed() >= SUMMARY_EVERY {
                composed_line(a11y);
                summary(&since);
                since.clear();
                last_summary = Instant::now();
            }
            if minute.start.elapsed() >= Duration::from_secs(60) {
                minute.end(log);
            }
        }
        summary(&since);
    }

    /// One minute of a quiet run: this process's cycles and CPU time, and
    /// the walks and their messages, to tell what walks cost from what the
    /// rest does.
    #[derive(Debug)]
    struct Minute {
        n: u32,
        start: Instant,
        busy_hz: Option<f64>,
        cycles: Option<(u64, u64)>,
        cpu: Option<f64>,
        walks: u32,
        messages: u64,
        /// Input came in the minute, so it doesn't count as idle (D-045).
        input: bool,
    }

    /// `kCGAnyInputEventType`.
    const ANY_INPUT: u32 = !0;

    impl Minute {
        fn new(busy_hz: Option<f64>) -> Self {
            Self {
                n: 1,
                start: Instant::now(),
                busy_hz,
                cycles: process_cycles(),
                cpu: cpu_seconds(),
                walks: 0,
                messages: 0,
                input: false,
            }
        }

        fn end(&mut self, log: &mut Log) {
            let cycles = process_cycles();
            let cpu = cpu_seconds();
            let took = self.start.elapsed().as_secs_f64();
            let ms = self.cpu.zip(cpu).map(|(a, b)| (b - a) * 1e3);
            let used = self
                .cycles
                .zip(cycles)
                .map(|((c0, i0), (c1, i1))| (c1.saturating_sub(c0), i1.saturating_sub(i0)));
            let share = used
                .zip(self.busy_hz)
                .map(|((c, _), hz)| 100.0 * c as f64 / hz / took);
            println!(
                "minute {}: {} of a core by cycles ({} M cycles, {} M instructions), {} ms of CPU time; {} walks, {} messages{}",
                self.n,
                share.map_or("?".into(), |s| format!("{s:.3}%")),
                used.map_or("?".into(), |(c, _)| format!("{:.1}", c as f64 / 1e6)),
                used.map_or("?".into(), |(_, i)| format!("{:.1}", i as f64 / 1e6)),
                ms.map_or("?".into(), |ms| format!("{ms:.0}")),
                self.walks,
                self.messages,
                if self.input { "; input" } else { "" }
            );
            let null = |v: Option<String>| v.unwrap_or_else(|| "null".into());
            log.line(&format!(
                "\"minute\":{},\"seconds\":{took:.1},\"core_pct\":{},\"cycles\":{},\
                 \"instructions\":{},\"cpu_ms\":{},\"walks\":{},\"messages\":{},\"input\":{}",
                self.n,
                null(share.map(|s| format!("{s:.4}"))),
                null(used.map(|(c, _)| c.to_string())),
                null(used.map(|(_, i)| i.to_string())),
                null(ms.map(|ms| format!("{ms:.0}"))),
                self.walks,
                self.messages,
                self.input
            ));
            *self = Self {
                n: self.n + 1,
                start: Instant::now(),
                busy_hz: self.busy_hz,
                cycles,
                cpu,
                walks: 0,
                messages: 0,
                input: false,
            };
        }
    }

    /// Cycles a second of this thread kept busy: the best of five 0.3 s
    /// tries, read from the process's counters before other threads run.
    fn busy_hz() -> Option<f64> {
        let mut best: Option<f64> = None;
        for _ in 0..5 {
            let (c0, _) = process_cycles()?;
            let t = Instant::now();
            let mut x = 0u64;
            while t.elapsed() < Duration::from_millis(300) {
                for i in 0..10_000u64 {
                    x = std::hint::black_box(x.wrapping_add(i));
                }
            }
            let (c1, _) = process_cycles()?;
            let hz = c1.saturating_sub(c0) as f64 / t.elapsed().as_secs_f64();
            best = Some(best.map_or(hz, |b: f64| b.max(hz)));
        }
        best
    }

    fn composed_line(a11y: &MacA11y) {
        let c = match a11y.compose_now() {
            Ok(c) => c,
            Err(why) => {
                println!("composed: nothing, {}", why.name());
                return;
            }
        };
        let counts: Vec<String> = c
            .monitors
            .iter()
            .map(|(id, s)| {
                let state = if s.complete { "" } else { ", incomplete" };
                format!("monitor {}: {}{state}", id.0, s.elements.len())
            })
            .collect();
        println!(
            "composed: {}; {} windows listed in {:.2} ms, composed in {:.2} ms, {} not walked \
             yet, menus {} of {} walked",
            counts.join("; "),
            c.windows,
            ms(c.list_time),
            ms(c.compose_time),
            c.unwalked,
            c.menus_walked,
            c.menus
        );
    }

    fn hints_run(
        a11y: &Arc<MacA11y>,
        monitors: Vec<hootkey_core::Monitor>,
        walks_rx: &Receiver<WalkReport>,
        seconds: u64,
        totals: &mut Totals,
        log: &mut Log,
    ) -> Result<(), String> {
        watchdog(seconds)?;
        let mut keyboard = MacKeyboard::new().map_err(|e| format!("keyboard: {e}"))?;
        // Caps Lock is F18 while the tap runs: its guard puts it back if the
        // watchdog kills this process. Its file goes in Hootkey's folder,
        // where the next run of the app or an example puts back what a guard
        // couldn't, and what earlier runs left is put back first.
        let (restore, done) = machid::run_file_after_leftovers()?;
        for what in done {
            eprintln!("a remap of Caps Lock was left over: {what}");
        }
        let guard =
            machid::Guard::spawn(&restore).map_err(|e| format!("the Caps Lock guard: {e}"))?;
        keyboard.set_restore_file(restore);
        let (keys_tx, keys_rx) = channel();
        keyboard
            .start(Hotkey::DEFAULT, keys_tx)
            .map_err(|e| format!("the tap: {e}"))?;
        let layout =
            MacLayout::new(keyboard.last_keyboard()).map_err(|e| format!("layout: {e}"))?;
        let glyphs: Vec<char> = DEFAULT_ALPHABET
            .iter()
            .map(|&k| {
                layout
                    .label(k)
                    .and_then(|c| c.to_uppercase().next())
                    .unwrap_or('?')
            })
            .collect();
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let (presented_tx, presented_rx) = channel::<Presented>();
        let mut overlay = MacOverlay::new(mtm, Style::default(), Some(presented_tx));
        overlay.set_warm_up(label_texts(&glyphs, 3));
        let injector = MacInjector::new().map_err(|e| format!("mouse input: {e}"))?;

        let parts = Parts {
            a11y: a11y.clone(),
            injector: CursorOnly(injector),
            overlay,
            keyboard,
            gaze: NoGaze,
            layout,
        };
        let mut engine =
            Engine::new(Config::default(), monitors, parts).map_err(|e| e.to_string())?;
        while presented_rx
            .recv_timeout(Duration::from_millis(500))
            .is_ok()
        {}
        println!(
            "running for {seconds} s. Caps Lock shows hints; typing a label moves the cursor \
             there without clicking; Esc cancels."
        );

        // SAFETY: a constant of Core Foundation's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        let (fresh_tx, fresh_rx) = channel::<Option<Freshness>>();
        let end = Instant::now() + Duration::from_secs(seconds);
        let mut since: BTreeMap<String, PerApp> = BTreeMap::new();
        let mut last_summary = Instant::now();
        while Instant::now() < end {
            match keys_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(event) => {
                    let at = match event {
                        HookEvent::Hotkey { at } => at,
                        HookEvent::Key(k) => k.at,
                        HookEvent::Mouse { at } => at,
                    };
                    while presented_rx.try_recv().is_ok() {}
                    let outcome = engine.handle(event);
                    let done = Timestamp::now();
                    match outcome {
                        Ok(Outcome::Shown { hints, target }) => {
                            invoke_line(a11y, hints, target, at, done, &presented_rx, log);
                            check_fresh(a11y, &fresh_tx);
                        }
                        Ok(Outcome::Clicked { at, action, .. }) => {
                            println!(
                                "  {action:?}: moved the cursor to ({:.0}, {:.0}); no click",
                                at.x, at.y
                            );
                        }
                        Ok(Outcome::Narrowed { remaining }) => println!("  {remaining} left"),
                        Ok(Outcome::NoMatch) => println!("  no label goes on like that"),
                        Ok(Outcome::Cancelled) => println!("  cancelled"),
                        Ok(Outcome::Mouse) => println!("  the mouse took the hints down"),
                        Ok(Outcome::Stale { .. }) => {
                            println!("  another window is under that label now; nothing done");
                        }
                        Ok(Outcome::NothingToHint) => println!("hotkey: nothing to hint"),
                        Ok(Outcome::Ignored) => {}
                        Err(e) => println!("engine: {e}"),
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            // AppKit's turn.
            CFRunLoop::run_in_mode(mode, 0.0, false);
            for f in fresh_rx.try_iter().flatten() {
                fresh_line(&f, log);
                totals.fresh.push(f);
            }
            for r in walks_rx.try_iter() {
                record(totals, &r, log);
                add(&mut since, &r);
            }
            if last_summary.elapsed() >= SUMMARY_EVERY {
                summary(&since);
                since.clear();
                last_summary = Instant::now();
            }
        }
        summary(&since);
        drop(engine);
        guard.end();
        Ok(())
    }

    /// If this process still runs 5 s after its time, it is killed, and its
    /// tap goes with it.
    fn watchdog(seconds: u64) -> Result<(), String> {
        let watchdog = format!(
            "sleep {}; kill -9 {} 2>/dev/null",
            seconds + 5,
            std::process::id()
        );
        Command::new("/bin/sh")
            .args(["-c", &watchdog])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|e| format!("no watchdog: {e}"))
    }

    /// The apps whose status items the drill clicks: the system's. Another
    /// app's may do something when clicked.
    const DRILL_STATUS_OWNERS: [&str; 2] = ["MenuBarAgent", "ControlCenter"];
    /// The drill watches each open this long at least, for when its menu
    /// shows and is walked.
    const DRILL_WATCH: Duration = Duration::from_millis(700);
    /// The drill waits this long after bringing its app to the front.
    const DRILL_WAIT: Duration = Duration::from_secs(3);

    /// What the drill drills, and for how long at most.
    #[derive(Debug)]
    struct Drill<'a> {
        app: &'a str,
        monitors: &'a [hootkey_core::Monitor],
        seconds: u64,
    }
    /// How long after a menu opens the drill asks for hints.
    const DRILL_DELAYS_MS: [u64; 5] = [0, 100, 250, 500, 1500];
    /// The front app's menu titles the drill opens, by place: its own menu
    /// up to the sixth...
    const DRILL_TITLES: std::ops::RangeInclusive<usize> = 1..=6;
    /// ...and those it slides on from to the next.
    const DRILL_SLIDES: std::ops::RangeInclusive<usize> = 3..=5;

    /// One way the drill opens a menu.
    #[derive(Clone, Copy, Debug)]
    enum Open {
        /// Clicks the nth menu title.
        Title(usize),
        /// Clicks the nth title, then slides along the menu bar to the next.
        Slide(usize),
        /// Clicks the nth of the status items the drill opens.
        Status(usize),
        /// Right-clicks the front window's centre.
        Context,
    }

    /// What one press of the drill found.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Found {
        /// No menu showed yet.
        Nothing,
        /// A menu showed that had no walk: no hints for it.
        Missed,
        /// Its hints, as a fresh walk finds them.
        Hinted,
        /// Its hints, but this many differ from a fresh walk.
        Stale(usize),
    }

    impl Found {
        fn of(c: Option<&Composed>, checks: &[Freshness]) -> Self {
            let Some(c) = c else {
                return Self::Nothing;
            };
            if c.menus == 0 {
                Self::Nothing
            } else if c.menus_walked < c.menus {
                Self::Missed
            } else {
                match checks.iter().map(|f| f.differ).sum() {
                    0 => Self::Hinted,
                    n => Self::Stale(n),
                }
            }
        }

        fn cell(self) -> String {
            match self {
                Self::Nothing => "-".into(),
                Self::Missed => "MISS".into(),
                Self::Hinted => "ok".into(),
                Self::Stale(n) => format!("{n} off"),
            }
        }
    }

    /// Takes walk reports until `until`.
    fn pump(walks_rx: &Receiver<WalkReport>, totals: &mut Totals, log: &mut Log, until: Instant) {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            match walks_rx.recv_timeout(left.min(Duration::from_millis(5))) {
                Ok(r) => record(totals, &r, log),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// When one open's menu showed, and when a menu was first walked after.
    #[derive(Debug, Default)]
    struct Seen {
        /// The menus' windows just before the click or slide.
        before: Vec<(u32, ScreenRect)>,
        opened: Option<Instant>,
        shown: Option<Instant>,
        walked: Option<Instant>,
    }

    impl Seen {
        /// From the click to the menu showing, and from that to its walk.
        fn times(&self) -> (Option<Duration>, Option<Duration>) {
            let since = |a: Option<Instant>, b: Option<Instant>| Some(b?.duration_since(a?));
            (
                since(self.opened, self.shown),
                since(self.shown, self.walked),
            )
        }
    }

    /// [`pump`], and notes in `seen` when a menu window that wasn't there
    /// before shows (listing every 5 ms until it does) and when a menu is
    /// first walked after.
    fn watch(
        walks_rx: &Receiver<WalkReport>,
        totals: &mut Totals,
        log: &mut Log,
        until: Instant,
        seen: &mut Seen,
    ) {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            if seen.shown.is_none() && menu_windows().iter().any(|w| !seen.before.contains(w)) {
                seen.shown = Some(Instant::now());
            }
            match walks_rx.recv_timeout(left.min(Duration::from_millis(5))) {
                Ok(r) => {
                    if seen.shown.is_some()
                        && seen.walked.is_none()
                        && r.what == What::Menu
                        && r.outcome == WalkOutcome::Ok
                    {
                        seen.walked = Some(Instant::now());
                    }
                    record(totals, &r, log);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn centre(r: &ScreenRect) -> GlobalPoint {
        let (x, y) = r.center();
        GlobalPoint::new(f64::from(x), f64::from(y))
    }

    /// The menus of the front app, Control Center's and a right-click's,
    /// opened with real clicks; hints asked for as the hotkey does, at
    /// `DRILL_DELAYS_MS` after each opens.
    fn drill_run(
        a11y: &Arc<MacA11y>,
        drill: &Drill,
        walks_rx: &Receiver<WalkReport>,
        totals: &mut Totals,
        log: &mut Log,
    ) -> Result<(), String> {
        watchdog(drill.seconds)?;
        let mut mouse = MacInjector::new().map_err(|e| format!("mouse input: {e}"))?;
        let mut keys = Enigo::new(&Settings {
            open_prompt_to_get_permissions: false,
            ..Settings::default()
        })
        .map_err(|e| format!("keys: {e}"))?;
        // The app to drill in front, and the first walks of every window.
        let shown = Command::new("/usr/bin/open")
            .args(["-a", drill.app])
            .status()
            .map_err(|e| format!("open {}: {e}", drill.app))?;
        if !shown.success() {
            return Err(format!("couldn't bring {} to the front", drill.app));
        }
        pump(walks_rx, totals, log, Instant::now() + DRILL_WAIT);
        let targets = drill_targets();
        println!(
            "drill: the app in front is {}",
            hootkey_a11y::mac::front_exe().unwrap_or_else(|| "none".into())
        );
        let status: Vec<(&str, ScreenRect)> = targets
            .status
            .iter()
            .filter(|(exe, _, _)| DRILL_STATUS_OWNERS.contains(&&**exe))
            .filter_map(|(_, kind, f)| Some((kind.as_ref().copied()?, *f)))
            .filter(|(_, f)| !f.is_empty())
            .collect();
        let mut owners: BTreeMap<&str, (usize, Vec<&str>)> = BTreeMap::new();
        for (exe, kind, _) in &targets.status {
            let o = owners.entry(exe).or_default();
            o.0 += 1;
            o.1.extend(kind.as_ref().copied());
        }
        println!(
            "drill: {} menu titles; status items: {}; {} opened; {}",
            targets.titles.len(),
            owners
                .iter()
                .map(|(exe, (n, ids))| format!("{exe} {n} ({})", ids.join(" ")))
                .collect::<Vec<_>>()
                .join(", "),
            status.len(),
            if targets.front.is_some() {
                "a front window"
            } else {
                "no front window"
            }
        );
        let mut cases: Vec<Open> = DRILL_TITLES
            .filter(|&i| i < targets.titles.len())
            .map(Open::Title)
            .collect();
        cases.extend(
            DRILL_SLIDES
                .filter(|&i| i + 1 < targets.titles.len())
                .map(Open::Slide),
        );
        if targets.front.is_some() {
            cases.push(Open::Context);
        }
        cases.extend((0..status.len()).map(Open::Status));

        let mut results: Vec<(String, u64, Found)> = Vec::new();
        let mut times: Vec<(String, Seen)> = Vec::new();
        for &case in &cases {
            let name = match case {
                Open::Title(i) => format!("title {i}"),
                Open::Slide(i) => format!("slide {i} to {}", i + 1),
                Open::Status(j) => format!("status {}", status.get(j).map_or("?", |s| s.0)),
                Open::Context => "right-click".into(),
            };
            for delay in DRILL_DELAYS_MS {
                let mut seen = open(case, &targets, &status, &mut mouse, walks_rx, totals, log)?;
                let opened_at = clock();
                let opened = seen.opened.unwrap_or_else(Instant::now);
                watch(
                    walks_rx,
                    totals,
                    log,
                    opened + Duration::from_millis(delay),
                    &mut seen,
                );
                let asked_at = clock();
                let at = Timestamp::now();
                let deadline = at.saturating_add(Config::default().snapshot_budget);
                for m in drill.monitors {
                    let _ = a11y.snapshot(m.id, deadline);
                }
                let composed = a11y.last_composed();
                let checks = a11y.check_menus();
                let found = Found::of(composed.as_deref(), &checks);
                let (stored, fresh, differ) = checks.iter().fold((0, 0, 0), |(s, f, d), c| {
                    (s + c.stored, f + c.fresh, d + c.differ)
                });
                let (menus, walked) = composed
                    .as_deref()
                    .map_or((0, 0), |c| (c.menus, c.menus_walked));
                println!(
                    "  {name} at {delay} ms: {}; menus {walked} of {menus} walked,                      {stored} hints against {fresh} fresh, {differ} differ",
                    found.cell()
                );
                log.line(&format!(
                    "\"drill\":{},\"delay_ms\":{delay},\"opened\":\"{opened_at}\",\
                     \"asked\":\"{asked_at}\",\"menus\":{menus},\"walked\":{walked},\
                     \"stored\":{stored},\"fresh\":{fresh},\"differ\":{differ}",
                    quoted(&name)
                ));
                results.push((name.clone(), delay, found));
                // Long enough for a slow menu to show and be walked.
                watch(
                    walks_rx,
                    totals,
                    log,
                    opened + DRILL_WATCH.max(Duration::from_millis(delay)),
                    &mut seen,
                );
                let (shown, walked) = seen.times();
                let ms = |d: Option<Duration>| {
                    d.map_or("null".into(), |d| format!("{:.1}", d.as_secs_f64() * 1e3))
                };
                log.line(&format!(
                    "\"drill_times\":{},\"delay_ms\":{delay},\"shown_ms\":{},\"walk_ms\":{}",
                    quoted(&name),
                    ms(shown),
                    ms(walked)
                ));
                times.push((name.clone(), seen));
                keys.key(Key::Escape, Direction::Click)
                    .map_err(|e| format!("Esc: {e}"))?;
                pump(
                    walks_rx,
                    totals,
                    log,
                    Instant::now() + Duration::from_millis(500),
                );
            }
        }
        drill_table(&results);
        times_table(&times);
        Ok(())
    }

    /// Opens a menu the drill's way: when it was opened, and the menus'
    /// windows just before.
    fn open(
        case: Open,
        targets: &DrillTargets,
        status: &[(&str, ScreenRect)],
        mouse: &mut MacInjector,
        walks_rx: &Receiver<WalkReport>,
        totals: &mut Totals,
        log: &mut Log,
    ) -> Result<Seen, String> {
        let gone = || format!("{case:?} isn't there");
        let (at, button) = match case {
            Open::Title(i) | Open::Slide(i) => {
                (targets.titles.get(i).ok_or_else(gone)?, MouseButton::Left)
            }
            Open::Status(j) => (&status.get(j).ok_or_else(gone)?.1, MouseButton::Left),
            Open::Context => (targets.front.as_ref().ok_or_else(gone)?, MouseButton::Right),
        };
        let input = |e: InputError| format!("mouse input: {e}");
        mouse.move_to(centre(at)).map_err(input)?;
        pump(
            walks_rx,
            totals,
            log,
            Instant::now() + Duration::from_millis(30),
        );
        let mut before = menu_windows();
        mouse.click(button, 1).map_err(input)?;
        if let Open::Slide(i) = case {
            let next = targets.titles.get(i + 1).ok_or_else(gone)?;
            pump(
                walks_rx,
                totals,
                log,
                Instant::now() + Duration::from_millis(800),
            );
            before = menu_windows();
            mouse.move_to(centre(next)).map_err(input)?;
        }
        Ok(Seen {
            before,
            opened: Some(Instant::now()),
            ..Seen::default()
        })
    }

    /// Each case against each delay, and how many of each delay's presses
    /// found their menu's hints.
    fn drill_table(results: &[(String, u64, Found)]) {
        println!(
            "== the drill: what each press found (- no menu yet, MISS no hints, n off: hints that differ from a fresh walk)"
        );
        print!("  {:<20}", "case");
        for d in DRILL_DELAYS_MS {
            print!("{:>9}", format!("{d} ms"));
        }
        println!();
        let mut names: Vec<&str> = Vec::new();
        for (name, _, _) in results {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        for name in &names {
            print!("  {name:<20}");
            for d in DRILL_DELAYS_MS {
                let cell = results
                    .iter()
                    .find(|(n, delay, _)| n == name && *delay == d)
                    .map_or(String::new(), |(_, _, f)| f.cell());
                print!("{cell:>9}");
            }
            println!();
        }
        print!("  {:<20}", "hinted / shown");
        for d in DRILL_DELAYS_MS {
            let at: Vec<Found> = results
                .iter()
                .filter(|(_, delay, _)| *delay == d)
                .map(|(_, _, f)| *f)
                .collect();
            let shown = at.iter().filter(|f| **f != Found::Nothing).count();
            let hinted = at.iter().filter(|f| **f == Found::Hinted).count();
            print!("{:>9}", format!("{hinted}/{shown}"));
        }
        println!();
    }

    /// Per case, how long its menu took to show after the click (or the
    /// slide), and its walk after that: the least, median and most over the
    /// case's opens.
    fn times_table(times: &[(String, Seen)]) {
        println!(
            "== how long menus took: to show after the click, and to be walked after showing (least / median / most, ms)"
        );
        println!("  {:<20}{:>20}{:>20}", "case", "shown", "walked");
        let mut names: Vec<&str> = Vec::new();
        for (name, _) in times {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        let spread = |mut v: Vec<Duration>| {
            v.sort();
            match (v.first(), v.get(v.len() / 2), v.last()) {
                (Some(a), Some(m), Some(z)) => format!(
                    "{:.0} / {:.0} / {:.0}",
                    a.as_secs_f64() * 1e3,
                    m.as_secs_f64() * 1e3,
                    z.as_secs_f64() * 1e3
                ),
                _ => "-".into(),
            }
        };
        let mut all = Vec::new();
        for name in names {
            let (shown, walked): (Vec<_>, Vec<_>) = times
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, s)| s.times())
                .unzip();
            let walked: Vec<Duration> = walked.into_iter().flatten().collect();
            all.extend(walked.iter().copied());
            println!(
                "  {name:<20}{:>20}{:>20}",
                spread(shown.into_iter().flatten().collect()),
                spread(walked)
            );
        }
        println!("  {:<20}{:>20}{:>20}", "all", "", spread(all));
    }

    /// Walks the front window once more, on a thread of its own, after the
    /// hints are up.
    fn check_fresh(a11y: &Arc<MacA11y>, tx: &Sender<Option<Freshness>>) {
        let a11y = a11y.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(a11y.check_front());
        });
    }

    fn fresh_line(f: &Freshness, log: &mut Log) {
        let age = f
            .age
            .map_or("none".into(), |a| format!("{:.1} s old", a.as_secs_f64()));
        println!(
            "  fresh walk of {} ({:.0} ms): {} of its {} hints differ from {} in the snapshot, \
             {age}",
            f.exe,
            ms(f.walk_time),
            f.differ,
            f.fresh,
            f.stored
        );
        log.line(&format!(
            "\"fresh\":{},\"age_s\":{},\"stored\":{},\"found\":{},\"differ\":{},\"ms\":{:.1}",
            quoted(&f.exe),
            f.age
                .map_or("null".into(), |a| format!("{:.2}", a.as_secs_f64())),
            f.stored,
            f.fresh,
            f.differ,
            ms(f.walk_time)
        ));
    }

    fn invoke_line(
        a11y: &MacA11y,
        hints: usize,
        target: MonitorId,
        at: Timestamp,
        done: Timestamp,
        presented: &Receiver<Presented>,
        log: &mut Log,
    ) {
        let frame = presented
            .recv_timeout(Duration::from_millis(500))
            .ok()
            .filter(|p| p.drawn)
            .map(|p| p.at.duration_since(at));
        println!(
            "hotkey: {hints} hints, cursor on monitor {}; engine done after {:.1} ms, \
             handed to the window server after {}",
            target.0,
            ms(done.duration_since(at)),
            frame.map_or("?".into(), |d| format!("{:.1} ms", ms(d)))
        );
        let Some(c) = a11y.last_composed() else {
            return;
        };
        println!(
            "  {} windows listed in {:.2} ms, composed in {:.2} ms; {} showing windows not \
             walked yet; menus {} of {} walked",
            c.windows,
            ms(c.list_time),
            ms(c.compose_time),
            c.unwalked,
            c.menus_walked,
            c.menus
        );
        let now = Timestamp::now();
        for (id, s) in &c.monitors {
            println!(
                "  monitor {}: {} elements, oldest walk {:.1} s ago, {}",
                id.0,
                s.elements.len(),
                now.duration_since(s.taken_at).as_secs_f64(),
                if s.complete { "complete" } else { "incomplete" }
            );
        }
        log.line(&format!(
            "\"invoke\":{hints},\"engine_ms\":{:.2},\"handed_ms\":{},\"windows\":{},\
             \"unwalked\":{},\"menus\":{},\"menus_walked\":{}",
            ms(done.duration_since(at)),
            frame.map_or("null".into(), |d| format!("{:.2}", ms(d))),
            c.windows,
            c.unwalked,
            c.menus,
            c.menus_walked
        ));
    }

    /// The time of day in UTC, as the log's lines have it.
    fn clock() -> String {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            % 86_400_000;
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    }

    fn key(r: &WalkReport) -> String {
        format!("{} ({:?})", r.exe, r.what)
    }

    fn add(apps: &mut BTreeMap<String, PerApp>, r: &WalkReport) {
        let a = apps.entry(key(r)).or_default();
        a.notices += r.notices.iter().map(|(_, n)| n).sum::<u32>();
        let poll = r.reason == hootkey_a11y::schedule::Reason::Poll;
        a.polls += u32::from(poll);
        // Either is walked again soon.
        if matches!(r.outcome, WalkOutcome::Interrupted | WalkOutcome::Moved) {
            return;
        }
        if r.outcome != WalkOutcome::Ok {
            a.gave_up += 1;
            return;
        }
        a.ms.push(ms(r.duration));
        a.messages.push(r.messages);
        a.elements.push(r.elements);
        a.clickable = r.clickable;
        a.truncated += u32::from(r.truncated);
        if r.changed > 0 {
            a.changed += 1;
            a.polls_changed += u32::from(poll);
        }
    }

    fn record(totals: &mut Totals, r: &WalkReport, log: &mut Log) {
        log.walk(r);
        totals.stopped += u32::from(r.outcome == WalkOutcome::Interrupted);
        add(&mut totals.apps, r);
        let changed = u32::from(r.outcome == WalkOutcome::Ok && r.changed > 0);
        for (name, _) in &r.notices {
            let e = totals.notices.entry(name).or_default();
            e.0 += 1;
            e.1 += changed;
        }
        let e = totals.reasons.entry(format!("{:?}", r.reason)).or_default();
        e.0 += 1;
        e.1 += changed;
        if !matches!(r.outcome, WalkOutcome::Ok | WalkOutcome::Moved) {
            println!(
                "walk: {:?} after {:.0} ms for {} ({:?})",
                r.outcome,
                ms(r.duration),
                r.exe,
                r.what
            );
        }
        if let Some(w) = r.woke {
            println!(
                "switched {}'s tree on ({}, status {})",
                r.exe,
                if w.enhanced {
                    "AXEnhancedUserInterface"
                } else {
                    "AXManualAccessibility"
                },
                w.status
            );
        }
    }

    fn summary(apps: &BTreeMap<String, PerApp>) {
        if apps.is_empty() {
            return;
        }
        println!("walks since the last summary:");
        table(apps);
    }

    fn table(apps: &BTreeMap<String, PerApp>) {
        println!(
            "  {:<40} {:>5} {:>7} {:>7} {:>7} {:>6} {:>6} {:>9} {:>7} {:>9} {:>7} {:>7}",
            "app (what)",
            "walks",
            "p50 ms",
            "p95 ms",
            "max ms",
            "elems",
            "msgs",
            "clickable",
            "changed",
            "polls/chg",
            "notices",
            "gave up"
        );
        for (name, a) in apps {
            let mut times = a.ms.clone();
            times.sort_by(f64::total_cmp);
            let mut messages = a.messages.clone();
            messages.sort_unstable();
            let mut elements = a.elements.clone();
            elements.sort_unstable();
            let mid = |v: &[u64]| v.get(v.len() / 2).copied().unwrap_or(0);
            println!(
                "  {name:<40} {:>5} {:>7.0} {:>7.0} {:>7.0} {:>6} {:>6} {:>9} {:>7} {:>9} {:>7} {:>7}{}",
                a.ms.len(),
                pct(&times, 50.0),
                pct(&times, 95.0),
                times.last().copied().unwrap_or(f64::NAN),
                elements.get(elements.len() / 2).copied().unwrap_or(0),
                mid(&messages),
                a.clickable,
                a.changed,
                format!("{}/{}", a.polls, a.polls_changed),
                a.notices,
                a.gave_up,
                if a.truncated > 0 {
                    format!(" ({} cut short)", a.truncated)
                } else {
                    String::new()
                }
            );
        }
    }

    fn end_summary(totals: &Totals, length: Duration, cpu: Option<f64>) {
        println!("\n== the whole run, {:.0} s", length.as_secs_f64());
        table(&totals.apps);
        println!("walks by reason (walks, found a change):");
        for (reason, (n, c)) in &totals.reasons {
            println!("  {reason:<10} {n:>6} {c:>6}");
        }
        println!("walks each notification led to (walks, found a change):");
        for (name, (n, c)) in &totals.notices {
            println!("  {name:<28} {n:>6} {c:>6}");
        }
        if !totals.fresh.is_empty() {
            let differ: Vec<usize> = totals.fresh.iter().map(|f| f.differ).collect();
            let stale = differ.iter().filter(|&&d| d > 0).count();
            println!(
                "fresh walks after invokes: {}, {stale} with hints that differed",
                totals.fresh.len()
            );
        }
        println!("window walks stopped for a menu: {}", totals.stopped);
        if let Some(cpu) = cpu {
            println!(
                "this process: {cpu:.2} s of CPU, {:.3}% of a core",
                cpu / length.as_secs_f64() * 100.0
            );
        }
    }
}
