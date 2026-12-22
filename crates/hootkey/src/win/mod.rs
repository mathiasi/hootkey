// SPDX-License-Identifier: GPL-3.0-or-later
//! The Windows app. The main thread runs the message loop of one hidden
//! window, and the app's work happens in that window's procedure: hook
//! events (the hook's waker posts a message), tray commands, timers and
//! display changes. The work runs there rather than after `GetMessage`, so
//! it still runs while a nested loop (the tray menu) has the thread.
//!
//! Threads of their own: the keyboard hook, one renderer per monitor, the
//! accessibility worker with its WinEvent listener, and unless `vision` is
//! off, one capture thread per monitor and vision's worker
//! ([`hootkey_engine::vision`]). If vision couldn't start with the hints, or not
//! on every monitor, each later try has a thread too
//! ([`App::follow_vision`]). With `--measure`, the capture threads also watch
//! for the overlay's marker. With `gaze` on, or once the camera was
//! calibrated, the gaze thread ([`gaze`]). The watchdog ([`watched`]), which
//! gives back the keyboard and hides the hints if the main thread stops
//! answering.

mod calibrate;
mod gaze;
mod measure;
mod sys;
mod tray;
mod walks;
mod watched;

use std::cell::{Cell, RefCell};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle, Thread};
use std::time::Instant;

use hootkey_a11y::win::{
    Config as A11yConfig, WalkReport, WinA11y, foreground_exe, foreground_window, window_at,
};
use hootkey_capture::win::{ReadDevice, WinCapture};
use hootkey_capture::{Capture, MonitorStream};
use hootkey_core::{GlobalPoint, Monitor, MonitorId, Timestamp};
use hootkey_engine::power::{PowerInputs, VisionMode};
use hootkey_engine::vision::{Opened, Options as VisionOptions, Tap, Vision};
use hootkey_engine::{Choice, Engine, InvokeStats, Outcome, Parts};
use hootkey_gaze::{Check, Gaze, GazeReader, GazeSource};
use hootkey_input::win::{WinInjector, WinKeyboard, WinLayout};
use hootkey_input::{HookEvent, KeyboardGrab, KeyboardLayout};
use hootkey_overlay::win::{CurrentDevice, Hider, WinOverlay, fullscreen_monitor, monitors};
use hootkey_overlay::{Presented, label_texts};
use hootkey_vision::ClassicDetector;

use crate::config::{self, Settings};
use crate::exits::{self, RunFile};
use crate::invokes::{ChoiceRecord, Composing, Ending, Invoke, Lines, MarkerSeen, Target};
use crate::lifecycle::{Finished, Lifecycle, Pending, drop_waiting};
use crate::paths::Paths;
use crate::starts::Starts;
use crate::vision_tries::VisionTries;
use crate::workers::{Next, Restarts};
use crate::{displays, logging, vision};
use calibrate::Calibrate;
use measure::marker_tap;
pub use sys::attach_console;
use sys::{AppWindow, Message};
use tray::{Command, Tray};
use walks::WalkStats;

/// Gaze is None until its thread starts ([`gaze`]).
type HootEngine =
    Engine<Arc<WinA11y>, WinInjector, WinOverlay, WinKeyboard, Option<GazeReader>, WinLayout>;

/// Every second: is a full-screen app in front, and the power plan.
const TIMER_TICK: usize = 1;
/// Half a second after the last display change: rebuild.
const TIMER_DISPLAY: usize = 2;
/// Every minute: the walk summary.
const TIMER_WALKS: usize = 3;
/// Half a second after another app came to the front: raise the overlays.
const TIMER_RAISE: usize = 4;
/// While calibration's dots are up: the next frames and dot.
const TIMER_CALIBRATE: usize = 5;
/// Calibration's note or report goes after a while.
const TIMER_NOTE: usize = 6;
/// A while after calibration's note went up: was it drawn?
const TIMER_NOTE_DRAWN: usize = 7;
const LABEL_LEN_WARMED: usize = 3;
/// For the tray, while a worker that panicked isn't restarted yet.
const WORKER_PANICKED: &str = "part of it stopped working; \"Reload config\" starts it again";
/// Pixels are read on the overlay's device for each monitor (D-034, D-036),
/// not on a device of their own.
const READ_ON_OVERLAY: bool = true;

/// Whether battery saver is on, from [`Message::BatterySaver`]. Kept here
/// rather than in the app, so a change isn't lost while the app is busy.
static BATTERY_SAVER: AtomicBool = AtomicBool::new(false);
/// Whether the session is locked, from [`Message::Locked`], for the same
/// reason.
static LOCKED: AtomicBool = AtomicBool::new(false);
/// How many display changes Windows has sent ([`Message::Displays`]), for
/// the same reason: calibration saves nothing if one came while it ran.
static DISPLAY_MESSAGES: AtomicU64 = AtomicU64::new(0);

/// Whether the computer is going to sleep, from [`Message::Asleep`], for
/// the same reason.
static ASLEEP: AtomicBool = AtomicBool::new(false);

/// Whether [`LOCKED`] is the session's state now: read once registered for
/// its changes ([`App::watch_session`]), or a change reported since.
static LOCK_KNOWN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static WINDOW: Cell<AppWindow> = const { Cell::new(AppWindow::NONE) };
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
        WINDOW.with(Cell::get).wake();
    }
    ran
}

/// While running: the engine, which owns the hook and the overlays, the
/// provider, and vision. [`App::stop`] stops the hook first, and takes vision
/// out to drop it on a thread of its own.
struct Running {
    engine: HootEngine,
    a11y: Arc<WinA11y>,
    /// Capture and the background loop, and with `--measure` the marker's
    /// watch. `None` with `vision = "off"`, or while it couldn't start.
    vision: Option<Vision>,
    /// Vision is wanted and couldn't start, or not on every monitor, so it is
    /// tried again.
    vision_down: Option<VisionDown>,
    /// The monitor a full-screen app is in front on, since when. Its
    /// overlay is suspended (D-011).
    fullscreen: Option<(MonitorId, Timestamp)>,
    /// A worker panicked too soon after the last restart for it, so the tray
    /// says so ([`App::check_workers`]).
    worker_panicked: bool,
}

/// Vision that couldn't start with the hints, or not on every monitor.
struct VisionDown {
    tries: VisionTries,
    /// The try under way, on a thread of its own. It belongs to these hints:
    /// [`App::stop`] lets it go, so it never reaches the next ones.
    trying: Option<JoinHandle<Result<Tried, String>>>,
}

impl VisionDown {
    fn new() -> Self {
        Self {
            tries: VisionTries::new(Instant::now()),
            trying: None,
        }
    }
}

/// What a try came to.
enum Tried {
    Started(Vision),
    /// Monitors that the vision that runs had no capture of.
    Opened(Vec<Opened>),
}

/// What is kept with an invoke while its hints are up.
struct Kept {
    /// What chose its monitor, for its line.
    choice: Choice,
    /// The top-level window in front at the hotkey. Another one coming to
    /// the front ends the hints (D-064).
    front: Option<i64>,
}

/// The invoke `stats` describes, just handled by `r`, from what is in front
/// `now`.
fn pending(stats: InvokeStats, r: &Running, front: Option<i64>, now: Timestamp) -> Pending<Kept> {
    Pending {
        invoke: Invoke::new(stats, now, foreground_exe),
        composing: r.a11y.last_composed().map(|c| Composing {
            list: c.list_time,
            compose: c.compose_time,
            occluded: Some(c.occluded),
            unwalked: c.unwalked,
        }),
        vision: r.vision.as_ref().is_some_and(Vision::hotkey),
        kept: Kept {
            choice: stats.choice,
            front,
        },
    }
}

struct App {
    window: AppWindow,
    paths: Paths,
    settings: Settings,
    tray: Tray,
    commands: Receiver<Command>,
    hook_tx: Sender<HookEvent>,
    hook_rx: Receiver<HookEvent>,
    presented_tx: Sender<Presented>,
    walks_tx: Sender<WalkReport>,
    walks_rx: Receiver<WalkReport>,
    /// `hootkey --measure`: log when hints are on screen (t2).
    measure: bool,
    seen_tx: Sender<MarkerSeen>,
    running: Option<Running>,
    paused: bool,
    /// The session is locked, so nothing runs ([`App::follow_lock`]).
    locked: bool,
    /// The session's lock and unlock notifications, once registered
    /// ([`App::watch_session`]).
    session: Option<sys::SessionWatch>,
    /// Tries that failed to register them, for the log.
    session_failures: u32,
    /// The tray's "Pause vision".
    vision_paused: bool,
    /// What is being dropped off the main thread: visions, which take up to a
    /// second each, gaze threads, and the providers of starts that failed.
    stopping: Vec<JoinHandle<()>>,
    problem: Option<String>,
    /// A config value Hootkey couldn't use, which [`config::summary`] puts
    /// in words. Apart from `problem`, which a start clears.
    config_problem: Option<String>,
    /// The invoke whose hints are up, if any.
    invoke: Lifecycle<Kept>,
    invokes: Lines,
    walk_stats: WalkStats,
    run_file: Option<RunFile>,
    /// Why the app is quitting, for the log and the run file.
    quit_why: &'static str,
    /// The gaze thread: started when gaze is on, or for the first
    /// calibration. The engine reads it at each hotkey ([`gaze`]).
    gaze: Option<Gaze>,
    /// Restarts of a gaze thread that panicked.
    gaze_restarts: Restarts,
    /// The last of them was too recent, so the next waits.
    gaze_waits: bool,
    /// Why gaze is on and its thread couldn't start, for the tray.
    gaze_problem: Option<String>,
    /// Why the tray's last camera switch wasn't written to the config.
    gaze_unsaved: Option<String>,
    /// Calibrating the camera, or its note up.
    calibrate: Option<Calibrate>,
    /// Whether `gaze.json` fits the camera and these monitors, once
    /// checked: the tray asks for a calibration while gaze is on.
    gaze_check: Option<Check>,
    checks_tx: Sender<(u64, Check)>,
    checks_rx: Receiver<(u64, Check)>,
    /// Checks of `gaze.json` started, so only the newest one's answer counts.
    checks: u64,
    /// What the watchdog checks: the keyboard and the overlay of the engine
    /// that runs or starts.
    watched: watched::Slot,
    /// The watchdog's thread, for the hook's waker to wake at a grab.
    watchdog: Option<Thread>,
    /// Restarts for a worker that panicked.
    restarts: Restarts,
    starts: Starts,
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
        ..Target::default()
    }
}

/// What vision starts with, taken from the engine on the main thread, so that
/// another thread can start it.
struct VisionStart {
    monitors: Vec<Monitor>,
    /// The overlay's, for reading.
    devices: Vec<(MonitorId, CurrentDevice)>,
    a11y: Arc<WinA11y>,
    /// What each monitor's capture does until the power policy says.
    at_first: Capture,
    /// With `--measure`: where the marker's sightings go.
    measure: Option<Sender<MarkerSeen>>,
}

impl VisionStart {
    fn new(
        engine: &HootEngine,
        a11y: &Arc<WinA11y>,
        at_first: Capture,
        measure: Option<&Sender<MarkerSeen>>,
    ) -> Self {
        let monitors = engine.monitors().to_vec();
        let overlay = &engine.parts().overlay;
        let devices = monitors
            .iter()
            .filter_map(|m| Some((m.id, overlay.device(m.id)?)))
            .collect();
        Self {
            monitors,
            devices,
            a11y: a11y.clone(),
            at_first,
            measure: measure.cloned(),
        }
    }

    /// Capture of every monitor, reading on the overlay's devices, with
    /// vision's loop, and with `measure` the marker's watch on the same
    /// capture threads.
    fn start(mut self) -> Result<Vision, String> {
        let capture = self.capture()?;
        let options = VisionOptions {
            background: false,
            capture: self.at_first,
            on_worker_start: Some(Box::new(sys::lower_this_threads_priority)),
            ..VisionOptions::default()
        };
        let detector = Box::new(ClassicDetector::new(Default::default()));
        Vision::start(
            &capture,
            &self.monitors,
            self.a11y.clone(),
            detector,
            options,
            |stream| self.tap(stream),
        )
        .map_err(|e| e.to_string())
    }

    /// Capture of those of `missing` that can be captured now, for the
    /// vision that runs. An error if none can.
    fn open(mut self, missing: &[MonitorId]) -> Result<Vec<Opened>, String> {
        let capture = self.capture()?;
        let mut opened = Vec::new();
        let mut failed = Vec::new();
        for &id in missing {
            match Opened::open(&capture, id, |stream| self.tap(stream)) {
                Ok(o) => opened.push(o),
                Err(e) => failed.push(format!("monitor {}: {e}", id.0)),
            }
        }
        if opened.is_empty() {
            return Err(failed.join("; "));
        }
        // The app's line has only those that opened.
        for why in failed {
            tracing::warn!("vision goes on without {why}");
        }
        Ok(opened)
    }

    fn capture(&mut self) -> Result<WinCapture, String> {
        let mut capture = WinCapture::new(&self.monitors).map_err(|e| e.to_string())?;
        for (id, d) in self.devices.drain(..) {
            let device = ReadDevice::drawn_with_d2d(move || {
                let d = d.get();
                (d.device, d.lock)
            })
            .map_err(|e| format!("reading on the overlay's device: {e}"))?;
            capture.read_on(id, device);
        }
        Ok(capture)
    }

    fn tap(&self, stream: &dyn MonitorStream) -> Option<Tap> {
        // Without the marker, invokes are still logged, only without t2.
        marker_tap(stream, self.measure.as_ref()?)
            .inspect_err(|e| tracing::warn!("measuring needs a reader: {e}"))
            .ok()
    }
}

impl App {
    fn pump(&mut self) {
        // A lock reported while the app was busy is applied first, so no key
        // press waiting here is handled on the lock screen.
        self.follow_lock();
        let commands: Vec<Command> = self.commands.try_iter().collect();
        for c in commands {
            self.command(c);
        }
        let events: Vec<HookEvent> = self.hook_rx.try_iter().collect();
        for e in events {
            self.hook_event(e);
        }
        let checks: Vec<(u64, Check)> = self.checks_rx.try_iter().collect();
        for (n, check) in checks {
            self.apply_check(n, check);
        }
        // After the key presses, which may have shown hints the watchdog's
        // release left without a grab.
        if watched::take_released() {
            self.released();
        }
    }

    /// Hints or a calibration are up, but the keyboard isn't grabbed: the
    /// watchdog released it while the main thread didn't answer (D-073), or
    /// a hook's callback panicked (D-r3p9b). Keys reach the apps again, so
    /// they end, unless the hotkey has grabbed again since.
    fn released(&mut self) {
        let Some(r) = &self.running else {
            return;
        };
        if r.engine.parts().keyboard.is_grabbed() {
            return;
        }
        if self.calibrate.is_some() {
            self.cancel_calibration("the keyboard was let go");
        }
        if self.take_down(Ending::Released) {
            tracing::warn!("the keyboard was released with hints up; they're taken down");
        }
    }

    fn show_state(&self) {
        let on = self.settings.gaze;
        let monitors = self.monitors();
        let check = self.gaze_check.as_ref();
        let gaze = self.gaze.as_ref().map(|g| g.read().status);
        let ask = crate::gaze::calibration_ask(on, monitors, check, gaze);
        let stopped = self.running.as_ref().is_some_and(|r| r.worker_panicked);
        let problem = self
            .problem
            .as_deref()
            .or(stopped.then_some(WORKER_PANICKED))
            .or(self.config_problem.as_deref())
            .or(self.gaze_unsaved.as_deref())
            .or(self.gaze_problem.as_deref())
            .or(crate::gaze::stopped_ask(on, self.gaze_waits, monitors))
            .or(ask.as_deref());
        let camera = self.camera_words();
        self.tray
            .show_state(self.paused, problem, on.then_some(camera.as_str()));
        self.tray.show_camera(on, &camera);
        let off = self.settings.vision == VisionMode::Off;
        self.tray.show_vision(self.vision_paused, off);
        let calibrating = matches!(self.calibrate, Some(Calibrate::Dots(_)));
        let can = crate::gaze::can_calibrate(self.running.is_some(), calibrating, monitors);
        let again = crate::gaze::asks_again(on, monitors, check, gaze);
        self.tray
            .show_calibrate(can, &crate::gaze::calibrate_words(again, monitors));
    }

    /// The monitors the hints run on; none while they don't.
    fn monitors(&self) -> &[Monitor] {
        self.running
            .as_ref()
            .map_or(&[][..], |r| r.engine.monitors())
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::TogglePause => {
                self.paused = !self.paused;
                self.starts.reset();
                if self.paused {
                    // Before hints stop, so the line marks the click: the
                    // toggle check times the camera's release from it.
                    tracing::info!("paused");
                    self.stop();
                } else {
                    self.start();
                }
                self.feed_gaze();
                self.show_state();
            }
            Command::ToggleCamera => self.toggle_camera(),
            Command::ToggleVision => {
                self.vision_paused = !self.vision_paused;
                tracing::info!(paused = self.vision_paused, "vision switched from the tray");
                self.apply_power(false);
                self.show_state();
            }
            Command::Calibrate => self.start_calibration(),
            Command::OpenConfig => sys::open(&self.paths.config, true),
            Command::ReloadConfig => {
                let (settings, notes) = config::load(&self.paths.config);
                config::log_notes(&notes);
                self.config_problem = config::summary(&notes, tray::PROBLEM_MAX);
                if settings.log != self.settings.log {
                    tracing::info!("the log setting applies from the next start");
                }
                let camera_changed = settings.camera != self.settings.camera;
                self.settings = settings;
                // The file says whether gaze is on now.
                self.gaze_unsaved = None;
                tracing::info!("config reloaded");
                if !self.paused {
                    self.stop();
                }
                // Gaze's camera is chosen when its thread starts.
                if camera_changed {
                    self.drop_gaze();
                }
                self.starts.reset();
                if !self.paused {
                    self.start();
                }
                self.apply_gaze();
                self.show_state();
            }
            Command::OpenLogs => sys::open(&self.paths.logs, false),
            Command::Quit => {
                if self.quit_why.is_empty() {
                    self.quit_why = "quit from the tray menu";
                }
                self.stop();
                sys::end_message_loop();
            }
        }
    }

    /// Starts the hints, unless they run already, are paused, or the session
    /// is locked. If they can't start, [`App::tick`] tries again ([`Starts`]).
    fn start(&mut self) {
        if self.running.is_some() || self.paused || self.locked {
            return;
        }
        let built = self.provider().and_then(|(monitors, a11y)| {
            self.watched
                .during(|| self.build(monitors, a11y.clone()))
                .inspect_err(|_| self.end_aside("hootkey-a11y-stop", a11y))
        });
        match built {
            Ok(r) => {
                self.starts.reset();
                self.running = Some(r);
                self.problem = None;
                self.feed_gaze();
                self.check_fullscreen();
                self.apply_power(false);
                tracing::info!("hints are ready");
                self.check_calibration();
            }
            Err(e) => {
                if self.starts.failed(Instant::now(), &e) {
                    tracing::error!("couldn't start the hints, so they are tried again: {e}");
                } else {
                    tracing::debug!("the hints still can't start: {e}");
                }
                self.problem = Some(e);
                // Nothing would read gaze, so it pauses, also after a stop
                // for new displays or a worker's panic.
                self.feed_gaze();
            }
        }
        self.show_state();
    }

    /// The monitors, and a new accessibility provider for them.
    fn provider(&self) -> Result<(Vec<Monitor>, Arc<WinA11y>), String> {
        let monitors = monitors().map_err(|e| format!("monitors: {e}"))?;
        let a11y_config = A11yConfig {
            walks: Some(self.walks_tx.clone()),
            ..A11yConfig::default()
        };
        let a11y = WinA11y::start(&monitors, a11y_config).map_err(|e| e.to_string())?;
        Ok((monitors, Arc::new(a11y)))
    }

    /// The engine and vision. The watchdog has what to release from when the
    /// hook runs; run this in [`watchdog::Slot::during`], which takes it away
    /// if this fails.
    ///
    /// [`watchdog::Slot::during`]: crate::watchdog::Slot::during
    fn build(&self, monitors: Vec<Monitor>, a11y: Arc<WinA11y>) -> Result<Running, String> {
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
        let mut overlay = WinOverlay::new(
            (&self.settings.style).into(),
            Some(self.presented_tx.clone()),
        );
        overlay.set_warm_up(label_texts(&glyphs, LABEL_LEN_WARMED));
        overlay.set_marker(self.measure);
        let vision_wanted = self.measure || self.settings.vision != VisionMode::Off;
        overlay.set_readable(vision_wanted && READ_ON_OVERLAY);

        let window = self.window;
        let dog = self.watchdog.clone();
        let mut keyboard = WinKeyboard::with_waker(move || {
            window.wake();
            if let Some(dog) = &dog {
                dog.unpark();
            }
        });
        // Before the overlays: a hotkey pressed while they start is handled once
        // the hints run, and doesn't switch caps lock on. If they can't start,
        // what was typed after it is lost. If the start isn't done about a second
        // after it, the watchdog releases the keyboard, and hints that come up
        // then go at once.
        keyboard
            .start(self.settings.hotkey, self.hook_tx.clone())
            .map_err(|e| format!("keyboard hook: {e}"))?;
        // Before anything that may hang, as a graphics driver may while the
        // overlays start.
        self.watch(&keyboard, None);
        let injector = WinInjector::new().map_err(|e| format!("mouse input: {e}"))?;

        let parts = Parts {
            a11y: a11y.clone(),
            injector,
            overlay,
            keyboard,
            gaze: self.gaze.as_ref().map(Gaze::reader),
            layout,
        };
        let count = monitors.len();
        let mut engine = Engine::new(self.settings.engine.clone(), monitors, parts)
            .map_err(|e| e.to_string())?;
        tracing::info!(monitors = count, "engine started");
        // After `Engine::new`, which started the render threads.
        let parts = engine.parts();
        self.watch(&parts.keyboard, Some(parts.overlay.hider()));
        // Hints work without vision: capture failing isn't a problem to show.
        let vision = vision_wanted.then(|| {
            let measure = self.measure.then_some(&self.seen_tx);
            VisionStart::new(&engine, &a11y, Capture::Open, measure)
                .start()
                .inspect(|_| {
                    let mode = self.settings.vision;
                    tracing::info!(?mode, measure = self.measure, "vision started");
                })
                .inspect_err(|e| tracing::warn!("vision couldn't start, so it is tried again: {e}"))
        });
        let down = match &vision {
            Some(Ok(v)) => !v.missing().is_empty(),
            Some(Err(_)) => true,
            None => false,
        };
        let vision_down = down.then(VisionDown::new);
        let vision = vision.and_then(Result::ok);
        if let Some(v) = &vision {
            engine.set_vision(Arc::new(v.handle()));
        }
        Ok(Running {
            engine,
            a11y,
            vision,
            vision_down,
            fullscreen: None,
            worker_panicked: false,
        })
    }

    /// Gives the watchdog the keyboard to release and the hints to hide.
    fn watch(&self, keyboard: &WinKeyboard, hints: Option<Hider>) {
        let watching = watched::Watching {
            grab: keyboard.grab_release(),
            hints,
        };
        self.watched.fill(watching, self.watchdog.as_ref());
    }

    /// Stops the hints, ending an invoke that is up.
    fn stop(&mut self) {
        // It draws on the overlays and grabs through the hook, which go now.
        self.cancel_calibration("hints stopped");
        let stopped = self
            .running
            .as_mut()
            .and_then(|r| self.invoke.stop(&mut r.engine));
        if let Some(f) = stopped {
            self.log_invoke(f);
        }
        if let Some(mut r) = self.running.take() {
            // Before the overlays, which wait for their graphics drivers: one
            // may hang, and with the hook gone the hotkey can't grab the
            // keyboard meanwhile. The watchdog's handles go here too, as one
            // reaches the overlays' threads.
            self.watched
                .stop_keyboard(&mut r.engine.parts_mut().keyboard);
            let vision = r.vision.take();
            let trying = r.vision_down.take().and_then(|d| d.trying);
            let a11y = r.a11y.clone();
            drop(r);
            drop_waiting(&self.hook_rx);
            // Its capture threads take up to a second to end, which the main
            // thread shouldn't wait for. Its loop holds the accessibility
            // provider until then, so a start right after this runs beside
            // the old provider for that long (D-059). A loop that panicked
            // holds it no more, so it goes with it here: its end waits for
            // its worker's UI Automation call. A try to start vision holds the
            // provider too, until it is done.
            if vision.is_some() || trying.is_some() {
                // In this order. The try isn't joined: a GPU driver may keep it
                // for long, and quitting waits for this thread. One under way
                // drops what it comes to itself.
                self.end_aside("hootkey-vision-stop", (a11y, vision, trying));
            }
        }
    }

    /// Drops `what` on a thread of its own, named `name`.
    fn end_aside(&mut self, name: &str, what: impl Send + 'static) {
        self.stopping.retain(|h| !h.is_finished());
        let spawned = thread::Builder::new()
            .name(name.into())
            .spawn(move || drop(what));
        // If it couldn't spawn, it was dropped here instead.
        if let Ok(h) = spawned {
            self.stopping.push(h);
        }
    }

    /// Waits for what is being dropped.
    fn join_stopping(&mut self) {
        for h in self.stopping.drain(..) {
            let _ = h.join();
        }
    }

    /// Every second, while vision couldn't start with the hints or not on every
    /// monitor: takes what a try came to, or begins one that is due
    /// ([`crate::vision_tries`]). Vision that runs goes on, and gets the
    /// monitors it is without from a try that could open them. A try makes GPU
    /// devices, and in a driver update that may take long, so it runs on a
    /// thread of its own and the hotkey doesn't wait for it. While hints are
    /// up or the hotkey was just pressed, all of it waits: the engine keeps one
    /// vision from a show to its hide.
    fn follow_vision(&mut self) {
        let wanted =
            self.measure || (self.settings.vision != VisionMode::Off && !self.vision_paused);
        let Some(r) = &mut self.running else {
            return;
        };
        if r.engine.is_showing() || r.engine.parts().keyboard.is_grabbed() {
            return;
        }
        let Some(down) = &mut r.vision_down else {
            return;
        };
        let now = Instant::now();
        let tried = match &down.trying {
            Some(t) if !t.is_finished() => return,
            Some(_) => down.trying.take().map(|t| {
                t.join()
                    .unwrap_or_else(|_| Err("the try panicked, as exits.jsonl says".into()))
            }),
            None if down.tries.begin(now, wanted) => {
                let measure = self.measure.then_some(&self.seen_tx);
                // Closed until it is taken over, as vision may be paused by
                // then. Parked would let the devices go that it just made.
                let start = VisionStart::new(&r.engine, &r.a11y, Capture::Closed, measure);
                let missing = r.vision.as_ref().map(Vision::missing);
                let spawned = thread::Builder::new()
                    .name("hootkey-vision-start".into())
                    .spawn(move || match missing {
                        None => start.start().map(Tried::Started),
                        Some(ids) => start.open(&ids).map(Tried::Opened),
                    });
                match spawned {
                    Ok(t) => {
                        down.trying = Some(t);
                        None
                    }
                    Err(e) => Some(Err(format!("starting a thread: {e}"))),
                }
            }
            None => None,
        };
        let failed = down.tries.failures();
        match tried {
            None => return,
            Some(Ok(Tried::Started(v))) => {
                r.engine.set_vision(Arc::new(v.handle()));
                r.vision = Some(v);
                let mode = self.settings.vision;
                tracing::info!(
                    ?mode,
                    measure = self.measure,
                    failed,
                    "vision started after all"
                );
            }
            Some(Ok(Tried::Opened(opened))) => {
                // A try opens monitors only for a vision that runs.
                let Some(v) = &mut r.vision else {
                    return;
                };
                for o in opened {
                    let monitor = o.monitor().0;
                    // Closed until the power policy says, below.
                    match v.add(o, Capture::Closed) {
                        Ok(()) => tracing::info!(monitor, failed, "vision has it after all"),
                        Err(e) => tracing::warn!(monitor, "vision couldn't take it: {e}"),
                    }
                }
            }
            Some(Err(e)) => {
                if let Some(failed) = down.tries.failed(now) {
                    let runs = r.vision.is_some();
                    tracing::warn!(
                        failed,
                        runs,
                        "vision still can't start on every monitor, trying again: {e}"
                    );
                }
                return;
            }
        }
        if r.vision.as_ref().is_some_and(|v| v.missing().is_empty()) {
            r.vision_down = None;
        } else {
            down.tries.failed(now);
        }
        self.apply_power(false);
    }

    /// Switches capture and the background loop as the power policy says
    /// ([`hootkey_engine::power`]). `invoking`: the hotkey was just pressed.
    fn apply_power(&mut self, invoking: bool) {
        let Some(r) = &self.running else {
            return;
        };
        let Some(vision) = &r.vision else {
            return;
        };
        let now = Timestamp::now();
        let inputs = PowerInputs {
            mode: if self.vision_paused {
                VisionMode::Off
            } else {
                self.settings.vision
            },
            battery_saver: BATTERY_SAVER.load(Ordering::Relaxed),
            // The Mac's: nothing here says either.
            hot: false,
            away: false,
            capture_allowed: true,
            measuring: self.measure,
            input_idle: sys::input_idle(),
            fullscreen: r
                .fullscreen
                .map(|(m, since)| (m, now.duration_since(since))),
            invoking: invoking || r.engine.is_showing(),
        };
        vision::apply_power(vision, &inputs);
    }

    fn hook_event(&mut self, e: HookEvent) {
        if self.calibration_input(e) {
            return;
        }
        // Capture opens where it was closed or parked before the invoke, so
        // the image it brings back is there for the next one: the first
        // after a park comes 20–70 ms later, after this one's deadline. It
        // also opens after a minute without input, whether or not the
        // swallowed hotkey counts as input.
        if matches!(e, HookEvent::Hotkey { .. }) {
            self.apply_power(true);
        }
        let Some(r) = self.running.as_mut() else {
            return;
        };
        // Before the invoke, so that another window coming to the front
        // while it runs ends its hints too.
        let front = matches!(e, HookEvent::Hotkey { .. })
            .then(foreground_window)
            .flatten();
        let result = r.engine.handle(e);
        let now = Timestamp::now();
        if matches!(result, Ok(Outcome::Shown { .. } | Outcome::NothingToHint))
            && let Some(stats) = r.engine.last_invoke()
        {
            self.invoke.start(pending(stats, r, front, now));
        }
        let target = match &result {
            // For a stale one, where the click would have gone, and what is
            // there now.
            Ok(Outcome::Clicked { at, .. } | Outcome::Stale { at }) => {
                target(r.engine.monitors(), *at)
            }
            Ok(Outcome::NothingToHint) => {
                tracing::info!("hotkey: nothing to hint");
                Target::default()
            }
            Ok(_) => Target::default(),
            Err(e) => {
                tracing::warn!("invoke failed: {e}");
                Target::default()
            }
        };
        if let Some(outcome) = self.invoke.handled(&result)
            && let Some(f) = self.invoke.finish(outcome, now, target)
        {
            self.log_invoke(f);
        }
    }

    /// Takes down hints that are up, and ends their invoke with `outcome`.
    /// False if none were up.
    fn take_down(&mut self, outcome: Ending) -> bool {
        let down = self
            .running
            .as_mut()
            .and_then(|r| self.invoke.take_down(&mut r.engine, outcome));
        let was_up = down.is_some();
        if let Some(f) = down {
            self.log_invoke(f);
        }
        was_up
    }

    /// Logs an invoke that ended, and appends its line to `invokes.jsonl`.
    fn log_invoke(&mut self, ended: Finished<Kept>) {
        let Finished { record, kept } = ended;
        tracing::info!(
            exe = %record.exe,
            hints = record.hints,
            monitor = record.monitor,
            by = kept.choice.by.name(),
            vision_hints = record.vision_hints,
            vision_dropped_hints = record.vision_dropped_hints,
            t1_ms = record.t1_ms.map(|t| format!("{t:.1}")),
            t2_ms = record.t2_ms.map(|t| format!("{t:.1}")),
            outcome = record.outcome.to_string(),
            "invoke"
        );
        self.invokes
            .write(&record.to_line_with(&ChoiceRecord::new(&kept.choice)));
    }

    /// Suspends the overlay on a monitor where a full-screen app is in
    /// front (D-011), and brings it back after. Explorer's windows are never
    /// one: Alt-Tab and Task View are Explorer's, and M1 took Alt-Tab for a
    /// full-screen app.
    fn check_fullscreen(&mut self) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        let was = r.fullscreen.map(|(m, _)| m);
        let found = fullscreen_monitor(r.engine.monitors());
        if found.as_ref().map(|(m, _)| *m) == was {
            return;
        }
        let found = found.and_then(|(m, class)| {
            let exe = foreground_exe().unwrap_or_default();
            (!exe.eq_ignore_ascii_case("explorer.exe")).then_some((m, exe, class))
        });
        let now = found.as_ref().map(|(m, ..)| *m);
        if now == was {
            return;
        }
        let overlay = &r.engine.parts().overlay;
        if let Some(m) = was {
            let _ = overlay.set_suspended(m, false);
        }
        if let Some(m) = now {
            let _ = overlay.set_suspended(m, true);
        }
        match &found {
            Some((m, exe, class)) => {
                tracing::info!(monitor = m.0, %exe, %class, "a full-screen app is in front");
            }
            None => tracing::info!("no full-screen app in front any more"),
        }
        r.fullscreen = now.map(|m| (m, Timestamp::now()));
        // Calibration's dot or report would stay over it, which D-011's
        // pass for an invoke doesn't cover, and its samples would be for a
        // dot the app may hide.
        if now.is_some() && self.calibrate.is_some() {
            self.cancel_calibration("a full-screen app came to the front");
        }
    }

    /// Every second. Also hints that couldn't start, now and then
    /// ([`crate::starts`]).
    fn tick(&mut self) {
        // A hook whose callback panicked tells nobody that it let go.
        self.released();
        self.watch_session();
        self.follow_lock();
        // Not on a lock screen: `start` keeps them off there.
        if self.starts.again(Instant::now()) {
            self.start();
        }
        self.check_fullscreen();
        self.follow_vision();
        self.apply_power(false);
        // The time since the last input, and what gaze is doing now.
        self.follow_sleep();
        self.show_state();
    }

    /// Registers for the session's lock and unlock, then reads whether it is
    /// locked now: a lock before the registration is read, and one after it
    /// is reported. Windows can refuse the registration early at sign-in,
    /// before Remote Desktop Services is up, and the read can find the state
    /// unknown. Until both have worked, or a change was reported since the
    /// registration, this runs each tick, so the state is read every second.
    /// Then it does nothing.
    fn watch_session(&mut self) {
        let was_registered = self.session.is_some();
        if was_registered && LOCK_KNOWN.load(Ordering::Relaxed) {
            return;
        }
        if !was_registered {
            match self.window.watch_session() {
                Ok(watch) => self.session = Some(watch),
                Err(e) => {
                    if self.session_failures == 0 {
                        tracing::warn!(
                            "can't watch for the session's lock yet, so it is read every second: {e}"
                        );
                    }
                    self.session_failures += 1;
                }
            }
        }
        let locked = sys::session_locked();
        if let Some(locked) = locked {
            LOCKED.store(locked, Ordering::Relaxed);
        }
        // Not known before the registration: a change after this read
        // wouldn't be reported.
        LOCK_KNOWN.store(
            locked.is_some() && self.session.is_some(),
            Ordering::Relaxed,
        );
        if !was_registered && self.session.is_some() {
            tracing::info!(
                ?locked,
                failed_tries = self.session_failures,
                "watching the session's lock"
            );
        }
        self.follow_lock();
    }

    /// Nothing runs while the session is locked, and it starts again once
    /// unlocked (D-048). With `uiAccess` the overlay is drawn over the lock
    /// screen and the hook sees the keys typed there, so the hotkey mustn't
    /// grab them. The default build does the same.
    fn follow_lock(&mut self) {
        let locked = LOCKED.load(Ordering::Relaxed);
        if locked == self.locked {
            return;
        }
        self.locked = locked;
        if locked {
            self.stop();
            tracing::info!("the session is locked; hints are off until it is unlocked");
        } else {
            tracing::info!("the session is unlocked");
            self.start();
        }
        self.feed_gaze();
    }

    /// Another app came to the front, and a taskbar may have come above the
    /// overlays with it (D-023). Its place in the z-order changes only after
    /// this, so the overlays are raised half a second later.
    fn foreground_changed(&mut self) {
        self.end_on_another_front();
        self.check_fullscreen();
        self.apply_power(false);
        self.window.set_timer(TIMER_RAISE, 500);
    }

    /// Hints up sit on a screen that changed once another top-level window
    /// is in front than when they showed, so they go (D-064). One that comes
    /// to the front again, as some apps do, changes nothing.
    fn end_on_another_front(&mut self) {
        let Some(r) = &self.running else {
            return;
        };
        let then = self.invoke.pending().map(|p| p.kept.front);
        if !r.engine.is_showing() || then.is_none_or(|f| f == foreground_window()) {
            return;
        }
        self.take_down(Ending::App);
    }

    /// Off the hotkey path, so that the next show needn't raise them.
    fn raise_overlays(&mut self) {
        if let Some(r) = &self.running {
            r.engine.parts().overlay.raise_if_covered();
        }
    }

    /// Docking, undocking, resolution and scale changes, and light or dark
    /// mode: the tray icon follows the taskbar. Hints that couldn't start
    /// are tried again too ([`displays::starts_again`]), and so is vision that
    /// couldn't, at the next tick, if the hints stay.
    fn display_changed(&mut self) {
        self.tray.redraw();
        if let Some(down) = self.running.as_mut().and_then(|r| r.vision_down.as_mut()) {
            down.tries.displays_changed(Instant::now());
        }
        let Ok(now) = monitors() else {
            return;
        };
        let drawn_on = self.running.as_ref().map(|r| r.engine.monitors());
        if displays::starts_again(drawn_on, &now, !self.paused && !self.locked) {
            let monitors = now.len();
            if drawn_on.is_some() {
                tracing::info!(monitors, "the displays changed; restarting hints");
            } else {
                // Nothing to compare with, so they may be the same.
                tracing::info!(monitors, "the hints weren't running; trying them again");
            }
            self.stop();
            self.start();
        }
        if self.running.is_none() {
            self.monitors_changed_unrun(&now);
        }
    }

    fn log_walks(&mut self) {
        for r in self.walks_rx.try_iter() {
            self.walk_stats.add(&r);
        }
        self.walk_stats.log_and_clear();
    }

    /// What vision did in the last minute: counts and times only.
    fn log_vision(&self) {
        let Some(r) = self.running.as_ref() else {
            return;
        };
        let g = r.a11y.take_gap_stats();
        let Some(v) = r.vision.as_ref() else {
            return;
        };
        vision::log_minute(v, g.composed, g.time);
    }

    /// Restarts the hints if accessibility's worker or a thread of vision's
    /// panicked, or has the tray say so ([`crate::workers`]). If such a
    /// restart fails, [`App::tick`] tries again.
    fn check_workers(&mut self) {
        let Some(r) = &mut self.running else {
            return;
        };
        let accessibility = r.a11y.worker_panicked();
        let vision = r.vision.as_ref().is_some_and(Vision::thread_panicked);
        if !accessibility && !vision {
            return;
        }
        // A restart would take them down, and the rest of a label would go to
        // the app in front. The grab says it from the hotkey on, before the
        // engine has heard of the press. The next minute does it.
        let grabbed = r.engine.parts().keyboard.is_grabbed();
        if r.engine.is_showing() || grabbed || self.calibrate.is_some() {
            return;
        }
        match self.restarts.panicked(Instant::now()) {
            Next::Restart => {
                tracing::error!(
                    accessibility,
                    vision,
                    "a worker panicked, as exits.jsonl says; restarting hints"
                );
                self.stop();
                self.start();
            }
            Next::Show => {
                if !r.worker_panicked {
                    tracing::error!(
                        accessibility,
                        vision,
                        "a worker panicked again soon after a restart, so the next one waits"
                    );
                }
                r.worker_panicked = true;
                self.show_state();
            }
        }
    }

    /// Once a minute: the walk summary, that this run is still alive, whether
    /// the workers are, and the calibration again if its last check may be out
    /// of date ([`crate::gaze::check_again`]).
    fn minute(&mut self) {
        self.log_walks();
        self.log_vision();
        log_traffic(&sys::take_traffic());
        if let Some(run) = &mut self.run_file
            && let Err(e) = run.alive(exits::unix_ms())
        {
            tracing::warn!("can't update run.json: {e}");
        }
        self.check_workers();
        self.check_gaze();
        let status = self.gaze.as_ref().map(|g| g.read().status);
        if crate::gaze::check_again(self.gaze_check.as_ref(), status) {
            self.check_calibration();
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

/// What reached the main thread's windows in the last minute: messages by
/// number (`WM_TIMER` is 0x0113, `WM_APP` 0x8000 on, registered ones 0xC000
/// on), the most frequent first.
fn log_traffic(t: &sys::Traffic) {
    let top = |m: &std::collections::HashMap<u32, u32>| {
        let mut all: Vec<_> = m.iter().map(|(&msg, &n)| (n, msg)).collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        let total: u32 = all.iter().map(|&(n, _)| n).sum();
        let top = all
            .iter()
            .take(5)
            .map(|(n, msg)| format!("0x{msg:04X} x{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        (total, top)
    };
    let (posted, posted_top) = top(&t.posted);
    let (sent, sent_top) = top(&t.sent);
    tracing::info!(
        posted,
        posted_top = %posted_top,
        sent,
        sent_top = %sent_top,
        foreground = t.foreground,
        "main thread in the last minute"
    );
}

/// What the app window is told, on the main thread.
fn on_message(window: AppWindow, message: Message) {
    match message {
        Message::Wake => {
            with_app(App::pump);
        }
        Message::Quit => {
            let quit = |app: &mut App| {
                app.quit_why = "asked by `hootkey quit`";
                app.command(Command::Quit);
            };
            if !with_app(quit) {
                // To try again.
                let _ = window.quit();
            }
        }
        // Answered here, not in the app: the main thread is alive while a
        // nested loop has it.
        Message::Beat => watched::answer(),
        #[cfg(feature = "stall")]
        Message::Stall => stall(),
        #[cfg(feature = "device-loss")]
        Message::LoseDevice => {
            with_app(|app| {
                if let Some(r) = &app.running {
                    r.engine.parts().overlay.lose_devices();
                }
            });
        }
        Message::Timer(TIMER_TICK) => {
            with_app(App::tick);
        }
        Message::Timer(TIMER_WALKS) => {
            with_app(App::minute);
        }
        Message::Timer(TIMER_RAISE) => {
            window.kill_timer(TIMER_RAISE);
            with_app(App::raise_overlays);
        }
        Message::Timer(TIMER_CALIBRATE) => {
            with_app(App::calibration_tick);
        }
        Message::Timer(TIMER_NOTE) => {
            with_app(App::close_calibration_note);
        }
        Message::Timer(TIMER_NOTE_DRAWN) => {
            window.kill_timer(TIMER_NOTE_DRAWN);
            with_app(App::check_calibration_note);
        }
        Message::Timer(TIMER_DISPLAY) => {
            window.kill_timer(TIMER_DISPLAY);
            if !with_app(App::display_changed) {
                window.set_timer(TIMER_DISPLAY, 500);
            }
        }
        Message::Timer(_) => {}
        // Docking sends several in a row: act once they stop.
        Message::Displays => {
            DISPLAY_MESSAGES.fetch_add(1, Ordering::SeqCst);
            window.set_timer(TIMER_DISPLAY, 500);
        }
        Message::Colours => window.set_timer(TIMER_DISPLAY, 500),
        // Signing out, shutting down or restarting: Windows may end the
        // process as soon as this returns.
        Message::EndSession(true) => {
            with_app(|app| {
                app.record_end("Windows ended the session");
                tracing::info!("Windows is ending the session");
            });
        }
        Message::EndSession(false) => {}
        Message::BatterySaver(on) => {
            let was = BATTERY_SAVER.swap(on, Ordering::Relaxed);
            if was != on {
                tracing::info!(on, "battery saver");
            }
            // If the app is busy, the next tick applies it.
            with_app(|app| app.apply_power(false));
        }
        Message::Locked(locked) => {
            LOCKED.store(locked, Ordering::Relaxed);
            LOCK_KNOWN.store(true, Ordering::Relaxed);
            // If the app is busy, the next tick applies it.
            with_app(App::follow_lock);
        }
        // Gaze closes the camera before the computer sleeps, and a
        // calibration ends. Hints and vision are left as they are.
        Message::Asleep(asleep) => {
            if ASLEEP.swap(asleep, Ordering::Relaxed) != asleep {
                tracing::info!(asleep, "the computer is going to sleep, or woke");
            }
            // If the app is busy, the next tick applies it.
            with_app(App::follow_sleep);
        }
    }
}

/// Another app came to the front.
fn on_foreground() {
    with_app(App::foreground_changed);
}

/// Asks a running Hootkey to quit, as its tray menu would. `Ok(false)` if
/// none is running.
pub fn quit_running() -> Result<bool, String> {
    match AppWindow::find() {
        Some(window) => window.quit().map(|()| true),
        None => Ok(false),
    }
}

/// How long `hootkey stall` holds the main thread, with the `stall` feature.
#[cfg(feature = "stall")]
pub const STALL: std::time::Duration = std::time::Duration::from_secs(20);

/// Asks a running Hootkey to hold its main thread for [`STALL`], as a hung
/// one would. `Ok(false)` if none is running.
#[cfg(feature = "stall")]
pub fn stall_running() -> Result<bool, String> {
    match AppWindow::find() {
        Some(window) => window.stall().map(|()| true),
        None => Ok(false),
    }
}

/// The `stall` feature: `hootkey stall` holds the main thread for [`STALL`],
/// to see the watchdog give back the keyboard and hide the hints (D-073).
#[cfg(feature = "stall")]
fn stall() {
    tracing::warn!(
        seconds = STALL.as_secs(),
        "`hootkey stall`: holding the main thread"
    );
    thread::sleep(STALL);
    tracing::info!("the main thread goes on after `hootkey stall`");
}

/// Asks a running Hootkey to lose its overlays' GPU devices, as a GPU reset
/// would: each is to come back with the next hints, or once another app comes
/// to the front (#83). `Ok(false)` if none is running.
#[cfg(feature = "device-loss")]
pub fn lose_device_running() -> Result<bool, String> {
    match AppWindow::find() {
        Some(window) => window.lose_device().map(|()| true),
        None => Ok(false),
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
    let (_log, log_note) = logging::init(&paths.logs, &settings.log);
    let token = sys::token();
    let (integrity, ui_access) = match &token {
        Ok(t) => (t.integrity_name(), t.ui_access),
        Err(_) => ("?", false),
    };
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        integrity,
        ui_access,
        "Hootkey starting"
    );
    if let Err(e) = &token {
        tracing::warn!("can't read this process's token: {e}");
    }
    let notes: Vec<String> = notes.into_iter().chain(log_note).collect();
    config::log_notes(&notes);
    let config_problem = config::summary(&notes, tray::PROBLEM_MAX);
    // Above medium, with `uiAccess` or as administrator, Windows drops what
    // medium processes send this one (UIPI): `hootkey quit`, and Explorer's
    // clicks on the tray icon (D-048).
    let above_medium = token.is_ok_and(sys::Token::above_medium);

    let Some(_instance) = sys::single_instance() else {
        tracing::info!("Hootkey is already running; this one quits");
        return ExitCode::SUCCESS;
    };
    // Only for the one instance that runs: these files are its record.
    let exits_path = paths.exits();
    exits::install_panic_hook(exits_path.clone());
    let run_file = exits::begin_run(&paths);
    let window = match AppWindow::create() {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("couldn't create the app window: {e}");
            end_run(run_file, "couldn't create the app window");
            return ExitCode::FAILURE;
        }
    };
    WINDOW.with(|w| w.set(window));
    if above_medium && let Err(e) = window.let_quit_through() {
        tracing::warn!("`hootkey quit` can't reach this Hootkey: {e}");
    }

    let (commands_tx, commands) = channel();
    let tray = match Tray::new(commands_tx, move || window.wake()) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("couldn't create the tray icon: {e}");
            end_run(run_file, "couldn't create the tray icon");
            return ExitCode::FAILURE;
        }
    };
    if above_medium && let Err(e) = tray.let_clicks_through() {
        tracing::warn!("clicks on the tray icon can't reach this Hootkey: {e}");
    }
    let (hook_tx, hook_rx) = channel();
    let (presented_tx, presented_rx) = channel();
    let (walks_tx, walks_rx) = channel();
    let (seen_tx, seen_rx) = channel();
    let (checks_tx, checks_rx) = channel();
    // Before the first start, whose hook wakes it.
    let watched = watched::Slot::default();
    let watchdog = watched::start(exits_path, watched.clone(), window);
    #[cfg(feature = "stall")]
    tracing::warn!("built with the stall feature: `hootkey stall` holds the main thread");
    #[cfg(feature = "device-loss")]
    tracing::warn!(
        "built with the device-loss feature: `hootkey lose-device` loses the overlays' devices"
    );
    let invokes = Lines::new(paths.invokes());
    let mut app = App {
        window,
        paths,
        settings,
        tray,
        commands,
        hook_tx,
        hook_rx,
        presented_tx,
        walks_tx,
        walks_rx,
        measure,
        seen_tx,
        running: None,
        paused: false,
        locked: false,
        session: None,
        session_failures: 0,
        vision_paused: false,
        stopping: Vec::new(),
        problem: None,
        config_problem,
        invoke: Lifecycle::new(presented_rx, seen_rx),
        invokes,
        walk_stats: WalkStats::default(),
        run_file,
        quit_why: "",
        gaze: None,
        gaze_restarts: Restarts::default(),
        gaze_waits: false,
        gaze_problem: None,
        gaze_unsaved: None,
        calibrate: None,
        gaze_check: None,
        checks_tx,
        checks_rx,
        checks: 0,
        watched,
        watchdog,
        restarts: Restarts::default(),
        starts: Starts::default(),
    };
    // Before the first start, so Hootkey never starts on a locked session.
    app.watch_session();
    app.start();
    // After the start, so that gaze has the monitors before it opens the
    // camera. It hands the engine its reads.
    app.apply_gaze();
    app.show_state();
    APP.with(|a| *a.borrow_mut() = Some(app));

    window.set_timer(TIMER_TICK, 1000);
    window.set_timer(TIMER_WALKS, 60_000);
    let battery_saver = window
        .watch_battery_saver()
        .inspect_err(|e| tracing::warn!("can't watch battery saver: {e}"))
        .ok();
    let foreground = sys::watch_foreground();
    let sent = sys::watch_sent();
    if sent.is_none() {
        tracing::warn!("can't count the messages sent to the main thread");
    }
    sys::message_loop();
    drop(sent);
    drop(foreground);
    drop(battery_saver);

    if let Some(mut app) = APP.with(|a| a.borrow_mut().take()) {
        app.stop();
        app.join_stopping();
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
