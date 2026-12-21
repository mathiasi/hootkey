// SPDX-License-Identifier: GPL-3.0-or-later
//! Calibrating the camera (M4's step 6), from the tray's "Calibrate
//! camera": Windows' part. What both apps say and decide is in
//! [`crate::calibration`]; the tray, the timers, the beeps and the hook are
//! here.
//!
//! When the camera or the monitors change, a saved calibration no longer
//! fits: while gaze is on, the tray asks for another ([`ask_again`]).
//! That is checked off the main thread at each start of hints, as listing
//! the cameras takes a moment.
//!
//! Calibration needs hints running: it draws on their overlays and grabs
//! the keyboard through their hook. A pause, the lock, new displays or a
//! full-screen app in front end it, and so does a lost GPU device.

#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::thread;

use hootkey_core::{Monitor, Timestamp};
use hootkey_gaze::win::monitor_device;
use hootkey_gaze::{Calibration, Change, Check, Flow, FlowTiming, Sound, calibrated_monitors};
use hootkey_input::{HookEvent, KeyboardGrab};
use hootkey_overlay::OverlayRenderer;
use hootkey_overlay::win::monitors;

use super::{App, DISPLAY_MESSAGES, TIMER_CALIBRATE, TIMER_NOTE, TIMER_NOTE_DRAWN, sys};
use crate::calibration::{
    self, Dots, End, Input, NOTE_DRAWN_MS, NOTE_FOR_MS, TICK_MS, note_monitor, report_note,
    stopped_note,
};
use crate::exits;
use crate::invokes::Ending;

/// Calibrating, or its note on screen.
pub type Calibrate = calibration::Calibrate<Start>;

/// What Windows changes that the dots look at.
pub struct Start {
    /// [`DISPLAY_MESSAGES`] at the start: a display change since, even one
    /// undone before Hootkey looked, means nothing is saved.
    displays: u64,
    /// The overlays' [`WinOverlay::losses`](hootkey_overlay::win::WinOverlay::losses)
    /// at the start: another since means a dot went, and the dots stop.
    losses: u64,
}

/// The tone for a sound: higher for the samples' start, as Spike N's
/// passes began, and lower for their end.
pub fn tone(s: Sound) -> (u32, u32) {
    match s {
        Sound::Start => (880, 120),
        Sound::End => (660, 200),
    }
}

/// The tray's words asking for a new calibration, if this check calls for
/// one: after the words "Hootkey: " in its tooltip.
pub fn ask_again(check: &Check) -> Option<String> {
    let why = match check {
        Check::Missing | Check::Fits | Check::Unchecked(_) => return None,
        Check::Changed(Change::Monitors) => "the monitors changed",
        Check::Changed(Change::Camera) => "it's another camera",
        Check::Unusable(_) => "gaze.json can't be used",
    };
    Some(format!("calibrate the camera again: {why}"))
}

impl App {
    /// The tray's "Calibrate camera".
    pub(super) fn start_calibration(&mut self) {
        if matches!(self.calibrate, Some(Calibrate::Dots(_))) {
            return;
        }
        if self.running.is_none() {
            tracing::info!("calibrating needs hints running; they aren't");
            return;
        }
        self.take_down(Ending::Cancel);
        // Whether a full-screen app is in front now, not at the last
        // second's check: only one coming to the front ends calibration, so
        // one already there wouldn't. Its dots would cover that app, which
        // D-011's pass for an invoke doesn't cover, so it doesn't start, and
        // no note covers the app either.
        self.check_fullscreen();
        let Some(r) = self.running.as_ref() else {
            return;
        };
        if r.fullscreen.is_some() {
            tracing::info!("gaze: not calibrating: a full-screen app is in front");
            return;
        }
        let monitors: Result<Vec<(Monitor, String)>, String> = r
            .engine
            .monitors()
            .iter()
            .map(|m| {
                monitor_device(&m.name)
                    .map(|d| (m.clone(), d))
                    .ok_or_else(|| format!("display {} has no device ID", m.id.0))
            })
            .collect();
        let flow = monitors.and_then(|m| {
            Flow::new(&m, Timestamp::now(), FlowTiming::DEFAULT).map_err(|e| e.to_string())
        });
        let flow = match flow {
            Ok(f) => f,
            Err(why) => {
                tracing::warn!("gaze: can't calibrate: {why}");
                self.show_calibration_note(&stopped_note(&why));
                return;
            }
        };
        // The same thread as for hints when gaze is on.
        if let Err(e) = self.ensure_gaze() {
            tracing::warn!("gaze: can't calibrate: {e}");
            self.show_calibration_note(&stopped_note(&e));
            return;
        }
        // Only the timer moves the dots on and ends them: without it, the
        // camera and the keyboard would stay taken until Esc.
        if let Err(e) = self.window.try_set_timer(TIMER_CALIBRATE, TICK_MS) {
            let why = format!("its timer couldn't start: {e}");
            tracing::warn!("gaze: can't calibrate: {why}");
            self.show_calibration_note(&stopped_note(&why));
            return;
        }
        let (tx, events) = channel();
        if let Some(g) = &self.gaze {
            g.control().calibrate(tx);
        }
        self.window.kill_timer(TIMER_NOTE);
        self.window.kill_timer(TIMER_NOTE_DRAWN);
        self.grab(true);
        let names: Vec<u32> = flow.monitors().iter().map(|m| m.id.0).collect();
        tracing::info!(monitors = ?names, dots = flow.dots(), "gaze: calibrating");
        let start = Start {
            displays: DISPLAY_MESSAGES.load(Ordering::SeqCst),
            losses: self
                .running
                .as_ref()
                .map_or(0, |r| r.engine.parts().overlay.losses()),
        };
        self.calibrate = Some(Calibrate::Dots(Box::new(Dots::new(flow, events, start))));
        self.calibration_tick();
        self.show_state();
    }

    /// Every [`TICK_MS`] while the dots are up: the frames since, the dot
    /// to show, its sound, and the end.
    pub(super) fn calibration_tick(&mut self) {
        let (Some(Calibrate::Dots(dots)), Some(r)) = (&mut self.calibrate, &mut self.running)
        else {
            self.window.kill_timer(TIMER_CALIBRATE);
            return;
        };
        // The tick's time, read before the overlay is asked: a dot drawn by
        // then is seen, as the overlay times a draw under the lock it is
        // read under, so a dot drawn in time isn't timed out.
        let now = Timestamp::now();
        // The dot went with a lost GPU device, though the overlay may have
        // drawn it again since: samples in between would be for a dot that
        // wasn't there. Seen here before the dots can end, as they do only
        // some time after the last sample.
        if r.engine.parts().overlay.losses() != dots.start.losses {
            self.fail_calibration("the graphics card was reset during it");
            return;
        }
        let tick = dots.tick(&mut r.engine.parts_mut().overlay, now);
        if let Some(s) = tick.sound {
            let (hz, ms) = tone(s);
            sys::beep(hz, ms);
        }
        match tick.end {
            None => {}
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
        // Ended, the gaze thread sends nothing more, and the dots read what
        // it sent last.
        self.stop_dots();
        // The keyboard stays grabbed through the save and the report: let
        // go between them, a key held across the save would reach the app
        // in front, and the report's grab would then swallow its release,
        // leaving it down there.
        let ids = dots.monitor_ids();
        let displays = dots.start.displays;
        let finished = match dots.finish(exits::unix_ms()) {
            Ok(f) => f,
            Err(why) => {
                tracing::warn!("gaze: calibration stopped: {why}");
                self.show_calibration_note(&stopped_note(&why));
                return;
            }
        };
        // A display change is handled 500 ms late, so the dots can end
        // first: their samples may be for monitors that have moved. One
        // undone within those 500 ms is never handled, so any change
        // Windows sent counts, not only one still there.
        let saved = calibration::save(&finished, &self.paths.gaze(), |c| {
            DISPLAY_MESSAGES.load(Ordering::SeqCst) == displays && displays_unchanged(c)
        });
        calibration::log_report(&finished, &ids, &saved);
        if saved.is_ok() {
            if let Some(g) = &self.gaze {
                g.control().reload_calibration();
            }
            // A check started before this would answer for the old file.
            self.checks += 1;
            // Made for this camera and these monitors, it fits; the check
            // says otherwise if another camera has taken the name since.
            self.gaze_check = Some(Check::Fits);
            self.check_calibration();
        }
        self.show_calibration_note(&report_note(&finished, &saved));
    }

    /// The dots' end: the camera goes, as do the dot and its timer. The
    /// keyboard stays grabbed, for a note to follow.
    fn stop_dots(&mut self) {
        self.window.kill_timer(TIMER_CALIBRATE);
        if let Some(g) = &self.gaze {
            g.control().end_calibration();
        }
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().overlay.hide_all();
        }
    }

    /// Shows `text` on the primary monitor, with the keyboard grabbed so
    /// that any key closes it, for [`NOTE_FOR_MS`] at most. A note the
    /// overlay refuses, or one whose timer Windows refuses, lets the
    /// keyboard go: a key would close a note that isn't there, and nothing
    /// would take it down but a key. So does one not drawn in
    /// [`NOTE_DRAWN_MS`], as [`App::check_calibration_note`] finds.
    fn show_calibration_note(&mut self, text: &str) {
        // A full-screen app that came to the front while this thread was
        // busy, as during a slow save, isn't handled yet: its foreground
        // event waits for this thread. Checked afresh, it keeps the note
        // off, as the note would cover it.
        self.check_fullscreen();
        let Some(r) = self.running.as_mut() else {
            self.calibrate = None;
            return;
        };
        let fullscreen = r.fullscreen.is_some();
        let primary = note_monitor(r.engine.monitors());
        let overlay = &mut r.engine.parts_mut().overlay;
        let mut shown = calibration::show_note(overlay, primary, text, fullscreen);
        for (timer, ms) in [(TIMER_NOTE, NOTE_FOR_MS), (TIMER_NOTE_DRAWN, NOTE_DRAWN_MS)] {
            if shown.is_ok() {
                shown = self
                    .window
                    .try_set_timer(timer, ms)
                    .map_err(|e| format!("its timer couldn't start: {e}"));
            }
        }
        if let Err(e) = shown {
            tracing::warn!("gaze: the calibration's note: {e}");
            self.window.kill_timer(TIMER_NOTE);
            self.window.kill_timer(TIMER_NOTE_DRAWN);
            overlay.hide_all();
            self.calibrate = None;
            self.grab(false);
            self.show_state();
            return;
        }
        self.grab(true);
        self.calibrate = Some(Calibrate::Note);
        self.show_state();
    }

    /// [`NOTE_DRAWN_MS`] after a note went up: one not drawn by then, such
    /// as one its render thread couldn't lay out, lets the keyboard go.
    pub(super) fn check_calibration_note(&mut self) {
        if !matches!(self.calibrate, Some(Calibrate::Note)) {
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
    pub(super) fn close_calibration_note(&mut self) {
        self.window.kill_timer(TIMER_NOTE);
        self.window.kill_timer(TIMER_NOTE_DRAWN);
        if !matches!(self.calibrate, Some(Calibrate::Note)) {
            return;
        }
        self.calibrate = None;
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().overlay.hide_all();
        }
        self.grab(false);
        self.show_state();
    }

    /// Ends calibration and its note at once, as Esc does, or as stopping
    /// hints must.
    pub(super) fn cancel_calibration(&mut self, why: &str) {
        match self.calibrate {
            Some(Calibrate::Dots(_)) => {
                tracing::info!("gaze: calibration cancelled: {why}");
                self.calibrate = None;
                self.stop_dots();
            }
            Some(Calibrate::Note) => self.calibrate = None,
            None => return,
        }
        self.window.kill_timer(TIMER_NOTE);
        self.window.kill_timer(TIMER_NOTE_DRAWN);
        if let Some(r) = self.running.as_mut() {
            r.engine.parts_mut().overlay.hide_all();
        }
        self.grab(false);
        self.show_state();
    }

    /// A hook event while calibrating or its note is up: true if it was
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

    /// Whether a saved calibration still fits the camera and these
    /// monitors, off the main thread. Without a file, it is missing.
    pub(super) fn check_calibration(&mut self) {
        let path = self.paths.gaze();
        self.checks += 1;
        // Only a file that isn't there is missing: one that can't be read,
        // or a folder in its place, is the check's to call unusable.
        if matches!(path.try_exists(), Ok(false)) {
            self.apply_check(self.checks, Check::Missing);
            return;
        }
        let Some(r) = &self.running else {
            return;
        };
        let monitors = r.engine.monitors().to_vec();
        let (n, tx, window) = (self.checks, self.checks_tx.clone(), self.window);
        let config = self.gaze_config();
        let spawned = thread::Builder::new()
            .name("hootkey-gaze-check".into())
            .spawn(move || {
                let check = hootkey_gaze::win::check(&config, &monitors);
                if tx.send((n, check)).is_ok() {
                    window.wake();
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("gaze: can't check the calibration: {e}");
        }
    }

    /// A check's answer, if it is the newest. The tray asks for a
    /// calibration from it while gaze is on.
    pub(super) fn apply_check(&mut self, n: u64, check: Check) {
        if n != self.checks || self.gaze_check.as_ref() == Some(&check) {
            return;
        }
        match (&check, ask_again(&check)) {
            (Check::Unusable(why), Some(ask)) => tracing::warn!("gaze: {ask}: {why}"),
            (_, Some(ask)) => tracing::warn!("gaze: {ask}"),
            (Check::Missing, None) => tracing::info!("gaze: no calibration yet"),
            // No ask: gaze checks the file again as it opens the camera,
            // and the camera item says if it can't be used.
            (Check::Unchecked(why), None) => {
                tracing::warn!("gaze: the calibration's camera wasn't checked: {why}");
            }
            (_, None) => tracing::info!("gaze: the calibration fits"),
        }
        self.gaze_check = Some(check);
        self.show_state();
    }
}

/// Whether the displays are still the ones `c` was made on, read afresh.
fn displays_unchanged(c: &Calibration) -> bool {
    monitors()
        .ok()
        .and_then(|now| calibrated_monitors(&now, |m| monitor_device(&m.name)))
        .is_some_and(|now| c.same_setup(&c.camera, &now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_asks_again_only_when_something_changed() {
        assert_eq!(ask_again(&Check::Missing), None);
        assert_eq!(ask_again(&Check::Fits), None);
        assert_eq!(ask_again(&Check::Unchecked("COM failed".into())), None);
        assert_eq!(
            ask_again(&Check::Changed(Change::Monitors)).as_deref(),
            Some("calibrate the camera again: the monitors changed")
        );
        assert_eq!(
            ask_again(&Check::Changed(Change::Camera)).as_deref(),
            Some("calibrate the camera again: it's another camera")
        );
        let unusable = ask_again(&Check::Unusable("version 2".into())).unwrap();
        assert!(unusable.ends_with("gaze.json can't be used"));
        // It fits the tooltip after "Hootkey: ".
        for c in [
            Check::Changed(Change::Monitors),
            Check::Changed(Change::Camera),
        ] {
            let ask = ask_again(&c).unwrap();
            assert!(ask.len() <= super::super::tray::PROBLEM_MAX, "{ask}");
        }
    }

    #[test]
    fn the_samples_start_higher_than_they_end() {
        assert!(tone(Sound::Start).0 > tone(Sound::End).0);
    }
}
