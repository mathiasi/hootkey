// SPDX-License-Identifier: GPL-3.0-or-later
//! Calibrating the camera on the Mac (M4 step 11), from the menu's
//! "Calibrate camera": the Mac's part. What both apps say and decide is in
//! [`crate::calibration`]; here are the menu item, the timers, the sounds
//! and the tap. Asking macOS for the camera is shared with gaze's switch.
//!
//! The first calibration asks macOS for the camera, unless switching gaze on
//! did ([`super::gaze`]); macOS shows its dialog once, and the dots start
//! when the user allows it. A refusal is only changed in System Settings,
//! so the note says where, as does the menu's line. It asks only once the
//! dots could start: a refusal given while, say, only one display was there
//! would outlast it.
//!
//! The gaze thread starts with the first calibration, if gaze didn't start
//! it, and stays. Its camera is the config's `camera`, the Mac's own by
//! default.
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
//! keyboard also take the dots out of macOS's question about the camera
//! while it is open: its answer then starts none, and a refusal's note
//! waits for the next try. A switch of gaze in the same question holds.

#![allow(unsafe_code, reason = "ending the activity that keeps App Nap away")]

use std::sync::mpsc::channel;

use dispatch2::{DispatchQueue, DispatchTime};
use hootkey_core::{Monitor, Timestamp};
use hootkey_gaze::mac::{CameraAccess, camera_access, monitor_device};
use hootkey_gaze::{Calibration, Flow, FlowTiming, Sound, calibrated_monitors};
use hootkey_input::HookEvent;
use hootkey_overlay::OverlayRenderer;
use hootkey_overlay::mac::monitors;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSSound;
use objc2_foundation::{NSActivityOptions, NSObjectProtocol, NSProcessInfo, ns_string};

use super::gaze::{Asked, Refusal};
use super::{APP, App};
use crate::calibration::{
    self, Dots, End, Input, NOTE_DRAWN_MS, NOTE_FOR_MS, TICK_MS, note_monitor, report_note,
    stopped_note,
};
use crate::exits;
use crate::invokes::Ending;

/// Calibrating, or its note on screen.
pub type Calibrate = calibration::Calibrate<Start>;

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
fn later<A: Send + 'static>(ms: u32, f: fn(&mut App, A), a: A) {
    let when = DispatchTime::NOW.time(i64::from(ms) * 1_000_000);
    let _ = DispatchQueue::main().after(when, move || with_app_or_later(f, a));
}

/// Calls `f` with the app and `a`, or a moment later if the app is busy
/// further up the main thread's stack.
pub(super) fn with_app_or_later<A: Send + 'static>(f: fn(&mut App, A), a: A) {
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
        if matches!(self.calibrate, Some(Calibrate::Dots(_))) || self.asking.is_some() {
            return;
        }
        // What would stop the dots is looked at before macOS asks.
        let Some(flow) = self.calibration_flow() else {
            return;
        };
        match camera_access() {
            Ok(CameraAccess::Allowed) => self.start_dots(flow),
            Ok(CameraAccess::NotAsked) => self.ask_for_camera(Asked::CALIBRATE),
            Ok(CameraAccess::Refused) => {
                tracing::warn!("gaze: can't calibrate: the camera was refused");
                self.refusal = Some(Refusal::Refused);
                self.show_calibration_note(&stopped_note(REFUSED));
            }
            Ok(CameraAccess::Restricted) => {
                tracing::warn!("gaze: can't calibrate: the camera is blocked on this Mac");
                self.refusal = Some(Refusal::Restricted);
                self.show_calibration_note(&stopped_note(RESTRICTED));
            }
            Err(e) => {
                tracing::warn!("gaze: can't calibrate: {e}");
                self.show_calibration_note(&stopped_note(&e.to_string()));
            }
        }
    }

    /// macOS couldn't be asked for the camera: the note says why.
    pub(super) fn calibration_unasked(&mut self, why: &str) {
        self.show_calibration_note(&stopped_note(why));
    }

    /// The user answered macOS's question about the camera, asked for a
    /// calibration. The dots start if they still can.
    pub(super) fn calibration_answered(&mut self, allowed: bool) {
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
        self.show_camera();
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
        if saved.is_ok() {
            if let Some(g) = &self.gaze {
                g.control().reload_calibration();
            }
            self.calibration_saved();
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
        self.show_camera();
    }

    /// Shows `text` on the primary display, with the keyboard grabbed so
    /// that any key or a click closes it, for [`NOTE_FOR_MS`] at most. A
    /// note the overlay refuses ends the grab, as does one not drawn in
    /// [`NOTE_DRAWN_MS`].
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

    /// [`NOTE_DRAWN_MS`] after a note went up: one not drawn by then ends
    /// the grab.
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

    /// Takes the note down and ends its grab.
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
    /// hints must, and takes the dots out of an open question about the
    /// camera.
    pub(super) fn cancel_calibration(&mut self, why: &str) {
        if let Some(asked) = &mut self.asking
            && asked.calibrate
        {
            tracing::info!("gaze: the camera's answer won't start calibration: {why}");
            asked.calibrate = false;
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
        let Some(r) = &self.running else {
            return false;
        };
        let keyboard = &r.engine.parts().keyboard;
        match calibration::take_input(self.calibrate.as_ref(), &e, keyboard) {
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

    /// Grabs the keyboard for calibration, or ends that grab. A waiting
    /// hotkey's stays, as [`calibration::grab`] says.
    fn grab(&self, on: bool) {
        if let Some(r) = &self.running {
            calibration::grab(&r.engine.parts().keyboard, on);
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
