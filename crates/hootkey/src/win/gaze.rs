// SPDX-License-Identifier: GPL-3.0-or-later
//! Gaze in the app (M4's step 7). With `gaze = "on"` in the config, or the
//! tray's "Camera" checked, which writes it there, the gaze thread runs and
//! the engine reads its estimate at each hotkey. The app tells it what
//! pauses it: the tray's pause or hints that can't run, the session's
//! lock, sleep, and the time since the last input, at each change and on
//! the one-second tick. Calibrating starts the same thread when gaze is
//! off, and reads the camera through "off", the tray's pause and idle, not
//! through the lock or sleep.
//!
//! With one monitor, gaze pauses itself and the tray asks for nothing
//! ([`crate::gaze`]).
//!
//! A gaze thread that panicked is started again, without the hints
//! ([`App::check_gaze`]).
//!
//! The tray's camera item and tooltip say what gaze is doing. While gaze
//! is on with more than one monitor, the owl's dot asks for a calibration
//! when there is none, or when the camera or the monitors changed since;
//! while it is off, nothing is asked.

#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;
use std::thread;
use std::time::Instant;

use hootkey_gaze::win::start as start_gaze;
use hootkey_gaze::{Gaze, GazeConfig, GazeSource};

use super::calibrate::Calibrate;
use super::{ASLEEP, App, sys};
use crate::config;
use crate::gaze::{camera_state, hints_pause};
use crate::workers::Next;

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
        let gaze = start_gaze(self.gaze_config()).map_err(|e| e.to_string())?;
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

    /// Once a minute: starts the gaze thread again if it panicked while gaze
    /// is on, or has the tray say so ([`crate::workers`]). The hints go on
    /// meanwhile, also those on screen: the engine reads gaze only at the
    /// hotkey.
    pub(super) fn check_gaze(&mut self) {
        if !self.gaze.as_ref().is_some_and(Gaze::panicked) {
            return;
        }
        let on = self.settings.gaze;
        match self.gaze_restarts.gaze_panicked(on, Instant::now()) {
            None => {}
            Some(Next::Restart) => {
                tracing::error!("the gaze thread panicked, as exits.jsonl says; starting another");
                self.apply_gaze();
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

    /// Gaze as the config says: the thread started while it is on, and
    /// told the switch. A thread that can't start puts a dot on the owl.
    pub(super) fn apply_gaze(&mut self) {
        self.gaze_problem = None;
        if self.settings.gaze
            && let Err(e) = self.ensure_gaze()
        {
            tracing::warn!("gaze: can't start: {e}");
            self.gaze_problem = Some(format!("the camera can't start: {e}"));
        }
        self.feed_gaze();
    }

    /// Tells the gaze thread the monitors, what pauses it, and the switch:
    /// at its start, at each start of the hints, whether it works or not,
    /// on the one-second tick, and when the lock, sleep or the tray's pause
    /// change. Only a change wakes the thread. A restart stops and starts
    /// the hints before this is called, so working ones don't pause it.
    pub(super) fn feed_gaze(&self) {
        let Some(g) = &self.gaze else {
            return;
        };
        let c = g.control();
        if let Some(r) = &self.running {
            c.set_monitors(r.engine.monitors().to_vec());
        }
        c.set_paused(hints_pause(
            self.paused,
            self.running.is_some(),
            self.locked,
        ));
        c.set_locked(self.locked);
        c.set_asleep(ASLEEP.load(Ordering::Relaxed));
        c.set_input_idle(sys::input_idle());
        c.set_on(self.settings.gaze);
    }

    /// Sleep ends a calibration as the lock does (D-069): its dots, its
    /// timer and its grab go, and it is begun again from the tray. Then
    /// gaze is told, and closes the camera. On sleep's message, and on the
    /// tick in case the app was busy then.
    pub(super) fn follow_sleep(&mut self) {
        if ASLEEP.load(Ordering::Relaxed) {
            self.cancel_calibration("the computer is going to sleep");
        }
        self.feed_gaze();
    }

    /// The tray's "Camera": switches gaze and writes it to the config. If
    /// the config can't be written, the switch still holds until Hootkey
    /// quits, and the owl's dot says so until a switch is saved.
    pub(super) fn toggle_camera(&mut self) {
        let on = !self.settings.gaze;
        self.settings.gaze = on;
        self.gaze_unsaved = match config::write_gaze(&self.paths.config, on) {
            Ok(()) => {
                tracing::info!(on, "gaze: switched from the tray, and saved");
                None
            }
            Err(e) => {
                tracing::warn!(on, "gaze: switched from the tray, but not saved: {e}");
                Some(format!("the camera's switch wasn't saved: {e}"))
            }
        };
        self.apply_gaze();
        self.show_state();
    }

    /// Ends the gaze thread, as for another camera. Its end waits for the
    /// camera to close, up to 2 s, so it happens off the main thread.
    pub(super) fn drop_gaze(&mut self) {
        let Some(gaze) = self.gaze.take() else {
            return;
        };
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().gaze = None;
        }
        self.stopping.retain(|h| !h.is_finished());
        let spawned = thread::Builder::new()
            .name("hootkey-gaze-stop".into())
            .spawn(move || drop(gaze));
        // If it couldn't spawn, `gaze` was dropped here instead.
        if let Ok(h) = spawned {
            self.stopping.push(h);
        }
    }

    /// What gaze is doing, in the tray's words.
    pub(super) fn camera_words(&self) -> String {
        let calibrating = matches!(self.calibrate, Some(Calibrate::Dots(_)));
        let read = self.gaze.as_ref().map(GazeSource::read);
        camera_state(
            self.settings.gaze,
            calibrating,
            self.gaze.as_ref().is_some_and(Gaze::panicked),
            read.as_ref(),
            self.monitors(),
        )
    }
}

#[cfg(test)]
mod tests {
    use hootkey_gaze::{Change, Check, GazeConfig};

    use super::super::tray::PROBLEM_MAX;
    use crate::gaze::{CALIBRATE_FIRST, STOPPED, ask_again};

    #[test]
    fn the_default_camera_is_the_one_gaze_picks() {
        assert_eq!(crate::config::DEFAULT_CAMERA, GazeConfig::DEFAULT_CAMERA);
    }

    #[test]
    fn the_asks_fit_the_tooltip() {
        // After "Hootkey: ".
        assert!(CALIBRATE_FIRST.len() <= PROBLEM_MAX);
        assert!(STOPPED.len() <= PROBLEM_MAX);
        for c in [
            Check::Changed(Change::Monitors),
            Check::Changed(Change::Camera),
            Check::Changed(Change::CameraGone),
        ] {
            let ask = ask_again(&c).unwrap();
            assert!(ask.len() <= PROBLEM_MAX, "{ask}");
        }
    }
}
