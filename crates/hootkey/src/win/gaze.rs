// SPDX-License-Identifier: GPL-3.0-or-later
//! Gaze in the app (M4's step 7). With `gaze = "on"` in the config, or the
//! tray's "Camera" checked, which writes it there, the gaze thread runs and
//! the engine reads its estimate at each hotkey. The app tells it what
//! pauses it: the tray's pause, the session's lock, sleep, and the time
//! since the last input, on the one-second tick. Calibrating starts the
//! same thread when gaze is off, and reads the camera through "off", the
//! tray's pause and idle, not through the lock or sleep.
//!
//! The tray's camera item and tooltip say what gaze is doing. While gaze
//! is on, the owl's dot asks for a calibration when there is none, or
//! when the camera or the monitors changed since; while it is off, nothing
//! is asked.

#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;
use std::thread;

use hootkey_core::{Monitor, MonitorId};
use hootkey_gaze::win::start as start_gaze;
use hootkey_gaze::{Check, GazeConfig, GazeRead, GazeSource, GazeStatus, monitor_names};

use super::calibrate::{Calibrate, ask_again};
use super::{ASLEEP, App, sys};
use crate::config;

/// The tray's ask when gaze is on without a calibration.
const CALIBRATE_FIRST: &str = "calibrate the camera to use it";

/// What gaze is doing, for the tray: after "Camera: ". `read` is None
/// when the gaze thread couldn't start.
pub fn camera_state(
    on: bool,
    calibrating: bool,
    read: Option<&GazeRead>,
    monitors: &[Monitor],
) -> String {
    if calibrating {
        return "calibrating".into();
    }
    if !on {
        return "off".into();
    }
    let Some(read) = read else {
        return "can't start".into();
    };
    let words = match read.status {
        // On, before the thread has seen it.
        GazeStatus::Off | GazeStatus::Starting => "starting",
        GazeStatus::Paused => "paused",
        GazeStatus::Uncalibrated => "not calibrated",
        GazeStatus::NoFace => "no face",
        GazeStatus::Lost => "lost, trying again",
        GazeStatus::Tracking => match read.estimate() {
            Some(e) => return monitor_name(e.monitor, monitors),
            None => "unsure",
        },
    };
    words.into()
}

/// The monitor as calibration's report names it.
fn monitor_name(id: MonitorId, monitors: &[Monitor]) -> String {
    monitor_names(monitors)
        .into_iter()
        .find(|(m, _)| *m == id)
        .map_or_else(|| format!("display {}", id.0), |(_, name)| name)
}

/// The tray's ask for a calibration, after "Hootkey: " in its tooltip:
/// only while gaze is on, and once the calibration was checked.
pub fn calibration_ask(on: bool, check: Option<&Check>) -> Option<String> {
    match check.filter(|_| on)? {
        Check::Missing => Some(CALIBRATE_FIRST.into()),
        c => ask_again(c),
    }
}

/// The calibration item says "again": gaze is on, and the camera or the
/// monitors changed since, or the file can't be used.
pub fn asks_again(on: bool, check: Option<&Check>) -> bool {
    on && matches!(check, Some(Check::Changed(_) | Check::Unusable(_)))
}

/// The check found a file it couldn't use, but gaze reads the camera with
/// it: the file could only not be read just then, so the tray's ask may be
/// out of date.
pub fn check_again(check: Option<&Check>, gaze: Option<GazeStatus>) -> bool {
    matches!(check, Some(Check::Unusable(_)))
        && matches!(gaze, Some(GazeStatus::NoFace | GazeStatus::Tracking))
}

impl App {
    /// The gaze thread's settings: the config's camera, and `gaze.json`.
    pub(super) fn gaze_config(&self) -> GazeConfig {
        GazeConfig {
            camera: self.settings.camera.clone(),
            ..GazeConfig::new(self.paths.gaze())
        }
    }

    /// Starts the gaze thread if it isn't running, and hands the engine
    /// its reads. It is told everything at once, so it opens the camera
    /// only if it should.
    pub(super) fn ensure_gaze(&mut self) -> Result<(), String> {
        if self.gaze.is_some() {
            return Ok(());
        }
        let gaze = start_gaze(self.gaze_config()).map_err(|e| e.to_string())?;
        tracing::info!(camera = %self.settings.camera, "gaze: started");
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().gaze = Some(gaze.reader());
        }
        self.gaze = Some(gaze);
        self.feed_gaze();
        Ok(())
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
    /// at a start, on the one-second tick, and when the lock, sleep or the
    /// tray's pause change. Only a change wakes the thread.
    pub(super) fn feed_gaze(&self) {
        let Some(g) = &self.gaze else {
            return;
        };
        let c = g.control();
        if let Some(r) = &self.running {
            c.set_monitors(r.engine.monitors().to_vec());
        }
        c.set_paused(self.paused);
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
        let monitors = self
            .running
            .as_ref()
            .map_or(&[][..], |r| r.engine.monitors());
        camera_state(self.settings.gaze, calibrating, read.as_ref(), monitors)
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::{GlobalPoint, Timestamp};
    use hootkey_gaze::{Change, GazeEstimate, MonitorOrder, Newest};

    use super::*;

    fn desk() -> Vec<Monitor> {
        let m = |id: u32, x: f64| Monitor {
            id: MonitorId(id),
            name: format!(r"\\.\DISPLAY{id}"),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary: x == 0.0,
        };
        vec![m(6, 0.0), m(1, -2560.0), m(5, 2560.0)]
    }

    const AT: Timestamp = Timestamp(1_000_000_000);

    fn read(status: GazeStatus, newest: Newest) -> GazeRead {
        GazeRead {
            at: AT,
            status,
            newest,
        }
    }

    fn estimate(monitor: u32) -> GazeEstimate {
        GazeEstimate {
            monitor: MonitorId(monitor),
            confidence: 0.9,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            at: AT,
            order: MonitorOrder::new([MonitorId(monitor)]),
        }
    }

    #[test]
    fn the_camera_item_says_what_gaze_is_doing() {
        let desk = desk();
        let state =
            |on, calibrating, r: Option<GazeRead>| camera_state(on, calibrating, r.as_ref(), &desk);
        let tracking = |m, usable| {
            let newest = if usable {
                Newest::Usable(estimate(m))
            } else {
                Newest::Refused(estimate(m))
            };
            Some(read(GazeStatus::Tracking, newest))
        };
        assert_eq!(state(false, false, None), "off");
        assert_eq!(state(false, false, tracking(1, true)), "off");
        assert_eq!(state(false, true, None), "calibrating");
        assert_eq!(state(true, true, tracking(1, true)), "calibrating");
        assert_eq!(state(true, false, None), "can't start");
        for (status, words) in [
            (GazeStatus::Off, "starting"),
            (GazeStatus::Starting, "starting"),
            (GazeStatus::Paused, "paused"),
            (GazeStatus::Uncalibrated, "not calibrated"),
            (GazeStatus::NoFace, "no face"),
            (GazeStatus::Lost, "lost, trying again"),
            (GazeStatus::Tracking, "unsure"),
        ] {
            assert_eq!(state(true, false, Some(read(status, Newest::None))), words);
        }
        assert_eq!(state(true, false, tracking(1, true)), "the left monitor");
        assert_eq!(state(true, false, tracking(5, true)), "the right monitor");
        assert_eq!(state(true, false, tracking(5, false)), "unsure");
        // A monitor the engine doesn't have.
        assert_eq!(state(true, false, tracking(9, true)), "display 9");
    }

    #[test]
    fn the_tray_asks_for_a_calibration_only_while_gaze_is_on() {
        let changed = Check::Changed(Change::Monitors);
        for check in [None, Some(&Check::Missing), Some(&changed)] {
            assert_eq!(calibration_ask(false, check), None);
            assert!(!asks_again(false, check));
        }
        assert_eq!(calibration_ask(true, None), None, "not checked yet");
        assert_eq!(calibration_ask(true, Some(&Check::Fits)), None);
        // The cameras couldn't be listed: no ask, as gaze checks again.
        let unchecked = Check::Unchecked("no list".into());
        assert_eq!(calibration_ask(true, Some(&unchecked)), None);
        assert!(!asks_again(true, Some(&unchecked)));
        assert_eq!(
            calibration_ask(true, Some(&Check::Missing)).as_deref(),
            Some(CALIBRATE_FIRST)
        );
        assert!(!asks_again(true, Some(&Check::Missing)));
        assert_eq!(
            calibration_ask(true, Some(&changed)).as_deref(),
            Some("calibrate the camera again: the monitors changed")
        );
        assert!(asks_again(true, Some(&changed)));
        assert!(asks_again(true, Some(&Check::Unusable("version 2".into()))));
        assert!(CALIBRATE_FIRST.len() <= super::super::tray::PROBLEM_MAX);
    }

    #[test]
    fn an_unusable_file_is_checked_again_once_gaze_works_with_it() {
        let unusable = Check::Unusable("in use by another process".into());
        for status in [GazeStatus::NoFace, GazeStatus::Tracking] {
            assert!(check_again(Some(&unusable), Some(status)), "{status:?}");
            let changed = Check::Changed(Change::Monitors);
            for check in [None, Some(&Check::Fits), Some(&changed)] {
                assert!(!check_again(check, Some(status)), "{check:?}");
            }
        }
        // Gaze hasn't read the file either, or isn't on.
        for status in [
            None,
            Some(GazeStatus::Off),
            Some(GazeStatus::Starting),
            Some(GazeStatus::Paused),
            Some(GazeStatus::Uncalibrated),
            Some(GazeStatus::Lost),
        ] {
            assert!(!check_again(Some(&unusable), status), "{status:?}");
        }
    }
}
