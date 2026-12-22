// SPDX-License-Identifier: GPL-3.0-or-later
//! Gaze in the Mac app (M4 step 12): the Mac's part. With `gaze = "on"` in
//! the config, or the menu's "Camera" ticked, which writes it there, the
//! gaze thread runs and the engine reads its estimate at each hotkey. What
//! both apps say and decide is in [`crate::gaze`]; here are the menu, the
//! Camera permission, the check of `gaze.json` and what pauses gaze.
//!
//! **The permission** is asked for at the first switch to "Camera" or the
//! first calibration, whichever comes first (M4's open question 9). Gaze is
//! on only with the camera allowed: if the user says no, the switch goes
//! back off and a line at the top of the menu opens System Settings at
//! Camera. A `gaze = "on"` in the config counts as a switch: at launch and
//! at a reload, macOS is asked if it hasn't been, and a refusal leaves gaze
//! off, without writing the file, until the switch or a reload, which looks
//! again. A running Hootkey doesn't see the switch in System Settings go off
//! (Spike O), so it's the menu's switch that closes the camera. Whether it
//! sees the switch go on isn't known: the line goes once macOS says the
//! camera is allowed, read each second while the line is there.
//!
//! **What pauses gaze:** "Pause hints", or hints that can't run, as without
//! Accessibility; the lock, the displays' sleep, 5 minutes without input,
//! Low Power Mode and heat (M4's open question 11), told to the thread at
//! each change and on the one-second tick; and one display, which the
//! thread sees itself.
//!
//! **The gaze thread** starts when gaze is switched on, or for the first
//! calibration, and stays until the camera in the config changes or Hootkey
//! quits; switched off, it keeps the camera closed. One that panicked is
//! started again, without the hints ([`App::check_gaze`]).

#![forbid(unsafe_code)]

use std::thread;
use std::time::Instant;

use dispatch2::DispatchQueue;
use hootkey_core::Monitor;
use hootkey_gaze::mac::{CameraAccess, ask_for_camera, camera_access};
use hootkey_gaze::{Check, Gaze, GazeConfig, GazeSource};

use super::calibrate::{Calibrate, with_app_or_later};
use super::{App, input_idle};
use crate::config;
use crate::gaze::{
    asks_again, calibrate_words, calibration_ask, camera_state, can_calibrate, check_again,
    hints_pause, log_check, one_monitor, stopped_ask,
};
use crate::mac::menu::CameraView;
use crate::workers::Next;

/// What macOS is asked for the camera for, and so what its answer does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// "Calibrate camera" was clicked: the dots start if it is allowed.
    /// False again once what ends the dots came while macOS asked.
    pub calibrate: bool,
    /// Gaze goes on if it is allowed.
    pub gaze: bool,
    /// And the switch is written to the config, as it came from the menu.
    pub save: bool,
}

impl Asked {
    /// For "Calibrate camera".
    pub const CALIBRATE: Self = Self {
        calibrate: true,
        gaze: false,
        save: false,
    };

    /// For gaze, switched on from the menu or on in the config.
    pub fn gaze(from_menu: bool) -> Self {
        Self {
            gaze: true,
            save: from_menu,
            ..Self::default()
        }
    }

    /// What macOS's answer does. A refusal is kept whatever was asked: the
    /// menu's line then says where to change it.
    pub fn answer(self, allowed: bool) -> Answer {
        Answer {
            gaze_on: (self.gaze && allowed).then_some(self.save),
            refused: !allowed,
            dots: self.calibrate.then_some(allowed),
        }
    }
}

/// What macOS's answer about the camera does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    /// Gaze goes on, and the switch is written to the config if true.
    pub gaze_on: Option<bool>,
    /// Gaze stays off, and the menu says why.
    pub refused: bool,
    /// The calibration asked for: its dots start, or its note says that the
    /// camera was refused.
    pub dots: Option<bool>,
}

/// A reload of the config, whose `gaze` was `before` and is `now`: the ask
/// macOS answers next, if one is up, and whether to switch gaze on now.
/// While macOS asks, a file whose `gaze` changed decides gaze in the answer.
/// One that didn't adds gaze if it says on, as when a calibration asks, and
/// otherwise leaves the answer as it was: a click on "Camera" isn't written
/// until macOS allows the camera.
pub fn reload(asking: Option<Asked>, before: bool, now: bool) -> (Option<Asked>, bool) {
    match asking {
        Some(a) if before != now => (
            Some(Asked {
                gaze: now,
                save: false,
                ..a
            }),
            false,
        ),
        Some(a) => (
            Some(Asked {
                gaze: a.gaze || now,
                ..a
            }),
            false,
        ),
        None => (None, now),
    }
}

/// What switching gaze on does, by what macOS says of the camera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchOn {
    /// Allowed: gaze goes on.
    On,
    /// Not asked yet: macOS asks, and its answer decides.
    Ask,
    /// macOS keeps the camera: gaze stays off, and the menu says why.
    Kept(Refusal),
    /// macOS couldn't say: gaze stays off, and the owl's dot says why.
    Problem(String),
}

/// What switching gaze on does, from [`camera_access`] with its error's
/// words.
pub fn switch_on_by(access: Result<CameraAccess, String>) -> SwitchOn {
    match access {
        Ok(CameraAccess::Allowed) => SwitchOn::On,
        Ok(CameraAccess::NotAsked) => SwitchOn::Ask,
        Ok(CameraAccess::Refused) => SwitchOn::Kept(Refusal::Refused),
        Ok(CameraAccess::Restricted) => SwitchOn::Kept(Refusal::Restricted),
        Err(e) => SwitchOn::Problem(format!("the camera can't be used: {e}")),
    }
}

/// Why macOS keeps the camera from Hootkey, as far as this run knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The user said no: System Settings can switch it on.
    Refused,
    /// A profile or Screen Time: only whoever manages the Mac can.
    Restricted,
}

/// What gaze is doing, in the menu's words: while macOS asks, and while
/// the switch is off because macOS keeps the camera, the Mac's own; else
/// the words both apps use (`shared`).
pub fn camera_words(
    on: bool,
    asking: bool,
    refusal: Option<Refusal>,
    shared: impl FnOnce() -> String,
) -> String {
    if asking {
        return "asking macOS".into();
    }
    match (on, refusal) {
        (false, Some(Refusal::Refused)) => "not allowed".into(),
        (false, Some(Refusal::Restricted)) => "blocked on this Mac".into(),
        _ => shared(),
    }
}

impl App {
    /// The gaze thread's settings: the config's camera, and `gaze.json`.
    pub(super) fn gaze_config(&self) -> GazeConfig {
        GazeConfig {
            camera: self.settings.camera.clone(),
            ..GazeConfig::new(self.paths.gaze())
        }
    }

    /// Starts the gaze thread if it isn't running, or panicked, and hands
    /// the engine its reads. It is told everything at once, so it opens the
    /// camera only if it should. One that panicked stays until another has
    /// started, so that [`App::check_gaze`] tries again if none does.
    pub(super) fn ensure_gaze(&mut self) -> Result<(), String> {
        if self.gaze.as_ref().is_some_and(|g| !g.panicked()) {
            return Ok(());
        }
        let gaze = hootkey_gaze::mac::start(self.gaze_config()).map_err(|e| e.to_string())?;
        tracing::info!(camera = %self.settings.camera, "gaze: started");
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().gaze = Some(gaze.reader());
        }
        self.gaze = Some(gaze);
        self.gaze_problem = None;
        self.gaze_waits = false;
        self.feed_gaze();
        Ok(())
    }

    /// As [`App::ensure_gaze`], for gaze itself: a thread that can't start
    /// puts a dot on the owl.
    fn start_gaze(&mut self) {
        if let Err(e) = self.ensure_gaze() {
            tracing::warn!("gaze: can't start: {e}");
            self.gaze_problem = Some(format!("the camera can't start: {e}"));
        }
    }

    /// Once a minute: starts the gaze thread again if it panicked while gaze
    /// is on, or has the menu say so ([`crate::workers`]). The hints go on
    /// meanwhile, also those on screen: the engine reads gaze only at the
    /// hotkey. The next tick shows what came of it.
    pub(super) fn check_gaze(&mut self) {
        if !self.gaze.as_ref().is_some_and(Gaze::panicked) {
            return;
        }
        let on = self.settings.gaze;
        match self.gaze_restarts.gaze_panicked(on, Instant::now()) {
            None => {}
            Some(Next::Restart) => {
                tracing::error!("the gaze thread panicked, as exits.jsonl says; starting another");
                self.start_gaze();
            }
            Some(Next::Show) => {
                if !self.gaze_waits {
                    tracing::error!(
                        "the gaze thread panicked, and the last start for that was only minutes ago, so the next one waits"
                    );
                }
                self.gaze_waits = true;
            }
        }
    }

    /// Tells the gaze thread the displays, what pauses it, and the switch:
    /// at its start, at each start of the hints, at "Pause hints", at each
    /// switch, on the one-second tick, and when the power signals change.
    /// Only a change wakes it.
    pub(super) fn feed_gaze(&self) {
        let Some(g) = &self.gaze else {
            return;
        };
        let c = g.control();
        if let Some(r) = &self.running {
            c.set_monitors(r.engine.monitors().to_vec());
        }
        // The hints can't run, as without Accessibility: nothing would read
        // gaze. A restart stops and starts them before this is called.
        c.set_paused(hints_pause(
            self.state.paused,
            self.running.is_some(),
            self.power.locked,
        ));
        c.set_locked(self.power.locked);
        c.set_asleep(self.power.asleep);
        c.set_power(self.power.low_power, self.power.hot);
        c.set_input_idle(input_idle(
            hootkey_a11y::mac::seconds_since_input(),
            self.used,
            hootkey_core::Timestamp::now(),
        ));
        c.set_on(self.settings.gaze);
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

    /// Gaze as the config says, at launch and after a reload: on only with
    /// the camera allowed, and macOS asked if it hasn't been.
    pub(super) fn apply_gaze(&mut self) {
        self.gaze_problem = None;
        // On again once the camera is found allowed. While macOS asks, its
        // answer does that.
        let now = std::mem::take(&mut self.settings.gaze);
        let before = std::mem::replace(&mut self.file_gaze, now);
        let (asking, switch_on) = reload(self.asking, before, now);
        self.asking = asking;
        if switch_on {
            self.switch_on(false);
        }
        self.feed_gaze();
        self.show_camera();
    }

    /// The menu's "Camera": off at once, written to the config; on once
    /// macOS allows the camera.
    pub(super) fn toggle_camera(&mut self) {
        self.gaze_problem = None;
        if self.asking.is_some() {
            // Greyed meanwhile; a click that came before it was is let go.
        } else if self.settings.gaze {
            self.settings.gaze = false;
            tracing::info!(on = false, "gaze: switched from the menu");
            self.save_gaze(false);
            self.feed_gaze();
        } else {
            self.switch_on(true);
        }
        self.show_camera();
    }

    /// Switches gaze on if macOS allows the camera, and asks it if it
    /// hasn't been asked.
    fn switch_on(&mut self, from_menu: bool) {
        match switch_on_by(camera_access().map_err(|e| e.to_string())) {
            SwitchOn::On => self.gaze_allowed(from_menu),
            SwitchOn::Ask => self.ask_for_camera(Asked::gaze(from_menu)),
            SwitchOn::Kept(why) => self.camera_refused(why),
            SwitchOn::Problem(why) => {
                tracing::warn!("gaze: can't switch on: {why}");
                self.gaze_problem = Some(why);
            }
        }
    }

    /// The camera is allowed: gaze goes on, and the switch is saved if it
    /// came from the menu.
    fn gaze_allowed(&mut self, from_menu: bool) {
        self.refusal = None;
        self.settings.gaze = true;
        if from_menu {
            tracing::info!(on = true, "gaze: switched from the menu");
            self.save_gaze(true);
        }
        self.start_gaze();
        // The calibration was checked as the hints started.
        self.feed_gaze();
    }

    /// Writes the switch to the config. If it can't be, the switch still
    /// holds until Hootkey quits or the config is reloaded, and the owl's
    /// dot says so until then, or until a switch is saved.
    fn save_gaze(&mut self, on: bool) {
        self.gaze_unsaved = match config::write_gaze(&self.paths.config, on) {
            Ok(()) => {
                self.file_gaze = on;
                None
            }
            Err(e) => {
                tracing::warn!(on, "gaze: the switch wasn't saved: {e}");
                Some(format!("the camera's switch wasn't saved: {e}"))
            }
        };
    }

    /// macOS keeps the camera: gaze stays off, and the menu says why.
    pub(super) fn camera_refused(&mut self, why: Refusal) {
        tracing::warn!(?why, "gaze: macOS keeps the camera from Hootkey");
        self.settings.gaze = false;
        self.refusal = Some(why);
        self.feed_gaze();
    }

    /// Asks macOS for the camera, for `what`. Its dialog shows once; the
    /// answer comes on the main queue. A build without the reason in its
    /// Info.plist isn't asked, as macOS would end it.
    pub(super) fn ask_for_camera(&mut self, what: Asked) {
        let answered = |allowed: bool| {
            DispatchQueue::main().exec_async(move || {
                with_app_or_later(App::camera_answered, allowed);
            });
        };
        match ask_for_camera(answered) {
            Ok(()) => {
                tracing::info!(?what, "gaze: asking macOS for the camera");
                self.asking = Some(what);
            }
            Err(why) => {
                tracing::warn!("gaze: can't ask for the camera: {why}");
                if what.gaze {
                    self.gaze_problem = Some(format!("the camera can't be asked for: {why}"));
                }
                if what.calibrate {
                    self.calibration_unasked(&why);
                }
            }
        }
        self.show_camera();
    }

    /// The user answered macOS's question about the camera.
    fn camera_answered(&mut self, allowed: bool) {
        let Some(asked) = self.asking.take() else {
            return;
        };
        tracing::info!(allowed, ?asked, "gaze: the camera was asked for");
        let answer = asked.answer(allowed);
        if answer.refused {
            self.camera_refused(Refusal::Refused);
        }
        if let Some(save) = answer.gaze_on {
            self.gaze_allowed(save);
        }
        if let Some(start) = answer.dots {
            self.calibration_answered(start);
        }
        self.show_camera();
    }

    /// The menu's line: System Settings at Camera.
    pub(super) fn show_camera_settings(&self) {
        tracing::info!("gaze: opening System Settings at Camera");
        crate::mac::access::open_camera_settings();
    }

    /// Once a second while the line is there: whether macOS allows the
    /// camera by now. The line then goes; the switch stays off until it is
    /// clicked.
    pub(super) fn follow_refusal(&mut self) {
        if self.refusal.is_some() && matches!(camera_access(), Ok(CameraAccess::Allowed)) {
            tracing::info!("gaze: the camera is allowed now");
            self.refusal = None;
        }
    }

    /// The displays changed and the hints don't run, paused or not started
    /// again: with one, nothing asks for a calibration, as with the hints
    /// running, and a check still on its way is let go. The hints check
    /// again as they start.
    pub(super) fn displays_changed_unrun(&mut self, now: &[Monitor]) {
        if one_monitor(now) {
            self.gaze_checks += 1;
            if self.gaze_check.take().is_some() {
                self.show_camera();
            }
        }
    }

    /// The displays the hints run on; none while they don't.
    pub(super) fn monitors(&self) -> &[Monitor] {
        self.running
            .as_ref()
            .map_or(&[][..], |r| r.engine.monitors())
    }

    /// Checks `gaze.json` against the camera and the displays, off the main
    /// thread, as listing the cameras takes a moment: at each start of the
    /// hints, and after a calibration is saved. With one display there is
    /// nothing to check.
    pub(super) fn check_calibration(&mut self) {
        let path = self.paths.gaze();
        self.gaze_checks += 1;
        // No calibration is for one display, and none is asked for, also
        // once the hints are paused and the displays aren't known: back at
        // the desk, the check runs again.
        if self
            .running
            .as_ref()
            .is_some_and(|r| one_monitor(r.engine.monitors()))
        {
            self.gaze_check = None;
            return;
        }
        // Only a file that isn't there is missing: one that can't be read,
        // or a folder in its place, is the check's to call unusable.
        if matches!(path.try_exists(), Ok(false)) {
            self.apply_check((self.gaze_checks, Check::Missing));
            return;
        }
        let Some(r) = &self.running else {
            return;
        };
        let monitors = r.engine.monitors().to_vec();
        let n = self.gaze_checks;
        let config = self.gaze_config();
        let spawned = thread::Builder::new()
            .name("hootkey-gaze-check".into())
            .spawn(move || {
                let check = hootkey_gaze::mac::check(&config, &monitors);
                DispatchQueue::main().exec_async(move || {
                    with_app_or_later(App::apply_check, (n, check));
                });
            });
        if let Err(e) = spawned {
            tracing::warn!("gaze: can't check the calibration: {e}");
        }
    }

    /// A check's answer, if it is the newest. The menu asks for a
    /// calibration from it while gaze is on.
    fn apply_check(&mut self, (n, check): (u64, Check)) {
        if n != self.gaze_checks || self.gaze_check.as_ref() == Some(&check) {
            return;
        }
        log_check(&check);
        self.gaze_check = Some(check);
        self.show_camera();
    }

    /// A saved calibration fits the camera and displays it was made for; the
    /// check runs again, in case another camera took the name since.
    pub(super) fn calibration_saved(&mut self) {
        // A check started before this would answer for the old file.
        self.gaze_checks += 1;
        self.gaze_check = Some(Check::Fits);
        self.check_calibration();
    }

    /// Once a minute: the check again if its answer may be out of date
    /// ([`check_again`]).
    pub(super) fn recheck_calibration(&mut self) {
        let status = self.gaze.as_ref().map(|g| g.read().status);
        if check_again(self.gaze_check.as_ref(), status) {
            self.check_calibration();
        }
    }

    /// The menu's "Camera" and "Calibrate camera", the owl's dot for gaze's
    /// ask, and the camera's line.
    pub(super) fn show_camera(&mut self) {
        let on = self.settings.gaze;
        let monitors = self.monitors();
        let calibrating = matches!(self.calibrate, Some(Calibrate::Dots(_)));
        let asking = self.asking.is_some();
        let words = camera_words(on, asking, self.refusal, || {
            let read = self.gaze.as_ref().map(GazeSource::read);
            let panicked = self.gaze.as_ref().is_some_and(Gaze::panicked);
            camera_state(on, calibrating, panicked, read.as_ref(), monitors)
        });
        let check = self.gaze_check.as_ref();
        let gaze = self.gaze.as_ref().map(|g| g.read().status);
        let view = CameraView {
            on,
            words,
            can_switch: !asking,
            can_calibrate: can_calibrate(self.running.is_some(), calibrating, monitors) && !asking,
            calibrate: calibrate_words(asks_again(on, monitors, check, gaze), monitors),
            ask: self
                .gaze_unsaved
                .clone()
                .or_else(|| self.gaze_problem.clone())
                .or_else(|| stopped_ask(on, self.gaze_waits, monitors).map(Into::into))
                .or_else(|| calibration_ask(on, monitors, check, gaze)),
            refused: self.refusal == Some(Refusal::Refused),
        };
        if let Some(menu) = &mut self.menu {
            menu.show_camera(view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_says_why_macos_keeps_the_camera() {
        let shared = || "paused".to_owned();
        assert_eq!(camera_words(true, false, None, shared), "paused");
        assert_eq!(camera_words(false, true, None, shared), "asking macOS");
        let refused = Some(Refusal::Refused);
        assert_eq!(camera_words(false, true, refused, shared), "asking macOS");
        assert_eq!(camera_words(false, false, refused, shared), "not allowed");
        assert_eq!(
            camera_words(false, false, Some(Refusal::Restricted), shared),
            "blocked on this Mac"
        );
        // Allowed since, and switched on: the refusal is old.
        assert_eq!(camera_words(true, false, refused, shared), "paused");
    }

    #[test]
    fn what_macos_says_decides_the_switch() {
        assert_eq!(switch_on_by(Ok(CameraAccess::Allowed)), SwitchOn::On);
        assert_eq!(switch_on_by(Ok(CameraAccess::NotAsked)), SwitchOn::Ask);
        assert_eq!(
            switch_on_by(Ok(CameraAccess::Refused)),
            SwitchOn::Kept(Refusal::Refused)
        );
        assert_eq!(
            switch_on_by(Ok(CameraAccess::Restricted)),
            SwitchOn::Kept(Refusal::Restricted)
        );
        assert_eq!(
            switch_on_by(Err("no camera".into())),
            SwitchOn::Problem("the camera can't be used: no camera".into())
        );
    }

    #[test]
    fn an_answer_does_what_was_asked_for() {
        let none = Answer {
            gaze_on: None,
            refused: false,
            dots: None,
        };
        // A click on "Camera": on and written, or kept off.
        let click = Asked::gaze(true);
        assert_eq!(
            click.answer(true),
            Answer {
                gaze_on: Some(true),
                ..none
            }
        );
        let refused = Answer {
            refused: true,
            ..none
        };
        assert_eq!(click.answer(false), refused);
        // On in the config: on, and the file says so already.
        assert_eq!(Asked::gaze(false).answer(true).gaze_on, Some(false));
        // A calibration: its dots, and gaze as it was.
        assert_eq!(
            Asked::CALIBRATE.answer(true),
            Answer {
                dots: Some(true),
                ..none
            }
        );
        assert_eq!(
            Asked::CALIBRATE.answer(false),
            Answer {
                dots: Some(false),
                ..refused
            }
        );
        // Nothing left to do after a reload: a refusal is still kept.
        assert_eq!(Asked::default().answer(true), none);
        assert_eq!(Asked::default().answer(false), refused);
    }

    #[test]
    fn what_a_reload_does_while_macos_asks() {
        // Not asking: the file decides.
        assert_eq!(reload(None, false, true), (None, true));
        assert_eq!(reload(None, true, true), (None, true));
        assert_eq!(reload(None, true, false), (None, false));
        // A click on "Camera" isn't in the file yet: a reload of a file that
        // still says off keeps it.
        let click = Some(Asked::gaze(true));
        assert_eq!(reload(click, false, false), (click, false));
        // Switched on in the file meanwhile: on, with nothing to write.
        let on = Some(Asked {
            gaze: true,
            ..Asked::default()
        });
        assert_eq!(reload(click, false, true), (on, false));
        // Calibrating, and the file now says on: gaze goes on with the dots.
        let both = Asked {
            gaze: true,
            ..Asked::CALIBRATE
        };
        assert_eq!(
            reload(Some(Asked::CALIBRATE), false, true),
            (Some(both), false)
        );
        // Or still says on, with gaze on as macOS asks again for the dots,
        // as after its permission was reset: gaze stays on with the answer.
        assert_eq!(
            reload(Some(Asked::CALIBRATE), true, true),
            (Some(both), false)
        );
        // And still says off: the dots alone.
        let dots = Some(Asked::CALIBRATE);
        assert_eq!(reload(dots, false, false), (dots, false));
        // On at launch, and the file now says off: the answer leaves it off.
        assert_eq!(
            reload(Some(Asked::gaze(false)), true, false),
            (Some(Asked::default()), false)
        );
    }
}
