// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac app (M3 step 6): AppKit's run loop with the menu bar item and the
//! window that asks for permissions and, once Accessibility is on, the engine
//! with its four backends: the event tap ([`MacKeyboard`]), the accessibility
//! worker ([`MacA11y`]), one overlay panel per display ([`MacOverlay`]) and
//! clicks ([`MacInjector`]). Beside it runs vision's loop, unless the config
//! says `vision = "off"`: a capture stream per display ([`MacCapture`]) and
//! one worker, switched as the power policy says ([`App::apply_power`]). Also
//! one Hootkey at a time, its config, logs, invoke lines and run record,
//! `--measure`, the watchdog, and a normal quit from the menu, `hootkey
//! quit`, Ctrl+C, or macOS, as when the user logs out ([`end`]).
//!
//! Everything here runs on the main thread. Key events, menu commands,
//! signals, the watchdog's questions and the once-a-second check reach the
//! app through the main dispatch queue. The tap's waker queues a block for
//! each key event it reports, and unparks the watchdog, so that a grab is
//! watched at the busy pace at once.
//!
//! The accessibility worker is kept when the engine starts again after a
//! reload, a display change or a panic of vision's, since a new one walks
//! every window again and wakes Chrome's trees. Pausing, losing
//! Accessibility, its own panic and quitting end it, on a thread of its own:
//! it takes up to the messaging timeout.
//!
//! Vision needs Screen Recording, which is asked for once, and looked for
//! while it may come on ([`recording`]). Without it the streams stay
//! stopped, the hints are accessibility's alone, and the menu says so. A
//! stop from macOS's recording indicator counts as "Pause vision": vision
//! stays off until the menu switches it on again, or Hootkey restarts.
//!
//! What else switches vision (M3.md, the power table): Low Power Mode, heat,
//! a lock and the displays' sleep come as notifications ([`power`]),
//! full-screen apps and the time since the last input are looked at once a
//! second, and "Pause vision" is in the menu.
//!
//! "Calibrate camera" in the menu calibrates the camera for gaze on the
//! hints' panels, with the gaze thread ([`calibrate`]). "Camera" switches
//! gaze: the display you face gets the shortest labels ([`gaze`]).

mod calibrate;
mod gaze;

use std::cell::RefCell;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use hootkey_a11y::mac::{
    Composed, Config as A11yConfig, MacA11y, WalkReport, exe_of, front_exe, seconds_since_input,
};
use hootkey_capture::mac::{self as capture, MacCapture};
use hootkey_capture::{Capture, Refusal};
use hootkey_core::{GlobalPoint, Monitor, MonitorId, Scale, Timestamp};
use hootkey_engine::power::{PowerInputs, VisionMode};
use hootkey_engine::vision::{Options as VisionOptions, Params as VisionParams, Vision};
use hootkey_engine::{Action, Choice, Engine, InvokeStats, Outcome, Parts};
use hootkey_gaze::{Check, Gaze, GazeReader};
use hootkey_input::mac::{
    Access, ClickSeen, ClickWatch, GrabRelease, MacInjector, MacKeyboard, MacLayout, TapState,
    accessibility, secure_input,
};
use hootkey_input::{HookEvent, InputError, KeyboardGrab, KeyboardLayout, macremap};
use hootkey_overlay::mac::{MacOverlay, monitors};
use hootkey_overlay::{Presented, label_texts};
use hootkey_vision::ClassicDetector;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventModifierFlags, NSEventType,
};
use objc2_foundation::NSPoint;
use tracing_appender::non_blocking::WorkerGuard;

use self::calibrate::Calibrate;
use self::gaze::Asked;
use super::access::{AccessWindow, Answer};
use super::clicks::{self, Checks};
use super::displays::{SETTLE, Settle};
use super::front::{self, Front};
use super::guard::{self, Guard};
use super::hint_dump;
use super::measure::Measure;
use super::menu::{Command, MenuBar, State};
use super::notified::Watch;
use super::power::{self, Change, Power};
use super::recording::{self, Asks, Recording};
use super::walks::{WalkStats, what_name};
use super::watched::{self, Slot, Watching};
use super::{qos, signals, timer};
use crate::config::{self, Settings};
use crate::displays::starts_again;
use crate::exits::{self, RunFile};
use crate::invokes::{ChoiceRecord, Composing, Ending, Invoke, Lines, MarkerSeen, Target};
use crate::lifecycle::{Finished, Lifecycle, Pending, drop_waiting};
use crate::paths::Paths;
use crate::starts::Starts;
use crate::workers::{Next, Restarts};
use crate::{instance, logging, vision};

type MacEngine =
    Engine<Arc<MacA11y>, MacInjector, MacOverlay, MacKeyboard, Option<GazeReader>, MacLayout>;

/// Labels this long or shorter get their glyphs made before the first show.
const LABEL_LEN_WARMED: usize = 3;

/// How long after the hints are taken down a captured frame may still show
/// them. The window server puts the hide on screen some frames after the
/// call, not at the next refresh as on Windows: up to 130 ms in 927 hides
/// (D-n8e97). On a still screen no frame comes after this, and vision waits
/// for the engine's `hide_timeout`, 250 ms.
const HIDE_MARGIN: Duration = Duration::from_millis(150);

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

/// The tap's events, from the main queue. If the app is busy further up
/// the main thread's stack, it tries again a moment later; the events wait
/// in their channel.
fn pump() {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                app.pump();
            }
        }
        Err(_) => {
            let when = DispatchTime::NOW.time(1_000_000);
            let _ = DispatchQueue::main().after(when, pump);
        }
    });
}

/// Writes the click invoke lines whose wait for their events is over, as
/// `pump` does: a moment later if the app is busy.
fn settle() {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                app.settle_clicks(false);
            }
        }
        Err(_) => {
            let when = DispatchTime::NOW.time(1_000_000);
            let _ = DispatchQueue::main().after(when, settle);
        }
    });
}

/// While the hints can work: the engine, which owns the tap and the panels,
/// the provider, vision, and with `--measure` the marker's watch.
struct Running {
    engine: MacEngine,
    a11y: Arc<MacA11y>,
    /// `None` with `vision = "off"`, or if it couldn't start.
    vision: Option<Vision>,
    /// The tap's grab, to tell when something other than the engine ended
    /// it: the watchdog, or Accessibility going.
    grab: GrabRelease,
    measure: Option<Measure>,
    /// Reports whether Hootkey's clicks reached an app.
    _clicks: Option<ClickWatch>,
    /// Times macOS had switched the tap off, as last logged.
    tap_off_logged: u64,
    /// The display a full-screen app is in front on, since when.
    fullscreen: Option<(MonitorId, Timestamp)>,
    /// A worker panicked too soon after the last restart for it, so the menu
    /// bar says so ([`App::check_workers`]).
    worker_panicked: bool,
}

/// What is kept with an invoke while its hints are up.
struct Kept {
    /// What was composed at its hotkey.
    composed: Option<Arc<Composed>>,
    /// What chose its display, for its line (M4's step 12).
    choice: Choice,
}

/// The invoke `stats` describes, just handled by `r`, from what is in front
/// `now`. What was composed at its hotkey is kept with it.
fn pending(stats: InvokeStats, r: &Running, now: Timestamp) -> Pending<Kept> {
    let invoke = Invoke::new(stats, now, front_exe);
    let composed = r.a11y.last_composed();
    Pending {
        invoke,
        composing: composed.as_deref().map(|c| Composing {
            list: c.list_time,
            compose: c.compose_time,
            occluded: None,
            unwalked: c.unwalked,
        }),
        vision: r.vision.as_ref().is_some_and(Vision::hotkey),
        kept: Kept {
            composed,
            choice: stats.choice,
        },
    }
}

struct App {
    mtm: MainThreadMarker,
    paths: Paths,
    settings: Settings,
    /// Made once the run loop runs, as tray-icon asks.
    menu: Option<MenuBar>,
    access: AccessWindow,
    /// What the window asks for now: nothing while it's away.
    asks: Asks,
    /// What Hootkey may control, as last logged: some apps only is off too.
    allowed: Access,
    settle: Settle,
    _displays: Watch,
    /// Another app or Space coming to the front ends the hints (D-064).
    _front: front::Watch,
    _power: power::Watch,
    power: Power,
    /// The menu's "Pause vision", or a stop from macOS's recording indicator.
    vision_paused: bool,
    state: State,
    /// Whether Hootkey may record the screen, as far as it knows.
    recording: Recording,
    /// When the tap last sent something: the hotkey, a key or a click while
    /// the hints were up.
    used: Option<Timestamp>,
    ticks: u64,
    run_file: Option<RunFile>,
    /// Writes what is left of the log when it is dropped, at the end.
    log: Option<WorkerGuard>,
    /// Why the app is quitting, for the log and the run file.
    quit_why: &'static str,
    /// `hootkey --measure`: log when hints are on screen (t2), and for the
    /// test driver that they are up, with the label keys typed so far.
    measure: bool,
    hook_tx: Sender<HookEvent>,
    hook_rx: Receiver<HookEvent>,
    presented_tx: Sender<Presented>,
    walks_tx: Sender<WalkReport>,
    walks_rx: Receiver<WalkReport>,
    seen_tx: Sender<MarkerSeen>,
    clicks_tx: Sender<ClickSeen>,
    clicks_rx: Receiver<ClickSeen>,
    /// Click invoke lines waiting for what reached the apps.
    checks: Checks,
    running: Option<Running>,
    /// The invoke whose hints are up, if any, with what was composed at its
    /// hotkey.
    invoke: Lifecycle<Kept>,
    /// "Save hints at each hotkey" is ticked: each hotkey's hints and the
    /// front window's elements are saved (`crate::dump`).
    save_hints: bool,
    /// A save is under way; a hotkey during it saves nothing.
    saving: Arc<AtomicBool>,
    invokes: Lines,
    walk_stats: WalkStats,
    /// What the watchdog checks, and its thread, which the tap's waker
    /// unparks.
    watched: Slot,
    watchdog: Option<Thread>,
    /// Providers and visions being ended.
    stopping: Vec<JoinHandle<()>>,
    /// Puts Caps Lock back if Hootkey ends without doing so (D-072).
    /// Started with the first remap, and again if it ended.
    caps_guard: Option<Guard>,
    /// Whether this run holds the instance lock. Without it another Hootkey
    /// may be running, whose remap a leftover scan could take for an ended
    /// run's, so neither the scan nor a remap is done.
    instance_held: bool,
    /// Restarts for a worker that panicked.
    restarts: Restarts,
    starts: Starts,
    /// Calibrating the camera, or its note on screen.
    calibrate: Option<Calibrate>,
    /// Counts calibration's changes: a timer set before the last one does
    /// nothing.
    calibration_n: u64,
    /// The gaze thread, from gaze's switch or the first calibration on.
    gaze: Option<Gaze>,
    /// Restarts of a gaze thread that panicked.
    gaze_restarts: Restarts,
    /// The last of them was too recent, so the next waits.
    gaze_waits: bool,
    /// What macOS is asking the user for the camera for.
    asking: Option<Asked>,
    /// Why macOS keeps the camera, once found this run: the menu says so.
    refusal: Option<gaze::Refusal>,
    /// Whether `gaze.json` fits the camera and these displays, once
    /// checked: the menu asks for a calibration while gaze is on.
    gaze_check: Option<Check>,
    /// Checks of `gaze.json` started, so only the newest one's answer counts.
    gaze_checks: u64,
    /// Why gaze is on and couldn't start, for the owl's dot.
    gaze_problem: Option<String>,
    /// Why the menu's last camera switch wasn't written to the config.
    gaze_unsaved: Option<String>,
    /// What the config's `gaze` says, as last read or written.
    file_gaze: bool,
}

/// Logs what was done with each remap of Caps Lock left over. Gives why, for
/// each that is still left.
fn log_leftovers(done: Vec<Result<String, String>>) -> Vec<String> {
    let mut left = Vec::new();
    for done in done {
        match done {
            Ok(what) => tracing::warn!("a remap of Caps Lock was left over: {what}"),
            Err(e) => left.push(e),
        }
    }
    left
}

/// The window an action went to, for its log line: its app, and whether it
/// is a window, a menu, the menu bar or the Dock.
fn target(a11y: &MacA11y, monitors: &[Monitor], at: GlobalPoint) -> Target {
    let monitor = monitors.iter().find(|m| m.to_local(at).is_some());
    // The same rounding as the click's.
    let window = a11y.window_at(at.x.round() as i32, at.y.round() as i32);
    let (exe, what) = window.unzip();
    Target {
        target_monitor: monitor.map(|m| m.id.0),
        target_exe: exe,
        target_class: what.map(|w| what_name(w).into()),
        ..Target::default()
    }
}

/// How long since the last input: macOS's `seconds`, none if that is no
/// number, or since Hootkey was last used at `used`. macOS doesn't count the
/// keys that Hootkey's tap swallows, so without `used` capture would park
/// between one hotkey and the next.
fn input_idle(seconds: f64, used: Option<Timestamp>, now: Timestamp) -> Duration {
    let system = Duration::try_from_secs_f64(seconds).unwrap_or_default();
    used.map_or(system, |t| system.min(now.duration_since(t)))
}

/// Capture of every display at its points (D-050), with vision's loop.
fn start_vision(engine: &MacEngine, a11y: &Arc<MacA11y>) -> Result<Vision, String> {
    let monitors = engine.monitors();
    let (on_worker_start, raise_worker) = qos::vision_worker();
    let options = VisionOptions {
        capture_scale: Some(Scale::new(1.0)),
        // As the power policy says, right after. Until then nothing is
        // captured, since vision may be paused.
        background: false,
        capture: Capture::Parked,
        on_worker_start: Some(on_worker_start),
        raise_worker: Some(raise_worker),
        params: VisionParams {
            hide_margin: HIDE_MARGIN,
            ..VisionParams::default()
        },
    };
    Vision::start(
        &MacCapture::new(monitors.to_vec()),
        monitors,
        a11y.clone(),
        Box::new(ClassicDetector::new(Default::default())),
        options,
        // `--measure` has streams of its own.
        |_| None,
    )
    .map_err(|e| e.to_string())
}

impl App {
    /// Once the run loop runs: the menu bar item, the window that asks for
    /// permissions if there is something to ask, and the hints if they can
    /// start.
    fn launch(&mut self) {
        let commands = |c: Command| {
            // Out of AppKit's menu handling first.
            DispatchQueue::main().exec_async(move || {
                with_app(|app| app.command(c));
            });
        };
        match MenuBar::new(commands, self.state) {
            Ok(menu) => {
                self.menu = Some(menu);
                self.show_camera();
            }
            Err(e) => {
                tracing::error!("couldn't create the menu bar item: {e}");
                self.quit("couldn't create the menu bar item");
                return;
            }
        }
        self.show_vision();
        self.follow_recording();
        let asks = Asks::at_launch(
            self.state.trusted,
            self.recording.on(),
            recording::asked(&self.paths.recording_asked()),
            self.settings.vision != VisionMode::Off,
        );
        self.ask_for(asks);
        self.start(None);
        // After the start, so that gaze has the displays before it opens the
        // camera.
        self.apply_gaze();
    }

    /// Shows the window for `asks`, unless there is nothing to ask.
    fn ask_for(&mut self, asks: Asks) {
        self.asks = asks;
        if asks.any() {
            self.access.show(asks, self.mtm);
        }
    }

    /// What the user did with the window. Either way, Screen Recording isn't
    /// asked for again if it was in it.
    fn answered(&mut self, answer: Answer) {
        tracing::info!(?answer, asks = ?self.asks, "the permissions window");
        if self.asks.recording
            && let Err(e) = recording::note_asked(&self.paths.recording_asked())
        {
            tracing::warn!("can't remember that Screen Recording was asked for: {e}");
        }
        match answer {
            Answer::Recording => {
                self.recording = self.recording.sent(Instant::now());
            }
            Answer::Closed => self.asks = Asks::default(),
        }
    }

    /// Takes out of the window what is on by now, and the window with the
    /// last of it.
    fn follow_window(&mut self) {
        let left = self.asks.left(self.state.trusted, self.recording.on());
        if left == self.asks {
            return;
        }
        self.asks = left;
        if left.any() {
            self.access.update(left, self.mtm);
        } else {
            self.access.hide();
        }
    }

    /// The menu's line for Screen Recording: while vision is wanted and
    /// lacks it.
    fn follow_recording(&mut self) {
        let needs_recording = self.wants_recording() && !self.recording.on();
        if needs_recording != self.state.needs_recording {
            self.set_state(State {
                needs_recording,
                ..self.state
            });
        }
    }

    /// Whether vision is on but for Screen Recording.
    fn wants_recording(&self) -> bool {
        self.settings.vision != VisionMode::Off && !self.vision_paused
    }

    /// Pauses vision if someone stopped its streams from macOS's recording
    /// indicator since the last look.
    fn follow_indicator(&mut self) {
        let refused = self
            .running
            .as_ref()
            .and_then(|r| r.vision.as_ref())
            .and_then(Vision::take_refused);
        // One refused for want of the permission is in `capture::allowed`.
        if refused == Some(Refusal::Stopped) && !self.vision_paused {
            tracing::info!(
                "vision was stopped from macOS's recording indicator, and stays paused until the menu switches it on"
            );
            self.vision_paused = true;
            self.show_vision();
        }
    }

    /// Looks at whether macOS lets Hootkey record the screen, and at whether
    /// someone stopped vision.
    fn look_at_recording(&mut self) {
        self.follow_indicator();
        let (on, now) = (capture::allowed(), Instant::now());
        let changed = on != self.recording.on();
        if changed {
            tracing::info!(on, "Screen Recording");
        }
        self.recording = self.recording.told(on, now);
        if changed && !on && !self.recording.look(now) {
            tracing::warn!(
                "macOS said that the screen can be captured, then refused a stream; vision stays off until the menu's Screen Recording line is used, or Hootkey restarts"
            );
        }
        if self.recording.look(now) && self.wants_recording() {
            // The answer is there by the next second.
            capture::look();
        }
        self.follow_recording();
    }

    fn a11y_config(&self) -> A11yConfig {
        A11yConfig {
            walks: Some(self.walks_tx.clone()),
            ..A11yConfig::default()
        }
    }

    /// Starts the hints, with `kept` as the provider if given, unless they
    /// run already, are paused, or Accessibility is off.
    fn start(&mut self, kept: Option<Arc<MacA11y>>) {
        if self.running.is_some() {
            return;
        }
        if self.state.paused || !self.state.trusted {
            if let Some(a11y) = kept {
                self.retire(a11y);
            }
            return;
        }
        let needs_remap = macremap::needs_remap(self.settings.hotkey);
        // Before the guard: one started now would share an unresolved
        // leftover's name if that run had this process's ID.
        if needs_remap && let Err(e) = self.resolve_leftovers() {
            if let Some(a11y) = kept {
                self.retire(a11y);
            }
            self.start_failed(&e);
            return;
        }
        if needs_remap && !self.caps_guard.as_mut().is_some_and(Guard::alive) {
            match Guard::spawn(&self.paths.caps_lock_remap()) {
                Ok(guard) => self.caps_guard = Some(guard),
                Err(e) => tracing::warn!(
                    "couldn't start the Caps Lock guard, so a crash would leave Caps Lock as F18 until the next start: {e}"
                ),
            }
        }
        let monitors = monitors(self.mtm);
        let a11y = match kept {
            Some(a11y) => {
                a11y.set_monitors(&monitors);
                Ok(a11y)
            }
            None => MacA11y::start(&monitors, self.a11y_config())
                .map(Arc::new)
                .map_err(|e| format!("accessibility: {e}")),
        };
        let built = a11y.and_then(|a11y| {
            self.watched
                .during(|| self.build(monitors, a11y.clone()))
                .inspect_err(|_| self.retire(a11y))
        });
        match built {
            Ok(r) => {
                self.starts.reset();
                self.running = Some(r);
                self.feed_gaze();
                self.check_calibration();
                self.show_camera();
                self.apply_power(false);
                self.set_state(State {
                    failed: false,
                    worker_panicked: false,
                    ..self.state
                });
                tracing::info!("hints are ready");
            }
            Err(e) => self.start_failed(&e),
        }
    }

    /// The hints couldn't start: [`App::tick`] tries again ([`Starts`]).
    fn start_failed(&mut self, why: &str) {
        if self.starts.failed(Instant::now(), why) {
            tracing::error!("couldn't start the hints, so they are tried again: {why}");
        } else {
            tracing::debug!("the hints still can't start: {why}");
        }
        self.set_state(State {
            failed: true,
            ..self.state
        });
    }

    /// Before each remap and its guard: puts back what other runs left,
    /// since the start's scan too, as an example may have left one since,
    /// and refuses the remap while any is left. Until this run's first guard
    /// starts, a file with its process ID is an earlier run's; after, it's
    /// this run's, and skipped. A hotkey without Caps Lock doesn't come here.
    fn resolve_leftovers(&self) -> Result<(), String> {
        if !self.instance_held {
            return Err(
                "keyboard tap: without the instance lock, another Hootkey may be remapping Caps Lock, \
                 so this one doesn't; hotkey = \"Cmd+Shift+Space\" in the config needs no remap"
                    .into(),
            );
        }
        let left = log_leftovers(guard::restore_leftovers(
            &self.paths,
            self.caps_guard.is_some(),
        ));
        if left.is_empty() {
            return Ok(());
        }
        Err(format!(
            "keyboard tap: another run's Caps Lock remap, left over or still going, couldn't \
             be put back, so Caps Lock isn't remapped until it is ({}); \
             hotkey = \"Cmd+Shift+Space\" in the config needs no remap",
            left.join("; ")
        ))
    }

    /// The engine and vision. The watchdog has what to release from when the
    /// tap runs; run this in [`Slot::during`], which takes it away if this
    /// fails.
    ///
    /// [`Slot::during`]: crate::watchdog::Slot::during
    fn build(&self, monitors: Vec<Monitor>, a11y: Arc<MacA11y>) -> Result<Running, String> {
        let dog = self.watchdog.clone();
        let waker = move || {
            DispatchQueue::main().exec_async(pump);
            if let Some(dog) = &dog {
                dog.unpark();
            }
        };
        let mut keyboard = MacKeyboard::with_waker(waker).map_err(|e| format!("keyboard: {e}"))?;
        keyboard.set_restore_file(self.paths.caps_lock_remap());
        keyboard
            .start(self.settings.hotkey, self.hook_tx.clone())
            .map_err(|e| match e {
                InputError::Remap(_) => format!(
                    "keyboard tap: {e}; hotkey = \"Cmd+Shift+Space\" in the config needs no remap"
                ),
                e => format!("keyboard tap: {e}"),
            })?;
        // Before anything that may hang, as the window server may while the
        // panels are made.
        let grab = keyboard.grab_release();
        self.watch(&grab, None);
        let layout = MacLayout::new(keyboard.last_keyboard())
            .map_err(|e| format!("keyboard layout: {e}"))?;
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
        let mut overlay = MacOverlay::new(
            self.mtm,
            (&self.settings.style).into(),
            Some(self.presented_tx.clone()),
        );
        overlay.set_warm_up(label_texts(&glyphs, LABEL_LEN_WARMED));
        overlay.set_marker(self.measure);
        let injector = MacInjector::new().map_err(|e| format!("mouse input: {e}"))?;
        let mouse = keyboard.mouse_report();
        let shown = overlay.shown();

        let parts = Parts {
            a11y: a11y.clone(),
            injector,
            overlay,
            keyboard,
            gaze: self.gaze.as_ref().map(Gaze::reader),
            layout,
        };
        let mut engine = Engine::new(self.settings.engine.clone(), monitors, parts)
            .map_err(|e| e.to_string())?;
        for m in engine.monitors() {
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
        self.watch(&grab, Some(shown));
        let measure = self
            .measure
            .then(|| Measure::start(engine.monitors(), self.seen_tx.clone()));
        let clicks = ClickWatch::start(self.clicks_tx.clone(), mouse)
            .inspect_err(|e| {
                tracing::warn!(
                    "the click watch: {e}; clicks are logged without what reached the apps, and the mouse doesn't end the hints"
                );
            })
            .ok();
        // Hints work without vision: if it can't start, that is only logged.
        let mode = self.settings.vision;
        let vision = (mode != VisionMode::Off)
            .then(|| start_vision(&engine, &a11y))
            .and_then(|started| {
                started
                    .inspect(|_| tracing::info!(?mode, "vision started"))
                    .inspect_err(|e| tracing::warn!("vision couldn't start: {e}"))
                    .ok()
            });
        if let Some(v) = &vision {
            engine.set_vision(Arc::new(v.handle()));
        }
        Ok(Running {
            engine,
            a11y,
            vision,
            grab,
            measure,
            _clicks: clicks,
            tap_off_logged: 0,
            fullscreen: None,
            worker_panicked: false,
        })
    }

    /// Gives the watchdog the grab to release, and whether hints are up.
    fn watch(&self, grab: &GrabRelease, shown: Option<Arc<AtomicBool>>) {
        let watching = Watching {
            grab: grab.clone(),
            shown,
        };
        self.watched.fill(watching, self.watchdog.as_ref());
    }

    /// Stops the hints, ending an invoke that is up, and gives back the
    /// provider to keep or end.
    fn stop(&mut self) -> Option<Arc<MacA11y>> {
        // Its dots and grab are the engine's.
        self.cancel_calibration("hints stopped");
        self.log_tap();
        let stopped = self
            .running
            .as_mut()
            .and_then(|r| self.invoke.stop(&mut r.engine));
        if let Some(f) = stopped {
            self.log_invoke(f, None);
        }
        self.settle_clicks(true);
        if let Some(r) = &mut self.running {
            // Before the panels, which AppKit and the window server take down:
            // they may hang, and with the tap gone the hotkey can't grab the
            // keyboard meanwhile.
            self.watched
                .stop_keyboard(&mut r.engine.parts_mut().keyboard);
        }
        // The next vision knows nothing of a stop that only this one's
        // streams tell.
        self.follow_indicator();
        let r = self.running.take()?;
        self.show_camera();
        // The panels go with the engine.
        drop(r.engine);
        drop_waiting(&self.hook_rx);
        drop(r.measure);
        // Its capture threads take up to a second to end. Its loop holds the
        // provider until then, so one being ended lasts that long too.
        if let Some(v) = r.vision {
            self.end_aside("hootkey-vision-stop", v);
        }
        Some(r.a11y)
    }

    /// Switches capture, the background loop and vision at the hotkey as the
    /// power policy says ([`hootkey_engine::power`]). `invoking`: the hotkey
    /// was just pressed.
    fn apply_power(&self, invoking: bool) {
        let Some(r) = &self.running else {
            return;
        };
        let Some(v) = &r.vision else {
            return;
        };
        let now = Timestamp::now();
        let inputs = PowerInputs {
            mode: if self.vision_paused {
                VisionMode::Off
            } else {
                self.settings.vision
            },
            battery_saver: self.power.low_power,
            hot: self.power.hot,
            away: self.power.away(),
            fullscreen: r
                .fullscreen
                .map(|(m, since)| (m, now.duration_since(since))),
            capture_allowed: self.recording.on(),
            // `--measure` has streams of its own, so capture parks as it
            // does without it.
            measuring: false,
            input_idle: input_idle(seconds_since_input(), self.used, now),
            invoking: invoking || r.engine.is_showing(),
        };
        vision::apply_power(v, &inputs);
    }

    /// What macOS said about power, a lock or the displays.
    fn set_power(&mut self, power: Power) {
        if power == self.power {
            return;
        }
        self.power = power;
        log_power(power);
        // The camera closes for both, so the dots would wait for nothing.
        if power.locked {
            self.cancel_calibration("the screen was locked");
        } else if power.asleep {
            self.cancel_calibration("the displays went to sleep");
        }
        self.feed_gaze();
        self.apply_power(false);
    }

    /// Whether a full-screen app is in front, by the accessibility worker's
    /// newest window list.
    fn check_fullscreen(&mut self) {
        let Some(r) = &mut self.running else {
            return;
        };
        let found = r.a11y.fullscreen();
        let now = found.as_ref().map(|(m, _)| *m);
        if now == r.fullscreen.map(|(m, _)| m) {
            return;
        }
        match &found {
            Some((m, exe)) => {
                tracing::info!(monitor = m.0, %exe, "a full-screen app is in front");
            }
            None => tracing::info!("no full-screen app in front any more"),
        }
        r.fullscreen = now.map(|m| (m, Timestamp::now()));
        if now.is_some() {
            self.cancel_calibration("a full-screen app came to the front");
        }
    }

    /// The menu's "Pause vision".
    fn show_vision(&self) {
        if let Some(menu) = &self.menu {
            menu.show_vision(self.vision_paused, self.settings.vision == VisionMode::Off);
        }
    }

    /// Stops the hints and ends the provider.
    fn shut(&mut self) {
        if let Some(a11y) = self.stop() {
            self.retire(a11y);
        }
        // Nothing reads gaze now: it pauses at once, not at the next tick.
        self.feed_gaze();
    }

    /// Starts the hints again, with the same provider unless its worker
    /// panicked.
    fn restart(&mut self) {
        let mut kept = self.stop();
        if let Some(dead) = kept.take_if(|a11y| a11y.worker_panicked()) {
            self.retire(dead);
        }
        self.start(kept);
        // Started, they told gaze. If they couldn't, nothing reads gaze: it
        // pauses at once, not at the next tick. Not in `stop`, which would
        // close the camera for a moment at each restart that works.
        if self.running.is_none() {
            self.feed_gaze();
        }
    }

    /// Ends a provider on a thread of its own: its worker may be in the
    /// middle of a message to an app, for up to the messaging timeout.
    fn retire(&mut self, a11y: Arc<MacA11y>) {
        self.end_aside("hootkey-a11y-stop", a11y);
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

    /// Waits for the providers and visions being ended.
    fn join_stopping(&mut self) {
        for h in self.stopping.drain(..) {
            let _ = h.join();
        }
    }

    fn pump(&mut self) {
        let events: Vec<HookEvent> = self.hook_rx.try_iter().collect();
        for e in events {
            self.hook_event(e);
        }
    }

    fn hook_event(&mut self, e: HookEvent) {
        // Each is the user's doing.
        self.used = Some(Timestamp::now());
        if self.calibration_input(e) {
            return;
        }
        // Capture opens before the invoke where it was parked. Its first
        // image comes after this invoke's deadline, so it is the next one
        // that has it.
        if matches!(e, HookEvent::Hotkey { .. }) {
            self.apply_power(true);
        }
        let Some(r) = self.running.as_mut() else {
            return;
        };
        let before = Timestamp::now();
        let result = r.engine.handle(e);
        let now = Timestamp::now();
        let shown = matches!(result, Ok(Outcome::Shown { .. }));
        if (shown || matches!(result, Ok(Outcome::NothingToHint)))
            && let Some(stats) = r.engine.last_invoke()
        {
            let p = pending(stats, r, now);
            if shown && self.save_hints {
                let invoke = hint_dump::Invoke {
                    hints: r.engine.hints_up(),
                    monitors: r.engine.monitors().to_vec(),
                    exe: p.invoke.exe.clone(),
                    front: p.kept.composed.as_ref().and_then(|c| c.front),
                    hotkey: stats.at,
                    unix_ms: p.invoke.unix_ms,
                };
                hint_dump::start(&self.saving, r.a11y.clone(), invoke, &self.paths.logs);
            }
            self.invoke.start(p);
        }
        let mut went = Target::default();
        let mut check = None;
        match &result {
            // For a stale one, where the click would have gone, and what is
            // there now.
            Ok(Outcome::Clicked { at, .. } | Outcome::Stale { at }) => {
                went = target(&r.a11y, r.engine.monitors(), *at);
                if let Some(e) = r.engine.last_target() {
                    clicks::describe(&mut went, &e, r.engine.monitors(), *at);
                }
                if let Ok(Outcome::Clicked { action, .. }) = &result {
                    check = (*action != Action::Move).then_some((before, *at));
                }
            }
            Ok(Outcome::NothingToHint) => tracing::info!("hotkey: nothing to hint"),
            Ok(_) => {}
            Err(e) => tracing::warn!("invoke failed: {e}"),
        }
        if let Some(outcome) = self.invoke.handled(&result)
            && let Some(f) = self.invoke.finish(outcome, now, went)
        {
            self.log_invoke(f, check);
        }
        // After the hints are on screen, so it costs them nothing.
        if shown {
            self.set_state(State {
                showing: true,
                ..self.state
            });
        }
        // The driver (`examples/drive.rs`) types a label's next key only once
        // this has counted the last one. Before a label's action the keyboard
        // is released, so a key typed until the "invoke" line would reach the
        // app in front.
        if self.measure
            && let Ok(Outcome::Shown { .. } | Outcome::Narrowed { .. } | Outcome::NoMatch) = result
            && let Some(p) = self.invoke.pending()
        {
            tracing::info!(keys = p.invoke.keys, "hints are up");
        }
    }

    /// Hints or a calibration are up, but the keyboard isn't grabbed: the
    /// watchdog released it while the main thread hung, Accessibility went,
    /// or the tap's callback panicked. Keys reach the apps again, so the
    /// hints go too, and the calibration ends, as Esc would no longer reach
    /// it.
    fn released(&mut self) {
        let released = self.running.as_ref().is_some_and(|r| !r.grab.is_grabbed());
        // Only calibration's dots or note: this runs every second, and an
        // open question about the camera has no grab to lose.
        if released && self.calibrate.is_some() {
            self.cancel_calibration("the keyboard was let go");
        }
        if released && self.take_down(Ending::Released) {
            tracing::warn!("the keyboard was released with hints up; they're taken down");
        }
    }

    /// Another app or Space came to the front: hints up sit on a screen
    /// that changed, so they go (D-064).
    ///
    /// `at` is when macOS said so. An invoke that started after it, from a
    /// hotkey handled before this, already saw the new screen.
    fn front_changed(&mut self, front: Front, at: Timestamp) {
        let after = self
            .invoke
            .pending()
            .is_some_and(|p| p.invoke.stats.started > at);
        if !after {
            self.take_down(front.into());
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
            self.log_invoke(f, None);
        }
        was_up
    }

    /// macOS switched the tap off since the last look, for a callback too
    /// slow or for user input. The tap is on again, but keys typed while it
    /// was off went to the app in front.
    fn tap_switched_off(&mut self) {
        let Some(r) = &mut self.running else {
            return;
        };
        let keyboard = &r.engine.parts().keyboard;
        let total = keyboard.reenabled();
        if total > r.tap_off_logged {
            let unix_ms = keyboard.reenabled_unix_ms();
            tracing::warn!(
                times = total - r.tap_off_logged,
                total,
                last = %exits::utc(unix_ms),
                last_unix_ms = unix_ms,
                "macOS switched the keyboard tap off; it is on again"
            );
            r.tap_off_logged = total;
        }
    }

    /// What the tap did since the last line: its events, its own time, how
    /// old events were when it got them, its hotkeys, the times macOS
    /// switched it off, and the Accessibility check's time. Nothing when it
    /// saw no events and wasn't switched off.
    fn log_tap(&mut self) {
        let Some(r) = &self.running else {
            return;
        };
        let s = r.engine.parts().keyboard.take_stats();
        if s.events == 0 && s.timeouts == 0 && s.user_input == 0 {
            return;
        }
        let ms = |d: Duration| format!("{:.1}", d.as_secs_f64() * 1000.0);
        tracing::info!(
            events = s.events,
            callback_max_ms = ms(s.callback_max),
            callbacks_slow = s.callbacks_slow,
            age_max_ms = ms(s.age_max),
            late = s.late,
            hotkeys = s.hotkeys,
            hotkey_age_max_ms = ms(s.hotkey_age_max),
            hotkeys_state_up = s.hotkeys_state_up,
            timeouts = s.timeouts,
            user_input = s.user_input,
            trust_max_ms = ms(s.trust_max),
            "keyboard tap in the last minute"
        );
    }

    /// Logs an invoke that ended, and appends its line to `invokes.jsonl`. A
    /// click's line, `check` being when it was sent after and where, waits
    /// for what reached the apps.
    fn log_invoke(&mut self, ended: Finished<Kept>, check: Option<(Timestamp, GlobalPoint)>) {
        self.set_state(State {
            showing: false,
            ..self.state
        });
        let Finished { record, kept } = ended;
        let c = kept.composed.as_deref();
        let choice = ChoiceRecord::new(&kept.choice);
        tracing::info!(
            exe = %record.exe,
            hints = record.hints,
            monitor = record.monitor,
            by = kept.choice.by.name(),
            menus = c.map(|c| c.menus),
            menus_walked = c.map(|c| c.menus_walked),
            thumbnails = c.map(|c| c.thumbnails).filter(|&n| n > 0),
            vision_hints = record.vision_hints,
            vision_dropped_hints = record.vision_dropped_hints,
            t1_ms = record.t1_ms.map(|t| format!("{t:.1}")),
            t2_ms = record.t2_ms.map(|t| format!("{t:.1}")),
            outcome = record.outcome.to_string(),
            "invoke"
        );
        match check {
            Some((from, at)) => {
                self.checks.add(record, choice, from, at);
                let wait = clicks::WAIT + Duration::from_millis(20);
                let when =
                    DispatchTime::NOW.time(i64::try_from(wait.as_nanos()).unwrap_or(i64::MAX));
                let _ = DispatchQueue::main().after(when, settle);
            }
            None => self.invokes.write(&record.to_line_with(&choice)),
        }
    }

    /// The click lines whose wait is over, or all of them, with what reached
    /// the apps.
    fn settle_clicks(&mut self, all: bool) {
        let new: Vec<ClickSeen> = self.clicks_rx.try_iter().collect();
        for (record, choice) in self.checks.settle(new, Timestamp::now(), all, exe_of) {
            if let Some(s) = &record.target.click_seen {
                tracing::info!(
                    downs = s.downs,
                    ups = s.ups,
                    off = s.off.map(|o| format!("{o:.1}")),
                    to = s.to.as_deref(),
                    after_ms = s.after_ms.map(|t| format!("{t:.1}")),
                    "click seen"
                );
            }
            self.invokes.write(&record.to_line_with(&choice));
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

    /// Docking, undocking, resolution and scale changes. The hints start
    /// again with the new displays; the provider is kept. Hints that
    /// couldn't start are tried again too, as on Windows, unless they are
    /// paused or Accessibility is off ([`crate::displays::starts_again`]).
    fn displays_changed(&mut self) {
        let now = monitors(self.mtm);
        let drawn_on = self.running.as_ref().map(|r| r.engine.monitors());
        let allowed = !self.state.paused && self.state.trusted;
        if starts_again(drawn_on, &now, allowed) {
            let displays = now.len();
            if drawn_on.is_some() {
                tracing::info!(displays, "the displays changed; starting again");
            } else {
                // Nothing to compare with, so they may be the same.
                tracing::info!(displays, "the hints weren't running; trying them again");
            }
            self.restart();
        } else if drawn_on.is_some() {
            tracing::info!("the screens changed, but the displays are the same");
        }
        if self.running.is_none() {
            self.displays_changed_unrun(&now);
        }
    }

    /// Once a second: Accessibility, Screen Recording and secure input, as
    /// M3.md says, a grab that something else ended, the tap switched off by
    /// macOS, full-screen apps and vision's power. Also hints that couldn't
    /// start, now and then ([`crate::starts`]). Once a minute the walks,
    /// the tap's and vision's numbers and the run record.
    fn tick(&mut self) {
        // Before the state is copied: taking hints down changes it.
        self.released();
        self.tap_switched_off();
        let access = accessibility();
        let mut now = State {
            trusted: access == Access::WholeMac,
            secure_input: secure_input(),
            worker_panicked: self.running.as_ref().is_some_and(|r| r.worker_panicked),
            ..self.state
        };
        if access != self.allowed {
            tracing::info!(on = now.trusted, ?access, "Accessibility");
            self.allowed = access;
        }
        if now.trusted != self.state.trusted {
            // A start that failed is tried again.
            now.failed = false;
        }
        if now.secure_input != self.state.secure_input {
            tracing::info!(on = now.secure_input, "secure input");
        }
        let lost = self
            .running
            .as_ref()
            .is_some_and(|r| r.engine.parts().keyboard.state() == TapState::LostAccess);
        self.set_state(now);
        if lost || !now.trusted {
            if self.running.is_some() {
                tracing::warn!("Accessibility went; the hints stop");
                self.shut();
            }
        } else if self.running.is_none() && !now.paused {
            // Nobody waits for hints on a lock screen.
            let again = !self.power.away() && self.starts.again(Instant::now());
            // Switched on: the hints start without a restart.
            if !now.failed || again {
                self.start(None);
            }
        }
        self.look_at_recording();
        self.follow_window();
        self.check_fullscreen();
        self.apply_power(false);
        self.feed_gaze();
        self.follow_refusal();
        self.show_camera();
        self.ticks += 1;
        if self.ticks.is_multiple_of(60) {
            self.minute();
        }
    }

    /// Restarts the hints if accessibility's worker or a thread of vision's
    /// panicked, or has the menu bar say so ([`crate::workers`]). If such a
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
        // engine has heard of the press. It would also end calibration, or
        // the dots that macOS's question about the camera is to start. The
        // next minute does it.
        if r.engine.is_showing()
            || r.grab.is_grabbed()
            || self.calibrate.is_some()
            || self.asking.is_some_and(|a| a.calibrate)
        {
            return;
        }
        match self.restarts.panicked(Instant::now()) {
            Next::Restart => {
                tracing::error!(
                    accessibility,
                    vision,
                    "a worker panicked, as exits.jsonl says; restarting the hints"
                );
                self.restart();
            }
            Next::Show => {
                if !r.worker_panicked {
                    tracing::error!(
                        accessibility,
                        vision,
                        "a worker panicked again soon after a restart, so the next one waits"
                    );
                }
                // The next tick shows it.
                r.worker_panicked = true;
            }
        }
    }

    /// Once a minute: the walk summary, the tap's and vision's numbers, that
    /// this run is still alive, whether the workers and the gaze thread are,
    /// and the power signals read again, in case a notification was missed.
    fn minute(&mut self) {
        self.set_power(power::now());
        self.log_walks();
        self.log_tap();
        if let Some(r) = &self.running
            && let Some(v) = &r.vision
        {
            let gaps = r.a11y.take_gap_stats();
            vision::log_minute(v, gaps.composed, gaps.time);
        }
        if let Some(run) = &mut self.run_file
            && let Err(e) = run.alive(exits::unix_ms())
        {
            tracing::warn!("can't update run.json: {e}");
        }
        self.check_workers();
        self.check_gaze();
        self.recheck_calibration();
    }

    fn log_walks(&mut self) {
        for r in self.walks_rx.try_iter() {
            self.walk_stats.add(&r);
        }
        self.walk_stats.log_and_clear();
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
                let paused = !self.state.paused;
                tracing::info!(paused, "pause");
                self.set_state(State {
                    paused,
                    failed: false,
                    ..self.state
                });
                self.starts.reset();
                if paused {
                    self.shut();
                } else {
                    self.start(None);
                }
                // At once, as the camera is released from the click.
                self.feed_gaze();
                self.show_camera();
            }
            Command::ToggleVision => {
                // The other way from what the menu showed. A stop from the
                // recording indicator that wasn't looked at yet came before
                // the click, so the click counts.
                let paused = !self.vision_paused;
                self.follow_indicator();
                self.vision_paused = paused;
                tracing::info!(
                    paused = self.vision_paused,
                    "vision switched from the menu bar"
                );
                self.follow_recording();
                self.apply_power(false);
                self.show_vision();
            }
            Command::ToggleCamera => self.toggle_camera(),
            Command::Calibrate => self.calibrate_from_menu(),
            Command::OpenConfig => open(&self.paths.config, true),
            Command::ReloadConfig => {
                let (settings, notes) = config::load(&self.paths.config);
                config::log_notes(&notes);
                let bad_config = !notes.is_empty();
                if settings.log != self.settings.log {
                    tracing::info!("the log setting applies from the next start");
                }
                // Gaze's camera is chosen when its thread starts.
                let camera_changed = settings.camera != self.settings.camera;
                self.settings = settings;
                // The file says whether gaze is on now.
                self.gaze_unsaved = None;
                tracing::info!("config reloaded");
                self.show_vision();
                self.follow_recording();
                self.set_state(State {
                    failed: false,
                    bad_config,
                    ..self.state
                });
                if camera_changed {
                    self.drop_gaze();
                }
                self.starts.reset();
                self.restart();
                self.apply_gaze();
            }
            Command::OpenLogs => open(&self.paths.logs, false),
            Command::SaveHints => {
                self.save_hints = !self.save_hints;
                tracing::info!(on = self.save_hints, "save hints at each hotkey");
                if let Some(menu) = &self.menu {
                    menu.show_saving(self.save_hints);
                }
            }
            Command::Quit => self.quit("quit from the menu bar"),
            Command::ShowAccess => self.ask_for(Asks {
                accessibility: true,
                ..self.asks
            }),
            Command::ShowRecording => self.ask_for(Asks {
                recording: true,
                ..self.asks
            }),
            Command::ShowCamera => self.show_camera_settings(),
        }
    }

    fn quit(&mut self, why: &'static str) {
        if self.quit_why.is_empty() {
            self.quit_why = why;
        }
        stop_run_loop(self.mtm);
    }
}

/// How long SIGUSR1 holds the main thread, with the `stall` feature.
#[cfg(feature = "stall")]
pub const STALL: Duration = Duration::from_secs(20);

/// The `stall` feature: SIGUSR1 holds the main thread for [`STALL`], to see
/// the watchdog release a grab and end a Hootkey with hints up (D-033).
#[cfg(feature = "stall")]
fn stall_on_signal() {
    let stall = |_| {
        tracing::warn!(
            seconds = STALL.as_secs(),
            "SIGUSR1: holding the main thread"
        );
        std::thread::sleep(STALL);
        tracing::info!("the main thread goes on after SIGUSR1");
    };
    match signals::on_signals(&[libc::SIGUSR1], DispatchQueue::main(), stall) {
        Ok(()) => tracing::warn!("built with the stall feature: SIGUSR1 holds the main thread"),
        Err(e) => tracing::warn!("can't take SIGUSR1: {e}"),
    }
}

/// From the display watch, inside AppKit's notification: on to the app
/// once that is done.
fn on_screens_changed() {
    DispatchQueue::main().exec_async(|| {
        with_app(App::screens_changed);
    });
}

/// From the front watch, inside NSWorkspace's notification: on to the app
/// once that is done.
fn on_front_changed(front: Front) {
    let at = Timestamp::now();
    DispatchQueue::main().exec_async(move || {
        with_app(|app| {
            app.front_changed(front, at);
            app.apply_power(false);
        });
    });
}

/// From the window that asks for permissions, inside AppKit's event handling:
/// on to the app once that is done.
fn on_answered(answer: Answer) {
    DispatchQueue::main().exec_async(move || {
        with_app(|app| app.answered(answer));
    });
}

/// From the power watch, on any thread, inside the notification: on to the
/// app on the main thread.
fn on_power_changed(change: Change) {
    DispatchQueue::main().exec_async(move || {
        with_app(|app| app.set_power(app.power.after(change)));
    });
}

fn log_power(p: Power) {
    tracing::info!(
        low_power = p.low_power,
        hot = p.hot,
        locked = p.locked,
        displays_asleep = p.asleep,
        "power"
    );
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

pub fn run(measure: bool) -> ExitCode {
    let Some(mtm) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    let Some(paths) = Paths::new() else {
        return ExitCode::FAILURE;
    };
    let _ = std::fs::create_dir_all(&paths.logs);
    let (settings, notes) = config::load(&paths.config);
    let (log, log_note) = logging::init(&paths.logs, &settings.log);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Hootkey starting");
    let notes: Vec<String> = notes.into_iter().chain(log_note).collect();
    config::log_notes(&notes);
    let bad_config = !notes.is_empty();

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
    let run_file = exits::begin_run(&paths);
    // Before anything maps Caps Lock: remaps that runs, and their guards,
    // ended without putting back.
    // Only with the instance lock: without it, a running Hootkey's remap
    // could be taken for one left over.
    let instance_held = _instance.is_some();
    if instance_held {
        for e in log_leftovers(guard::restore_leftovers(&paths, false)) {
            tracing::error!("a remap of Caps Lock was left over and couldn't be put back: {e}");
        }
    }
    if measure && !capture::allowed() {
        // Lists Hootkey under Screen Recording, switched off.
        capture::ask();
        tracing::warn!(
            "--measure needs Screen Recording: switch Hootkey on under Privacy & Security, Screen Recording, and start it again"
        );
    }

    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let access = accessibility();
    let state = State {
        paused: false,
        trusted: access == Access::WholeMac,
        secure_input: secure_input(),
        failed: false,
        bad_config,
        worker_panicked: false,
        showing: false,
        needs_recording: false,
    };
    tracing::info!(on = state.trusted, ?access, "Accessibility");
    let recording = Recording::new(capture::allowed());
    tracing::info!(on = recording.on(), "Screen Recording");
    // Watched first, so no change is missed in between.
    let power_watch = power::Watch::new(on_power_changed);
    let power = power::now();
    log_power(power);
    let watched = Slot::default();
    let watchdog = watched::start(paths.exits(), watched.clone(), || {
        with_app(App::released);
    });
    let (hook_tx, hook_rx) = channel();
    let (presented_tx, presented_rx) = channel();
    let (walks_tx, walks_rx) = channel();
    let (seen_tx, seen_rx) = channel();
    let (clicks_tx, clicks_rx) = channel();
    let invokes = Lines::new(paths.invokes());
    let app = App {
        mtm,
        paths,
        settings,
        menu: None,
        access: AccessWindow::new(mtm, on_answered),
        asks: Asks::default(),
        allowed: access,
        settle: Settle::default(),
        _displays: Watch::screens(mtm, on_screens_changed),
        _front: front::Watch::new(mtm, on_front_changed),
        _power: power_watch,
        power,
        vision_paused: false,
        state,
        recording,
        used: None,
        ticks: 0,
        run_file,
        log,
        quit_why: "",
        measure,
        hook_tx,
        hook_rx,
        presented_tx,
        walks_tx,
        walks_rx,
        seen_tx,
        clicks_tx,
        clicks_rx,
        checks: Checks::default(),
        running: None,
        invoke: Lifecycle::new(presented_rx, seen_rx),
        save_hints: false,
        saving: Arc::default(),
        invokes,
        walk_stats: WalkStats::default(),
        watched,
        watchdog,
        stopping: Vec::new(),
        caps_guard: None,
        instance_held,
        restarts: Restarts::default(),
        starts: Starts::default(),
        calibrate: None,
        calibration_n: 0,
        gaze: None,
        gaze_restarts: Restarts::default(),
        gaze_waits: false,
        asking: None,
        refusal: None,
        gaze_check: None,
        gaze_checks: 0,
        gaze_problem: None,
        gaze_unsaved: None,
        file_gaze: false,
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
    #[cfg(feature = "stall")]
    stall_on_signal();
    // Blocks on the main queue run once the run loop does.
    DispatchQueue::main().exec_async(|| {
        with_app(App::launch);
    });
    timer::every(Duration::from_secs(1), DispatchQueue::main(), || {
        with_app(App::tick);
    });

    // Logging out, shutting down and System Settings' "Quit & Reopen" don't
    // end the run loop: nothing after `run` happens then.
    let _termination = Watch::termination(mtm, || end("macOS or another app asked it to quit"));

    ns_app.run();

    end("the run loop ended");
    ExitCode::SUCCESS
}

/// The app's end, once however it comes: a second call finds no app. `why`
/// is for the log and the run record if nothing asked the app to quit.
fn end(why: &'static str) {
    // AppKit terminates the app from its run loop, not while the app is busy.
    let app = APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.take()));
    let Some(mut app) = app else {
        return;
    };
    let why = if app.quit_why.is_empty() {
        why
    } else {
        app.quit_why
    };
    // The tap and the panels go, then the item in the menu bar.
    app.shut();
    app.drop_gaze();
    app.join_stopping();
    if let Some(guard) = app.caps_guard.take() {
        guard.end();
    }
    app.log_walks();
    drop(app.menu.take());
    app.access.hide();
    if let Some(mut run) = app.run_file.take() {
        let _ = run.end(why, exits::unix_ms());
    }
    let log = app.log.take();
    drop(app);
    tracing::info!(why, "Hootkey stopped");
    drop(log);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn hootkeys_own_keys_count_as_input() {
        let used = Timestamp::default().saturating_add(MINUTE);
        let now = used.saturating_add(Duration::from_secs(2));
        // macOS saw nothing for over a minute, but the hotkey was pressed.
        assert_eq!(input_idle(62.0, Some(used), now), Duration::from_secs(2));
        // The mouse moved since.
        assert_eq!(input_idle(0.5, Some(used), now), Duration::from_millis(500));
    }

    #[test]
    fn a_hotkey_long_ago_keeps_nothing_awake() {
        let used = Timestamp::default();
        let now = used.saturating_add(MINUTE * 5);
        assert_eq!(input_idle(90.0, Some(used), now), Duration::from_secs(90));
        assert_eq!(input_idle(90.0, None, now), Duration::from_secs(90));
    }

    #[test]
    fn no_number_from_macos_is_no_idle_time() {
        let now = Timestamp::default().saturating_add(MINUTE);
        assert_eq!(input_idle(f64::NAN, None, now), Duration::ZERO);
        assert_eq!(input_idle(-1.0, None, now), Duration::ZERO);
    }
}
