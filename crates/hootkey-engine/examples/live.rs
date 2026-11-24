// SPDX-License-Identifier: GPL-3.0-or-later
//! A manual test of M1 step 5: hints from the real UI Automation provider.
//!
//!   live [seconds] [quiet]   (default 300)
//!
//! Runs the engine with the real accessibility provider, overlay, keyboard
//! hook and layout. Press Caps Lock: hints appear on the clickable elements
//! of every window you can see. Type a label and the mouse cursor moves to
//! that element's click point; nothing is clicked. Esc, or Caps Lock again,
//! cancels.
//!
//! `quiet` runs only the provider: no hook, no overlay, no input. It
//! composes every 2 s, as an invoke would, and prints the counts.
//!
//! It prints each invoke's timings and counts, and every 15 s a summary of
//! the background walks per app. Only executable names, window classes,
//! counts and times: never titles, element names or text.

#![allow(unsafe_code, reason = "Win32 calls: the cursor and DPI awareness")]

#[cfg(not(windows))]
fn main() {
    eprintln!("this example needs Windows");
}

#[cfg(windows)]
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
    use hootkey_input::win::{WinKeyboard, WinLayout};
    use hootkey_input::{
        HookEvent, Hotkey, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
    };
    use hootkey_overlay::win::{Style, WinOverlay, monitors};
    use hootkey_overlay::{Presented, label_texts};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

    const SUMMARY_EVERY: Duration = Duration::from_secs(15);

    /// Moves the cursor, never clicks.
    struct CursorOnly;

    impl InputInjector for CursorOnly {
        fn cursor(&self) -> Result<GlobalPoint, InputError> {
            let mut p = POINT::default();
            // SAFETY: a valid out-pointer.
            unsafe { GetCursorPos(&mut p) }.map_err(|e| InputError::Os(e.to_string()))?;
            Ok(GlobalPoint::new(f64::from(p.x), f64::from(p.y)))
        }

        fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError> {
            // SAFETY: plain call.
            unsafe { SetCursorPos(to.x.round() as i32, to.y.round() as i32) }
                .map_err(|e| InputError::Os(e.to_string()))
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
        // SAFETY: plain call before any window or UIA object exists.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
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

        let parts = Parts {
            a11y: a11y.clone(),
            injector: CursorOnly,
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
                    };
                    while presented_rx.try_recv().is_ok() {}
                    let outcome = engine.handle(event);
                    let done = Timestamp::now();
                    match outcome {
                        Ok(Outcome::Shown { hints, target }) => {
                            invoke_line(&a11y, hints, target, at, done, &presented_rx);
                        }
                        Ok(Outcome::Clicked { at, action }) => {
                            println!(
                                "  {action:?}: moved the cursor to ({:.0}, {:.0}); no click",
                                at.x, at.y
                            );
                        }
                        Ok(Outcome::Narrowed { remaining }) => println!("  {remaining} left"),
                        Ok(Outcome::NoMatch) => println!("  no label goes on like that"),
                        Ok(Outcome::Cancelled) => println!("  cancelled"),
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
            let c = a11y.compose_now();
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
