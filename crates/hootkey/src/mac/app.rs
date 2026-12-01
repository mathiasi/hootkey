// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac app so far (M3 step 6): AppKit's run loop with the menu bar item
//! and the Accessibility window, the overlay's empty panels, made again when
//! the displays change, one Hootkey at a time, its config, logs and run
//! record, and a normal quit from the menu, `hootkey quit` or Ctrl+C. The
//! hotkey and the hints come with the engine, after M2 step 8.
//!
//! Everything here runs on the main thread. Menu commands, signals and the
//! once-a-second check reach the app through the main dispatch queue.

use std::cell::RefCell;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchTime};
use hootkey_core::Monitor;
use hootkey_input::mac::{accessibility_trusted, secure_input};
use hootkey_overlay::mac::{MacOverlay, monitors};
use hootkey_overlay::{OverlayRenderer, Style};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
};
use objc2_foundation::NSPoint;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;

use super::access::AccessWindow;
use super::displays::{self, SETTLE, Settle, Watch};
use super::menu::{Command, MenuBar, State};
use super::{signals, timer};
use crate::config::{self, HintStyle, Settings};
use crate::exits::{self, RunFile};
use crate::instance;
use crate::paths::Paths;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` with the app, on the main thread. False if there is none, or it
/// is in use already.
fn with_app(f: impl FnOnce(&mut App)) -> bool {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut app) => app.as_mut().map(f).is_some(),
        Err(_) => false,
    })
}

#[derive(Debug)]
struct App {
    mtm: MainThreadMarker,
    paths: Paths,
    settings: Settings,
    /// Made once the run loop runs, as tray-icon asks.
    menu: Option<MenuBar>,
    access: AccessWindow,
    /// One panel per display, always up and empty until the engine shows
    /// hints in them (D-031).
    overlay: MacOverlay,
    overlay_style: Style,
    /// The displays the panels were made for.
    monitors: Vec<Monitor>,
    settle: Settle,
    _displays: Watch,
    state: State,
    ticks: u64,
    run_file: Option<RunFile>,
    /// Why the app is quitting, for the log and the run file.
    quit_why: &'static str,
}

impl App {
    fn start(&mut self) {
        let commands = |c: Command| {
            // Out of AppKit's menu handling first.
            DispatchQueue::main().exec_async(move || {
                with_app(|app| app.command(c));
            });
        };
        match MenuBar::new(commands, self.state) {
            Ok(menu) => self.menu = Some(menu),
            Err(e) => {
                tracing::error!("couldn't create the menu bar item: {e}");
                self.quit("couldn't create the menu bar item");
                return;
            }
        }
        self.prepare_panels();
        if !self.state.trusted {
            self.access.show(self.mtm);
        }
    }

    /// Makes the overlay's panels for `self.monitors`.
    fn prepare_panels(&mut self) {
        match self.overlay.prepare(&self.monitors) {
            Ok(()) => {
                tracing::info!(displays = self.monitors.len(), "panels ready");
                for m in &self.monitors {
                    tracing::info!(
                        id = m.id.0,
                        width = m.size_px.0,
                        height = m.size_px.1,
                        scale = m.scale,
                        x = m.origin.x,
                        y = m.origin.y,
                        "display"
                    );
                }
            }
            Err(e) => tracing::warn!("couldn't make the panels: {e}"),
        }
    }

    /// A screen change came: act once a burst of them has settled.
    fn screens_changed(&mut self) {
        let n = self.settle.change();
        let when = DispatchTime::NOW.time(i64::try_from(SETTLE.as_nanos()).unwrap_or(i64::MAX));
        let _ = DispatchQueue::main().after(when, move || {
            with_app(|app| {
                if app.settle.is_latest(n) {
                    app.displays_changed();
                }
            });
        });
    }

    fn displays_changed(&mut self) {
        let now = monitors(self.mtm);
        if !displays::differ(&self.monitors, &now) {
            tracing::info!("the screens changed, but the displays are the same");
            return;
        }
        tracing::info!(displays = now.len(), "the displays changed");
        self.monitors = now;
        self.prepare_panels();
    }

    /// The overlay again with the config's style, if that changed.
    fn restyle(&mut self) {
        let style = style(&self.settings.style);
        if style == self.overlay_style {
            return;
        }
        let _ = self.overlay.prepare(&[]);
        self.overlay = MacOverlay::new(self.mtm, style, None);
        self.overlay_style = style;
        tracing::info!("the hint style changed");
        self.prepare_panels();
    }

    /// Once a second: Accessibility and secure input, as M3.md says, and
    /// once a minute the run record.
    fn tick(&mut self) {
        let now = State {
            trusted: accessibility_trusted(),
            secure_input: secure_input(),
            ..self.state
        };
        if now.trusted != self.state.trusted {
            tracing::info!(on = now.trusted, "Accessibility");
            if now.trusted {
                self.access.hide();
            }
        }
        if now.secure_input != self.state.secure_input {
            tracing::info!(on = now.secure_input, "secure input");
        }
        self.set_state(now);
        self.ticks += 1;
        if self.ticks.is_multiple_of(60)
            && let Some(run) = &mut self.run_file
        {
            let _ = run.alive(exits::unix_ms());
        }
    }

    fn set_state(&mut self, state: State) {
        self.state = state;
        if let Some(menu) = &mut self.menu {
            menu.show(state);
        }
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::TogglePause => {
                let state = State {
                    paused: !self.state.paused,
                    ..self.state
                };
                tracing::info!(paused = state.paused, "pause");
                self.set_state(state);
            }
            Command::OpenConfig => open(&self.paths.config, true),
            Command::ReloadConfig => {
                let (settings, notes) = config::load(&self.paths.config);
                for n in &notes {
                    tracing::warn!("config: {n}");
                }
                if settings.log != self.settings.log {
                    tracing::info!("the log setting applies from the next start");
                }
                self.settings = settings;
                tracing::info!("config reloaded");
                self.restyle();
            }
            Command::OpenLogs => open(&self.paths.logs, false),
            Command::Quit => self.quit("quit from the menu bar"),
            Command::ShowAccess => self.access.show(self.mtm),
        }
    }

    fn quit(&mut self, why: &'static str) {
        if self.quit_why.is_empty() {
            self.quit_why = why;
        }
        stop_run_loop(self.mtm);
    }
}

/// From the display watch, inside AppKit's notification: on to the app
/// once that is done.
fn on_screens_changed() {
    DispatchQueue::main().exec_async(|| {
        with_app(App::screens_changed);
    });
}

/// The same as Windows' (`win/mod.rs`), until the two can share it after
/// M2 ends.
fn style(s: &HintStyle) -> Style {
    Style {
        font_size: s.font_size,
        pad_x: s.pad_x,
        pad_y: s.pad_y,
        radius: s.radius,
        fill: s.fill,
        border: s.border,
        ink: s.ink,
        typed_ink: s.typed_ink,
    }
}

/// Ends `NSApplication::run`. `stop` takes effect after the next event, and
/// a block on the main queue isn't one, so this posts one.
fn stop_run_loop(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.stop(None);
    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    );
    if let Some(event) = event {
        app.postEvent_atStart(&event, true);
    }
}

/// Opens a file in the default text editor, or a folder in Finder.
fn open(path: &Path, is_file: bool) {
    let mut command = std::process::Command::new("/usr/bin/open");
    if is_file {
        command.arg("-t");
    }
    match command.arg(path).spawn() {
        // A thread of its own waits for `open`, so the main thread doesn't.
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .name("hootkey-open".into())
                .spawn(move || {
                    if !child.wait().is_ok_and(|s| s.success()) {
                        tracing::warn!("open failed");
                    }
                });
        }
        Err(e) => tracing::warn!("couldn't run open: {e}"),
    }
}

/// The same as Windows' (`win/mod.rs`), until the two can share it after
/// M2 ends.
fn init_logging(dir: &Path, filter: &str) -> (Option<WorkerGuard>, Option<String>) {
    let (targets, note) = match filter.parse::<Targets>() {
        Ok(t) => (t, None),
        Err(e) => (
            Targets::new().with_default(LevelFilter::INFO),
            Some(format!("log: {e}; using \"info\"")),
        ),
    };
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("hootkey")
        .filename_suffix("log")
        .max_log_files(14)
        .build(dir);
    let Ok(appender) = appender else {
        return (None, note);
    };
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false);
    let _ = tracing_subscriber::registry()
        .with(layer)
        .with(targets)
        .try_init();
    (Some(guard), note)
}

/// Starts this run's record, and logs it if the run before never ended.
fn begin_run(paths: &Paths) -> Option<RunFile> {
    match RunFile::begin(&paths.run(), std::process::id(), exits::unix_ms()) {
        Ok((run, previous)) => {
            if let Some(p) = previous {
                tracing::warn!(
                    pid = p.pid,
                    started = %exits::utc(p.started_unix_ms),
                    last_alive = %exits::utc(p.alive_unix_ms),
                    "the previous run ended without saying why; look in exits.jsonl and ~/Library/Logs/DiagnosticReports"
                );
            }
            Some(run)
        }
        Err(e) => {
            tracing::warn!("can't write run.json: {e}");
            None
        }
    }
}

pub fn run(measure: bool) -> ExitCode {
    let Some(mtm) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    let Some(paths) = Paths::new() else {
        return ExitCode::FAILURE;
    };
    let _ = std::fs::create_dir_all(&paths.logs);
    let (settings, notes) = config::load(&paths.config);
    let (log_guard, log_note) = init_logging(&paths.logs, &settings.log);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Hootkey starting");
    for n in notes.iter().chain(log_note.iter()) {
        tracing::warn!("config: {n}");
    }
    if measure {
        tracing::warn!("--measure comes with the hints, later in M3 step 6");
    }

    let _instance = match instance::take(&paths.instance()) {
        Ok(Some(instance)) => Some(instance),
        Ok(None) => {
            tracing::info!("Hootkey is already running; this one quits");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            tracing::warn!("can't take the instance lock, so running without it: {e}");
            None
        }
    };
    // Only for the one instance that runs: these files are its record.
    exits::install_panic_hook(paths.exits());
    let run_file = begin_run(&paths);

    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let state = State {
        paused: false,
        trusted: accessibility_trusted(),
        secure_input: secure_input(),
    };
    tracing::info!(on = state.trusted, "Accessibility");
    let overlay_style = style(&settings.style);
    let app = App {
        mtm,
        paths,
        settings,
        menu: None,
        access: AccessWindow::new(mtm),
        overlay: MacOverlay::new(mtm, overlay_style, None),
        overlay_style,
        monitors: monitors(mtm),
        settle: Settle::default(),
        _displays: Watch::new(mtm, on_screens_changed),
        state,
        ticks: 0,
        run_file,
        quit_why: "",
    };
    APP.with(|a| *a.borrow_mut() = Some(app));

    let quit_signal = |signal| {
        let why = if signal == libc::SIGINT {
            "interrupted (Ctrl+C)"
        } else {
            "asked by `hootkey quit`"
        };
        with_app(|app| app.quit(why));
    };
    if let Err(e) = signals::on_signals(&signals::QUIT, DispatchQueue::main(), quit_signal) {
        tracing::warn!("can't take the quit signals: {e}");
    }
    // Blocks on the main queue run once the run loop does.
    DispatchQueue::main().exec_async(|| {
        with_app(App::start);
    });
    timer::every(Duration::from_secs(1), DispatchQueue::main(), || {
        with_app(App::tick);
    });

    ns_app.run();

    let mut why = "the run loop ended";
    if let Some(mut app) = APP.with(|a| a.borrow_mut().take()) {
        if !app.quit_why.is_empty() {
            why = app.quit_why;
        }
        // Takes the item out of the menu bar, and the panels down.
        drop(app.menu.take());
        let _ = app.overlay.prepare(&[]);
        app.access.hide();
        if let Some(mut run) = app.run_file.take() {
            let _ = run.end(why, exits::unix_ms());
        }
    }
    tracing::info!(why, "Hootkey stopped");
    drop(log_guard);
    ExitCode::SUCCESS
}
