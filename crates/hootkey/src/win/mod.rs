// SPDX-License-Identifier: GPL-3.0-or-later
//! The Windows app. The main thread runs the message loop of one hidden
//! window, and the app's work happens in that window's procedure: hook
//! events (the hook's waker posts a message), tray commands, timers and
//! display changes. The work runs there rather than after `GetMessage`, so
//! it still runs while a nested loop (the tray menu) has the thread.
//!
//! Threads of their own: the keyboard hook, one renderer per monitor, and
//! the accessibility worker with its WinEvent listener.

#![allow(
    unsafe_code,
    reason = "the app window, its message loop and its timers"
)]

mod tray;
mod walks;

use std::cell::{Cell, RefCell};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hootkey_a11y::win::{
    Composed, Config as A11yConfig, WalkReport, WinA11y, foreground_exe, window_at,
};
use hootkey_core::{GlobalPoint, Monitor, MonitorId, Timestamp};
use hootkey_engine::{Action, Engine, InvokeStats, Outcome, Parts};
use hootkey_gaze::NoGaze;
use hootkey_input::win::{WinInjector, WinKeyboard, WinLayout};
use hootkey_input::{HookEvent, KeyboardGrab, KeyboardLayout};
use hootkey_overlay::measure::{MarkerObserver, MarkerSeen};
use hootkey_overlay::win::{Style, WinOverlay, fullscreen_monitor, monitors};
use hootkey_overlay::{Presented, label_texts};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, FindWindowW,
    GetMessageW, KillTimer, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOWNORMAL,
    SetTimer, TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::config::{self, HintStyle, Settings};
use crate::exits::{self, ExitLine, RunFile, Stall, StallChange};
use crate::invokes::{InvokeRecord, Target};
use crate::paths::Paths;
use tray::{Command, Tray};
use walks::WalkStats;

type HootEngine = Engine<Arc<WinA11y>, WinInjector, WinOverlay, WinKeyboard, NoGaze, WinLayout>;

/// Posted when hook events or tray commands are waiting.
const WM_APP_WAKE: u32 = WM_APP + 1;
/// Sent by `hootkey quit`.
const WM_APP_QUIT: u32 = WM_APP + 2;
/// Every second: is a full-screen app in front?
const TIMER_TICK: usize = 1;
/// Half a second after the last display change: rebuild.
const TIMER_DISPLAY: usize = 2;
/// Every minute: the walk summary.
const TIMER_WALKS: usize = 3;
const CLASS: PCWSTR = w!("HootkeyApp");
const LABEL_LEN_WARMED: usize = 3;

/// Raised by the one-second timer, so it stands still if the main thread
/// stops handling messages.
static BEAT: AtomicU64 = AtomicU64::new(0);
/// How often the stall check looks at [`BEAT`].
const STALL_CHECK: Duration = Duration::from_secs(5);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static WINDOW: Cell<isize> = const { Cell::new(0) };
}

fn post_wake(hwnd: isize) {
    // SAFETY: posting to our own window; a stale handle just fails.
    let _ = unsafe {
        PostMessageW(
            Some(HWND(hwnd as *mut _)),
            WM_APP_WAKE,
            WPARAM(0),
            LPARAM(0),
        )
    };
}

/// Runs `f` on the app. If the app is busy further up this thread's stack
/// (a nested message loop), a wake-up is posted for later and it returns
/// false.
fn with_app(f: impl FnOnce(&mut App)) -> bool {
    let ran = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                f(app);
            }
            true
        }
        Err(_) => false,
    });
    if !ran {
        post_wake(WINDOW.with(Cell::get));
    }
    ran
}

/// Writes go to the terminal Hootkey was started from, if any: a release
/// build has no console of its own.
pub fn attach_console() {
    // SAFETY: plain calls; attaching fails harmlessly without a parent console.
    unsafe {
        let has_stdout = GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| !h.is_invalid());
        if !has_stdout {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// While running: the engine, which owns the hook and the overlays, and
/// the provider. Fields drop in order, so the hook goes first.
struct Running {
    engine: HootEngine,
    a11y: Arc<WinA11y>,
    /// With `--measure`: watches the screen for the overlay's marker,
    /// until dropped.
    _observer: Option<MarkerObserver>,
    suspended: Option<MonitorId>,
}

/// An invoke whose hints are up, until a click or cancel ends it.
struct Pending {
    stats: InvokeStats,
    composed: Option<Arc<Composed>>,
    exe: String,
    unix_ms: u64,
    keys: u32,
}

struct App {
    hwnd: isize,
    paths: Paths,
    settings: Settings,
    tray: Tray,
    commands: Receiver<Command>,
    hook_tx: Sender<HookEvent>,
    hook_rx: Receiver<HookEvent>,
    presented_tx: Sender<Presented>,
    presented_rx: Receiver<Presented>,
    walks_tx: Sender<WalkReport>,
    walks_rx: Receiver<WalkReport>,
    /// `hootkey --measure`: log when hints are on screen (t2).
    measure: bool,
    seen_tx: Sender<MarkerSeen>,
    seen_rx: Receiver<MarkerSeen>,
    running: Option<Running>,
    paused: bool,
    problem: Option<String>,
    pending: Option<Pending>,
    invokes: Option<File>,
    walk_stats: WalkStats,
    run_file: Option<RunFile>,
    /// Why the app is quitting, for the log and the run file.
    quit_why: &'static str,
}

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

/// The window an action went to, for its log line.
fn target(monitors: &[Monitor], at: GlobalPoint) -> Target {
    let monitor = monitors.iter().find(|m| m.to_local(at).is_some());
    // The same rounding as the click's.
    let window = window_at(at.x.round() as i32, at.y.round() as i32);
    let (exe, class) = window.unzip();
    Target {
        target_monitor: monitor.map(|m| m.id.0),
        target_exe: exe,
        target_class: class,
    }
}

fn action_name(a: Action) -> &'static str {
    match a {
        Action::Click => "click",
        Action::RightClick => "right_click",
        Action::DoubleClick => "double_click",
        Action::Move => "move",
    }
}

fn ms_between(a: Timestamp, b: Timestamp) -> f64 {
    b.duration_since(a).as_secs_f64() * 1000.0
}

/// Opens a file or folder the way Explorer would. A `.toml` file may have
/// no app for it, so a file falls back to Notepad.
fn open(path: &Path, is_file: bool) {
    let target = HSTRING::from(path.as_os_str());
    // SAFETY: plain calls; the strings outlive them.
    unsafe {
        let r = ShellExecuteW(
            None,
            w!("open"),
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if r.0 as isize <= 32 && is_file {
            ShellExecuteW(
                None,
                w!("open"),
                w!("notepad.exe"),
                &target,
                PCWSTR::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

impl App {
    fn pump(&mut self) {
        let commands: Vec<Command> = self.commands.try_iter().collect();
        for c in commands {
            self.command(c);
        }
        let events: Vec<HookEvent> = self.hook_rx.try_iter().collect();
        for e in events {
            self.hook_event(e);
        }
    }

    fn show_state(&self) {
        self.tray.show_state(self.paused, self.problem.as_deref());
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::TogglePause => {
                self.paused = !self.paused;
                if self.paused {
                    self.stop();
                    tracing::info!("paused");
                } else {
                    self.start();
                }
                self.show_state();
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
                if !self.paused {
                    self.stop();
                    self.start();
                }
            }
            Command::OpenLogs => open(&self.paths.logs, false),
            Command::Quit => {
                if self.quit_why.is_empty() {
                    self.quit_why = "quit from the tray menu";
                }
                self.stop();
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
            }
        }
    }

    fn start(&mut self) {
        if self.running.is_some() || self.paused {
            return;
        }
        match self.build() {
            Ok(r) => {
                self.running = Some(r);
                self.problem = None;
                self.check_fullscreen();
                tracing::info!("hints are ready");
            }
            Err(e) => {
                tracing::error!("couldn't start: {e}");
                self.problem = Some(e);
            }
        }
        self.show_state();
    }

    fn build(&self) -> Result<Running, String> {
        let monitors = monitors().map_err(|e| format!("monitors: {e}"))?;
        let a11y_config = A11yConfig {
            walks: Some(self.walks_tx.clone()),
            ..A11yConfig::default()
        };
        let a11y = Arc::new(WinA11y::start(&monitors, a11y_config).map_err(|e| e.to_string())?);

        let layout = WinLayout::foreground();
        let glyphs: Vec<char> = self
            .settings
            .engine
            .alphabet
            .iter()
            .map(|&k| {
                layout
                    .label(k)
                    .and_then(|c| c.to_uppercase().next())
                    .unwrap_or('?')
            })
            .collect();
        let mut overlay =
            WinOverlay::new(style(&self.settings.style), Some(self.presented_tx.clone()));
        overlay.set_warm_up(label_texts(&glyphs, LABEL_LEN_WARMED));
        overlay.set_marker(self.measure);

        let hwnd = self.hwnd;
        let mut keyboard = WinKeyboard::with_waker(move || post_wake(hwnd));
        keyboard
            .start(self.settings.hotkey, self.hook_tx.clone())
            .map_err(|e| format!("keyboard hook: {e}"))?;
        let injector = WinInjector::new().map_err(|e| format!("mouse input: {e}"))?;

        let parts = Parts {
            a11y: a11y.clone(),
            injector,
            overlay,
            keyboard,
            gaze: NoGaze,
            layout,
        };
        let count = monitors.len();
        let engine = Engine::new(self.settings.engine.clone(), monitors, parts)
            .map_err(|e| e.to_string())?;
        tracing::info!(monitors = count, "engine started");
        // Without the observer, invokes are still logged, only without t2.
        let observer = self.measure.then(|| {
            MarkerObserver::start(engine.monitors(), self.seen_tx.clone())
                .inspect(|_| tracing::info!("measuring: t2 from Desktop Duplication"))
                .inspect_err(|e| tracing::warn!("measuring needs Desktop Duplication: {e}"))
                .ok()
        });
        Ok(Running {
            engine,
            a11y,
            _observer: observer.flatten(),
            suspended: None,
        })
    }

    fn stop(&mut self) {
        self.running = None;
        self.pending = None;
    }

    fn hook_event(&mut self, e: HookEvent) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        let result = r.engine.handle(e);
        let now = Timestamp::now();
        match result {
            Ok(Outcome::Shown { .. }) => {
                if let Some(stats) = r.engine.last_invoke() {
                    let ago = now.duration_since(stats.at);
                    let unix_ms = SystemTime::now()
                        .checked_sub(ago)
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
                    self.pending = Some(Pending {
                        stats,
                        composed: r.a11y.last_composed(),
                        exe: foreground_exe().unwrap_or_else(|| "?".into()),
                        unix_ms,
                        keys: 0,
                    });
                }
            }
            Ok(Outcome::Narrowed { .. } | Outcome::NoMatch) => {
                if let Some(p) = &mut self.pending {
                    p.keys += 1;
                }
            }
            Ok(Outcome::Clicked { at, action }) => {
                let target = target(r.engine.monitors(), at);
                if let Some(p) = &mut self.pending {
                    p.keys += 1;
                }
                self.finish_invoke(action_name(action), now, target);
            }
            Ok(Outcome::Cancelled) => self.finish_invoke("cancel", now, Target::default()),
            Ok(Outcome::NothingToHint) => tracing::info!("hotkey: nothing to hint"),
            Ok(Outcome::Ignored) => {}
            Err(e) => {
                tracing::warn!("invoke failed: {e}");
                self.finish_invoke("error", now, Target::default());
            }
        }
    }

    /// Logs the invoke and appends its line to `invokes.jsonl`.
    fn finish_invoke(&mut self, outcome: &str, end: Timestamp, target: Target) {
        let presented: Vec<Presented> = self.presented_rx.try_iter().collect();
        let seen: Vec<MarkerSeen> = self.seen_rx.try_iter().collect();
        let Some(p) = self.pending.take() else {
            return;
        };
        let s = p.stats;
        // This invoke's frame on the cursor's monitor, not an older one.
        let frame = presented
            .iter()
            .filter(|x| x.monitor == s.target && x.at >= s.labelled)
            .min_by_key(|x| x.at);
        let t1 = frame.map(|x| x.at);
        // On screen: the first frame with this show's marker colour.
        let t2 = frame.and_then(|f| {
            seen.iter()
                .filter(|m| m.monitor == s.target && m.parity == f.show % 2 && m.at >= s.at)
                .map(|m| m.at)
                .min()
        });
        let c = p.composed.as_deref();
        let record = InvokeRecord {
            unix_ms: p.unix_ms,
            exe: p.exe,
            monitor: Some(s.target.0),
            hints: s.hints,
            complete: s.complete,
            snapshot_age_ms: ms_between(s.oldest_snapshot, s.at),
            queue_ms: ms_between(s.at, s.started),
            snapshot_ms: ms_between(s.started, s.snapshots),
            labels_ms: ms_between(s.snapshots, s.labelled),
            show_ms: ms_between(s.labelled, s.shown),
            t1_ms: t1.map(|t| ms_between(s.at, t)),
            t2_ms: t2.map(|t| ms_between(s.at, t)),
            list_ms: c.map(|c| c.list_time.as_secs_f64() * 1000.0),
            compose_ms: c.map(|c| c.compose_time.as_secs_f64() * 1000.0),
            occluded: c.map(|c| c.occluded),
            unwalked: c.map(|c| c.unwalked),
            outcome: outcome.into(),
            keys: p.keys,
            total_ms: ms_between(s.at, end),
            target,
        };
        tracing::info!(
            exe = %record.exe,
            hints = record.hints,
            t1_ms = record.t1_ms.map(|t| format!("{t:.1}")),
            t2_ms = record.t2_ms.map(|t| format!("{t:.1}")),
            outcome,
            "invoke"
        );
        if self.invokes.is_none() {
            match OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.paths.invokes())
            {
                Ok(f) => self.invokes = Some(f),
                Err(e) => tracing::warn!("can't open invokes.jsonl: {e}"),
            }
        }
        if let Some(f) = &mut self.invokes
            && writeln!(f, "{}", record.to_line()).is_err()
        {
            self.invokes = None;
        }
    }

    /// Suspends the overlay on a monitor where a full-screen app is in
    /// front (D-011), and brings it back after.
    fn check_fullscreen(&mut self) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        let now = fullscreen_monitor(r.engine.monitors());
        if now == r.suspended {
            return;
        }
        let overlay = &r.engine.parts().overlay;
        if let Some(m) = r.suspended {
            let _ = overlay.set_suspended(m, false);
        }
        if let Some(m) = now {
            let _ = overlay.set_suspended(m, true);
        }
        match now {
            Some(m) => tracing::info!(monitor = m.0, "a full-screen app is in front"),
            None => tracing::info!("no full-screen app in front any more"),
        }
        r.suspended = now;
    }

    /// Docking, undocking, resolution and scale changes.
    fn display_changed(&mut self) {
        let Ok(now) = monitors() else {
            return;
        };
        let same = self
            .running
            .as_ref()
            .is_some_and(|r| r.engine.monitors() == now.as_slice());
        if same || self.paused {
            return;
        }
        tracing::info!(
            monitors = now.len(),
            "the displays changed; restarting hints"
        );
        self.stop();
        self.start();
    }

    fn log_walks(&mut self) {
        for r in self.walks_rx.try_iter() {
            self.walk_stats.add(&r);
        }
        self.walk_stats.log_and_clear();
    }

    /// Once a minute: the walk summary, and that this run is still alive.
    fn minute(&mut self) {
        self.log_walks();
        if let Some(run) = &mut self.run_file
            && let Err(e) = run.alive(exits::unix_ms())
        {
            tracing::warn!("can't update run.json: {e}");
        }
    }

    fn record_end(&mut self, why: &str) {
        if let Some(run) = &mut self.run_file
            && let Err(e) = run.end(why, exits::unix_ms())
        {
            tracing::warn!("can't update run.json: {e}");
        }
    }
}

/// Logs when the main thread stops handling messages, and when it resumes.
/// It only watches, and ends with the process.
fn watch_main_thread(exits_path: std::path::PathBuf) {
    let spawned = thread::Builder::new()
        .name("hootkey-watch".into())
        .spawn(move || {
            let mut stall = Stall::default();
            loop {
                thread::sleep(STALL_CHECK);
                let Some(change) = stall.check(BEAT.load(Ordering::Relaxed)) else {
                    continue;
                };
                let line = match change {
                    StallChange::Stuck => ExitLine::new(
                        "stuck",
                        format!("no message handled for {} checks", Stall::LIMIT),
                    ),
                    StallChange::Unstuck(n) => {
                        ExitLine::new("unstuck", format!("after {n} checks"))
                    }
                };
                let _ = line.append(&exits_path);
                tracing::warn!(kind = %line.kind, "the main thread: {}", line.message);
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("can't watch the main thread: {e}");
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_WAKE => {
            with_app(App::pump);
            LRESULT(0)
        }
        WM_APP_QUIT => {
            let quit = |app: &mut App| {
                app.quit_why = "asked by `hootkey quit`";
                app.command(Command::Quit);
            };
            if !with_app(quit) {
                // SAFETY: posting to our own window, to try again.
                let _ = unsafe { PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0)) };
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_TICK => {
                    BEAT.fetch_add(1, Ordering::Relaxed);
                    with_app(App::check_fullscreen);
                }
                TIMER_WALKS => {
                    with_app(App::minute);
                }
                TIMER_DISPLAY => {
                    // SAFETY: our own timer on our own window.
                    let _ = unsafe { KillTimer(Some(hwnd), TIMER_DISPLAY) };
                    if !with_app(App::display_changed) {
                        // SAFETY: as above.
                        unsafe { SetTimer(Some(hwnd), TIMER_DISPLAY, 500, None) };
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            // Docking sends several in a row: act once they stop.
            // SAFETY: our own timer on our own window.
            unsafe { SetTimer(Some(hwnd), TIMER_DISPLAY, 500, None) };
            LRESULT(0)
        }
        WM_ENDSESSION => {
            // Signing out, shutting down or restarting: Windows may end the
            // process as soon as this returns.
            if wparam.0 != 0 {
                with_app(|app| {
                    app.record_end("Windows ended the session");
                    tracing::info!("Windows is ending the session");
                });
            }
            LRESULT(0)
        }
        // SAFETY: everything else gets the default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    with_app(App::check_fullscreen);
}

fn create_window() -> Result<HWND, String> {
    // SAFETY: registering a class whose procedure is above, then one hidden
    // window of it on this thread. It is never shown; it is top-level so
    // that it gets WM_DISPLAYCHANGE.
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("Hootkey"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| e.to_string())
    }
}

/// Held while this is the only Hootkey running.
struct Instance(HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: the handle CreateMutexW gave us.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// `None` if another Hootkey is running in this session.
fn single_instance() -> Option<Option<Instance>> {
    // SAFETY: a named mutex, closed when the guard drops.
    let created = unsafe { CreateMutexW(None, false, w!("Local\\Hootkey.SingleInstance")) };
    let Ok(handle) = created else {
        return Some(None);
    };
    // SAFETY: plain query, right after the call that set it.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        drop(Instance(handle));
        return None;
    }
    Some(Some(Instance(handle)))
}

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

/// Asks a running Hootkey to quit, as its tray menu would. False if none
/// is running.
pub fn quit_running() -> bool {
    // SAFETY: plain calls; the window is our own app's, found by its class.
    unsafe {
        let Ok(hwnd) = FindWindowW(CLASS, PCWSTR::null()) else {
            return false;
        };
        PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0)).is_ok()
    }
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
                    "the previous run ended without saying why; look in exits.jsonl and the Application event log"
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

/// Ends the record of a run that failed before the app got going.
fn end_run(run_file: Option<RunFile>, why: &str) {
    if let Some(mut run) = run_file {
        let _ = run.end(why, exits::unix_ms());
    }
}

pub fn run(measure: bool) -> ExitCode {
    let Some(paths) = Paths::new() else {
        return ExitCode::FAILURE;
    };
    let _ = std::fs::create_dir_all(&paths.logs);
    let (settings, notes) = config::load(&paths.config);
    let (_log, log_note) = init_logging(&paths.logs, &settings.log);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Hootkey starting");
    for n in notes.iter().chain(log_note.iter()) {
        tracing::warn!("config: {n}");
    }

    let Some(_instance) = single_instance() else {
        tracing::info!("Hootkey is already running; this one quits");
        return ExitCode::SUCCESS;
    };
    // Only for the one instance that runs: these files are its record.
    let exits_path = paths.exits();
    exits::install_panic_hook(exits_path.clone());
    let run_file = begin_run(&paths);
    let hwnd = match create_window() {
        Ok(h) => h,
        Err(e) => {
            tracing::error!("couldn't create the app window: {e}");
            end_run(run_file, "couldn't create the app window");
            return ExitCode::FAILURE;
        }
    };
    let hwnd_key = hwnd.0 as isize;
    WINDOW.with(|w| w.set(hwnd_key));

    let (commands_tx, commands) = channel();
    let tray = match Tray::new(commands_tx, move || post_wake(hwnd_key)) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("couldn't create the tray icon: {e}");
            end_run(run_file, "couldn't create the tray icon");
            return ExitCode::FAILURE;
        }
    };
    let (hook_tx, hook_rx) = channel();
    let (presented_tx, presented_rx) = channel();
    let (walks_tx, walks_rx) = channel();
    let (seen_tx, seen_rx) = channel();
    let mut app = App {
        hwnd: hwnd_key,
        paths,
        settings,
        tray,
        commands,
        hook_tx,
        hook_rx,
        presented_tx,
        presented_rx,
        walks_tx,
        walks_rx,
        measure,
        seen_tx,
        seen_rx,
        running: None,
        paused: false,
        problem: None,
        pending: None,
        invokes: None,
        walk_stats: WalkStats::default(),
        run_file,
        quit_why: "",
    };
    app.start();
    APP.with(|a| *a.borrow_mut() = Some(app));

    // SAFETY: timers on our window, and a foreground hook whose events come
    // through this thread's message loop. Both end with the loop.
    let hook = unsafe {
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
        SetTimer(Some(hwnd), TIMER_WALKS, 60_000, None);
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    watch_main_thread(exits_path);
    let mut msg = MSG::default();
    // SAFETY: this thread's message loop.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWinEvent(hook);
    }

    if let Some(mut app) = APP.with(|a| a.borrow_mut().take()) {
        app.stop();
        app.log_walks();
        let why = match app.quit_why {
            "" => "the message loop ended",
            why => why,
        };
        app.record_end(why);
        tracing::info!(why, "Hootkey stopped");
    }
    ExitCode::SUCCESS
}
