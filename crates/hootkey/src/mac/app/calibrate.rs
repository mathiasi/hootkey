// SPDX-License-Identifier: GPL-3.0-or-later
//! Calibrating the camera on the Mac (M4 step 11), from the menu's
//! "Calibrate camera": the Mac's part. What both apps say and decide is in
//! [`crate::calibration`]; here are the menu, the Camera permission, the
//! timers, the sounds and the tap.
//!
//! The first calibration asks macOS for the camera, which shows its dialog
//! once; the dots start when the user allows it. A refusal is only changed
//! in System Settings, so the note says where. It asks only once the dots
//! could start: a refusal given while, say, only one display was there
//! would outlast it.
//!
//! The gaze thread starts with the first calibration and stays, with the
//! camera closed, as gaze isn't switched on on the Mac yet (step 12). Its
//! camera is the config's `camera`, the Mac's own by default.
//!
//! The timers are blocks on the main queue, which can't be called back:
//! each carries the number of the calibration's state it was set in, and
//! does nothing once that changed. A block that finds the app busy further
//! up the main thread's stack tries again a moment later, as `pump` does.
//!
//! Calibration needs hints running: it draws on their panels and grabs the
//! keyboard through their tap, and the menu item is greyed without them.
//! Stopping them, for a pause, a reload or new displays, ends it, as do a
//! full-screen app coming to the front, the lock, the displays' sleep and a
//! keyboard let go while it was grabbed. App Nap is kept away while the
//! dots are up, so their ticks come on time. All of these but the
//! keyboard also retire macOS's question about the camera while it is
//! open: its answer then starts nothing, and a refusal's note waits for
//! the next try.

#![allow(unsafe_code, reason = "ending the activity that keeps App Nap away")]

use std::sync::mpsc::channel;

use dispatch2::{DispatchQueue, DispatchTime};
use hootkey_core::{Monitor, Timestamp};
use hootkey_gaze::mac::{CameraAccess, ask_for_camera, camera_access, monitor_device};
use hootkey_gaze::{Calibration, Flow, FlowTiming, GazeConfig, Sound, calibrated_monitors};
use hootkey_input::{HookEvent, KeyboardGrab};
use hootkey_overlay::OverlayRenderer;
use hootkey_overlay::mac::monitors;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSSound;
use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, ns_string};

use super::{APP, App, input_idle};
use crate::calibration::{
    self, Dots, End, Input, NOTE_DRAWN_MS, NOTE_FOR_MS, TICK_MS, note_monitor, report_note,
    stopped_note,
};
use crate::exits;
use crate::gaze::can_calibrate;
use crate::invokes::Ending;

/// Calibrating, or its note on screen.
pub type Calibrate = calibration::Calibrate<Start>;

/// macOS's question about the camera, while its dialog is open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Asking {
    /// An allow starts the dots, if they still can.
    ForDots,
    /// What would have ended the dots came first, so the answer only
    /// frees the menu item.
    Retired,
}

/// What the dots hold while they are up.
pub struct Start {
    _awake: Awake,
}

/// Why the dots can't start when the user refused the camera.
const REFUSED: &str = "Hootkey isn't allowed to use the camera. Switch it on under System \
                       Settings, Privacy & Security, Camera, then start Hootkey again";
/// And when a profile or Screen Time blocks it.
const RESTRICTED: &str = "a profile or Screen Time on this Mac keeps Hootkey from the camera, \
                          which whoever manages the Mac can allow";

/// Keeps App Nap and idle sleep away for as long as it lives.
struct Awake(Retained<ProtocolObject<dyn NSObjectProtocol>>);

impl Awake {
    fn new() -> Self {
        let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiated,
            ns_string!("Calibrating the camera"),
        );
        Self(activity)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the activity `beginActivityWithOptions:reason:` gave,
        // ended once.
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

/// Plays a sound for the samples: the system's Tink as they start, as in
/// Spike O, and the lower Pop as they end.
fn play(s: Sound) {
    let name = match s {
        Sound::Start => ns_string!("Tink"),
        Sound::End => ns_string!("Pop"),
    };
    match NSSound::soundNamed(name) {
        Some(sound) => {
            sound.play();
        }
        None => tracing::warn!("gaze: the sound {name} isn't on this Mac"),
    }
}

/// Calls `f` with the app and `a` on the main thread `ms` from now.
fn later<A: Copy + Send + 'static>(ms: u32, f: fn(&mut App, A), a: A) {
    let when = DispatchTime::NOW.time(i64::from(ms) * 1_000_000);
    let _ = DispatchQueue::main().after(when, move || with_app_or_later(f, a));
}

/// Calls `f` with the app and `a`, or a moment later if the app is busy
/// further up the main thread's stack.
fn with_app_or_later<A: Copy + Send + 'static>(f: fn(&mut App, A), a: A) {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                f(app, a);
            }
        }
        Err(_) => later(1, f, a),
    });
}

/// Whether the displays are still the ones the dots were drawn on and `c`
/// was made on, read afresh: a change macOS hasn't settled yet is in
/// these.
fn displays_unchanged(mtm: MainThreadMarker, drawn_on: &[Monitor], c: &Calibration) -> bool {
    let now = monitors(mtm);
    now == drawn_on
        && calibrated_monitors(&now, |m| monitor_device(m.id))
            .is_some_and(|now| c.same_setup(&c.camera, &now))
}

impl App {
    /// The menu's "Calibrate camera": looks at whether the dots could
    /// start, then asks for the camera if macOS hasn't yet.
    pub(super) fn calibrate_from_menu(&mut self) {
        if matches!(self.calibrate, Some(Calibrate::Dots(_))) || self.asking_camera.is_some() {
            return;
        }
        // What would stop the dots is looked at before macOS asks.
        let Some(flow) = self.calibration_flow() else {
            return;
        };
        match camera_access() {
            Ok(CameraAccess::Allowed) => self.start_dots(flow),
            Ok(CameraAccess::NotAsked) => {
                let answered = |allowed: bool| {
                    DispatchQueue::main().exec_async(move || {
                        with_app_or_later(App::camera_answered, allowed);
                    });
                };
                match ask_for_camera(answered) {
                    Ok(()) => {
                        tracing::info!("gaze: asking macOS for the camera");
                        self.asking_camera = Some(Asking::ForDots);
                        self.show_calibrate();
                    }
                    Err(why) => {
                        tracing::warn!("gaze: can't ask for the camera: {why}");
                        self.show_calibration_note(&stopped_note(&why));
                    }
                }
            }
            Ok(CameraAccess::Refused) => {
                tracing::warn!("gaze: can't calibrate: the camera was refused");
                self.show_calibration_note(&stopped_note(REFUSED));
            }
            Ok(CameraAccess::Restricted) => {
                tracing::warn!("gaze: can't calibrate: the camera is blocked on this Mac");
                self.show_calibration_note(&stopped_note(RESTRICTED));
            }
            Err(e) => {
                tracing::warn!("gaze: can't calibrate: {e}");
                self.show_calibration_note(&stopped_note(&e.to_string()));
            }
        }
    }

    /// The user answered macOS's question about the camera. The dots start
    /// if they still can, and nothing ended them while macOS asked.
    fn camera_answered(&mut self, allowed: bool) {
        tracing::info!(allowed, "gaze: the camera was asked for");
        let for_dots = self.asking_camera.take() == Some(Asking::ForDots);
        self.show_calibrate();
        if !for_dots {
            return;
        }
        if !allowed {
            self.show_calibration_note(&stopped_note(REFUSED));
        } else if !matches!(self.calibrate, Some(Calibrate::Dots(_)))
            && let Some(flow) = self.calibration_flow()
        {
            self.start_dots(flow);
        }
    }

    /// The dots for the displays now, with hints that were up taken down.
    /// None if they can't start: without hints running, or with a
    /// full-screen app in front, nothing is shown; the note says why a
    /// flow couldn't be made.
    fn calibration_flow(&mut self) -> Option<Flow> {
        if self.running.is_none() {
            tracing::info!("gaze: calibrating needs hints running; they aren't");
            return None;
        }
        // A note goes over the panels in their place.
        self.take_down(Ending::Cancel);
        // Whether a full-screen app is in front now, not at the last
        // second's look: only one coming to the front ends calibration, so
        // one already there wouldn't. The dots would cover it.
        self.check_fullscreen();
        let r = self.running.as_ref()?;
        if r.fullscreen.is_some() {
            tracing::info!("gaze: not calibrating: a full-screen app is in front");
            return None;
        }
        let monitors: Result<Vec<(Monitor, String)>, String> = r
            .engine
            .monitors()
            .iter()
            .map(|m| {
                monitor_device(m.id)
                    .map(|d| (m.clone(), d))
                    .ok_or_else(|| format!("display {} has no UUID", m.id.0))
            })
            .collect();
        let flow = monitors.and_then(|m| {
            Flow::new(&m, Timestamp::now(), FlowTiming::DEFAULT).map_err(|e| e.to_string())
        });
        match flow {
            Ok(f) => Some(f),
            Err(why) => {
                tracing::warn!("gaze: can't calibrate: {why}");
                self.show_calibration_note(&stopped_note(&why));
                None
            }
        }
    }

    /// Starts the dots of `flow`, with the camera allowed.
    fn start_dots(&mut self, flow: Flow) {
        if let Err(e) = self.ensure_gaze() {
            tracing::warn!("gaze: can't calibrate: {e}");
            self.show_calibration_note(&stopped_note(&e));
            return;
        }
        let (tx, events) = channel();
        if let Some(g) = &self.gaze {
            g.control().calibrate(tx);
        }
        self.grab(true);
        let names: Vec<u32> = flow.monitors().iter().map(|m| m.id.0).collect();
        tracing::info!(
            monitors = ?names,
            dots = flow.dots(),
            camera = %self.settings.camera,
            "gaze: calibrating"
        );
        let start = Start {
            _awake: Awake::new(),
        };
        self.calibrate = Some(Calibrate::Dots(Box::new(Dots::new(flow, events, start))));
        self.calibration_n += 1;
        self.show_calibrate();
        self.calibration_tick(self.calibration_n);
    }

    /// Every [`TICK_MS`] while the dots are up: the frames since, the dot
    /// to show, its sound, and the end.
    fn calibration_tick(&mut self, n: u64) {
        if n != self.calibration_n {
            return;
        }
        let (Some(Calibrate::Dots(dots)), Some(r)) = (&mut self.calibrate, &mut self.running)
        else {
            return;
        };
        // Read before the overlay is asked: a dot drawn by then is seen, so
        // a dot drawn in time isn't timed out.
        let now = Timestamp::now();
        let tick = dots.tick(&mut r.engine.parts_mut().overlay, now);
        if let Some(s) = tick.sound {
            play(s);
        }
        match tick.end {
            None => later(TICK_MS, App::calibration_tick, n),
            Some(End::Done) => self.finish_calibration(),
            Some(End::Failed(why)) => self.fail_calibration(&why),
        }
    }

    /// The dots end early: the note says why.
    fn fail_calibration(&mut self, why: &str) {
        tracing::warn!("gaze: calibration stopped: {why}");
        self.calibrate = None;
        self.stop_dots();
        self.show_calibration_note(&stopped_note(why));
    }

    /// Every dot is done: the report, and the file if it fits.
    fn finish_calibration(&mut self) {
        let Some(Calibrate::Dots(dots)) = self.calibrate.take() else {
            return;
        };
        self.stop_dots();
        // The keyboard stays grabbed through the save and the report, as
        // on Windows: a key held across them would otherwise reach the app
        // in front, and the report's grab would swallow its release.
        let ids = dots.monitor_ids();
        let finished = match dots.finish(exits::unix_ms()) {
            Ok(f) => f,
            Err(why) => {
                tracing::warn!("gaze: calibration stopped: {why}");
                self.show_calibration_note(&stopped_note(&why));
                return;
            }
        };
        let drawn_on = self
            .running
            .as_ref()
            .map(|r| r.engine.monitors().to_vec())
            .unwrap_or_default();
        let mtm = self.mtm;
        let saved = calibration::save(&finished, &self.paths.gaze(), |c| {
            displays_unchanged(mtm, &drawn_on, c)
        });
        calibration::log_report(&finished, &ids, &saved);
        if saved.is_ok()
            && let Some(g) = &self.gaze
        {
            g.control().reload_calibration();
        }
        self.show_calibration_note(&report_note(&finished, &saved));
    }

    /// The dots' end: the camera goes, as do the dot and its ticks. The
    /// keyboard stays grabbed, for a note to follow.
    fn stop_dots(&mut self) {
        self.calibration_n += 1;
        if let Some(g) = &self.gaze {
            g.control().end_calibration();
        }
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().overlay.hide_all();
        }
        self.show_calibrate();
    }

    /// Greys "Calibrate camera" while it can't start, as with one display,
    /// and while macOS asks for the camera.
    pub(super) fn show_calibrate(&mut self) {
        let monitors = self
            .running
            .as_ref()
            .map_or(&[][..], |r| r.engine.monitors());
        let calibrating = matches!(self.calibrate, Some(Calibrate::Dots(_)));
        let enabled = can_calibrate(self.running.is_some(), calibrating, monitors)
            && self.asking_camera.is_none();
        if let Some(menu) = &mut self.menu {
            menu.show_calibrate(enabled);
        }
    }

    /// Shows `text` on the primary display, with the keyboard grabbed so
    /// that any key or a click closes it, for [`NOTE_FOR_MS`] at most. A
    /// note the overlay refuses lets the keyboard go, as does one not drawn
    /// in [`NOTE_DRAWN_MS`].
    fn show_calibration_note(&mut self, text: &str) {
        // It goes on the panels in their place.
        self.take_down(Ending::Cancel);
        self.check_fullscreen();
        self.calibration_n += 1;
        let Some(r) = self.running.as_mut() else {
            self.calibrate = None;
            return;
        };
        let fullscreen = r.fullscreen.is_some();
        let primary = note_monitor(r.engine.monitors());
        let overlay = &mut r.engine.parts_mut().overlay;
        // Refused, the overlays are empty.
        if let Err(e) = calibration::show_note(overlay, primary, text, fullscreen) {
            tracing::warn!("gaze: the calibration's note: {e}");
            self.calibrate = None;
            self.grab(false);
            return;
        }
        self.grab(true);
        self.calibrate = Some(Calibrate::Note);
        let n = self.calibration_n;
        later(NOTE_FOR_MS, App::note_time_up, n);
        later(NOTE_DRAWN_MS, App::check_calibration_note, n);
    }

    /// [`NOTE_FOR_MS`] after the note went up.
    fn note_time_up(&mut self, n: u64) {
        if n == self.calibration_n {
            self.close_calibration_note();
        }
    }

    /// [`NOTE_DRAWN_MS`] after a note went up: one not drawn by then lets
    /// the keyboard go.
    fn check_calibration_note(&mut self, n: u64) {
        if n != self.calibration_n || !matches!(self.calibrate, Some(Calibrate::Note)) {
            return;
        }
        let drawn = self.running.as_ref().and_then(|r| {
            let m = note_monitor(r.engine.monitors())?;
            r.engine.parts().overlay.note_drawn(m)
        });
        if drawn.is_none() {
            tracing::warn!(
                "gaze: the calibration's note wasn't drawn in {} s",
                NOTE_DRAWN_MS / 1000
            );
            self.close_calibration_note();
        }
    }

    /// Takes the note down and lets the keyboard go.
    fn close_calibration_note(&mut self) {
        if !matches!(self.calibrate, Some(Calibrate::Note)) {
            return;
        }
        self.calibrate = None;
        self.calibration_n += 1;
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().overlay.hide_all();
        }
        self.grab(false);
    }

    /// Ends calibration and its note at once, as Esc does, or as stopping
    /// hints must, and retires an open question about the camera.
    pub(super) fn cancel_calibration(&mut self, why: &str) {
        if self.asking_camera == Some(Asking::ForDots) {
            tracing::info!("gaze: the camera's answer won't start calibration: {why}");
            self.asking_camera = Some(Asking::Retired);
        }
        match self.calibrate {
            Some(Calibrate::Dots(_)) => {
                tracing::info!("gaze: calibration cancelled: {why}");
                self.calibrate = None;
                self.stop_dots();
            }
            Some(Calibrate::Note) => self.calibrate = None,
            None => return,
        }
        self.calibration_n += 1;
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().overlay.hide_all();
        }
        self.grab(false);
    }

    /// A tap event while calibrating or its note is up: true if it was
    /// calibration's, so hints don't see it.
    pub(super) fn calibration_input(&mut self, e: HookEvent) -> bool {
        match calibration::input(self.calibrate.as_ref(), &e) {
            Input::NotOurs => false,
            Input::Swallowed => true,
            Input::Cancel(why) => {
                self.cancel_calibration(why);
                true
            }
            Input::CloseNote => {
                self.close_calibration_note();
                true
            }
        }
    }

    fn grab(&self, on: bool) {
        if let Some(r) = &self.running {
            r.engine.parts().keyboard.set_grabbed(on);
        }
    }

    fn gaze_config(&self) -> GazeConfig {
        GazeConfig {
            camera: self.settings.camera.clone(),
            ..GazeConfig::new(self.paths.gaze())
        }
    }

    /// Starts the gaze thread if it isn't running. It is told everything
    /// at once.
    fn ensure_gaze(&mut self) -> Result<(), String> {
        if self.gaze.is_some() {
            return Ok(());
        }
        let gaze = hootkey_gaze::mac::start(self.gaze_config()).map_err(|e| e.to_string())?;
        tracing::info!(camera = %self.settings.camera, "gaze: started");
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().gaze = Some(gaze.reader());
        }
        self.gaze = Some(gaze);
        self.feed_gaze();
        Ok(())
    }

    /// Tells the gaze thread the displays and what pauses it: at its start,
    /// on the one-second tick, and when the power signals change. Only a
    /// change wakes it. Gaze stays off on the Mac until step 12, so only a
    /// calibration opens the camera.
    pub(super) fn feed_gaze(&self) {
        let Some(g) = &self.gaze else {
            return;
        };
        let c = g.control();
        if let Some(r) = &self.running {
            c.set_monitors(r.engine.monitors().to_vec());
        }
        c.set_paused(self.state.paused);
        c.set_locked(self.power.locked);
        c.set_asleep(self.power.asleep);
        c.set_input_idle(input_idle(
            hootkey_a11y::mac::seconds_since_input(),
            self.used,
            Timestamp::now(),
        ));
        c.set_on(false);
    }

    /// Ends the gaze thread, on a thread of its own: it joins the camera's.
    pub(super) fn drop_gaze(&mut self) {
        if let Some(gaze) = self.gaze.take() {
            if let Some(r) = self.running.as_mut() {
                r.engine.parts_mut().gaze = None;
            }
            self.end_aside("hootkey-gaze-stop", gaze);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_macs_own_camera_is_the_default() {
        assert_eq!(crate::config::DEFAULT_CAMERA, hootkey_gaze::mac::BUILT_IN);
    }
}
