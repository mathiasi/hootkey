// SPDX-License-Identifier: GPL-3.0-or-later
//! What both apps say about gaze, and when they ask for a calibration (M4's
//! step 7 on Windows, step 12 on the Mac): the words of the tray's and the
//! menu's "Camera" item, and the ask while gaze is on. Each app reads the
//! gaze thread and checks `gaze.json` in its own way; the rest is here.
//!
//! While gaze is on, a calibration is asked for when there is none, or
//! when the camera or the monitors changed since; on Windows with `camera =
//! "auto"`, also when its camera is gone and another is there (D-rfmhg). While it is off, nothing
//! is asked.
//!
//! With one monitor, as when a laptop leaves the desk, there is nothing to
//! choose between ([`one_monitor`]): the gaze thread keeps the camera
//! closed, the camera's item says that gaze needs two while it is on, and
//! no calibration is asked for, as none can be made. The calibration item
//! is greyed, and says that it needs two too. Back at the desk, the old one
//! fits again.
//!
//! A gaze thread that panicked is started again by the app
//! ([`crate::workers`]). Until then the camera's item says that it stopped,
//! and while it waits for its next start the owl's dot does too
//! ([`stopped_ask`]).

#![forbid(unsafe_code)]
#![cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(dead_code, reason = "only the apps on Windows and the Mac read gaze")
)]

use hootkey_core::{Monitor, MonitorId};
use hootkey_gaze::{Change, Check, GazeRead, GazeStatus, MONITOR, monitor_names};

/// The ask when gaze is on without a calibration.
pub const CALIBRATE_FIRST: &str = "calibrate the camera to use it";

/// The ask when the calibration's camera isn't plugged in, and Hootkey would
/// calibrate with another one (D-rfmhg). That may be the same webcam in
/// another USB port, where Windows can give it a new ID.
pub const CAMERA_GONE: &str = "plug the camera in where it was, or calibrate again";

/// The calibration item's words.
pub const CALIBRATE: &str = "Calibrate camera";

/// For the owl's dot, while a gaze thread that panicked again waits for its
/// next start. A reload starts it at once.
pub const STOPPED: &str = "\"Camera\" stopped working; \"Reload config\" starts it again";

/// Exactly one monitor: gaze has nothing to choose between. None, as while
/// hints are paused, isn't one: nothing is known.
pub fn one_monitor(monitors: &[Monitor]) -> bool {
    monitors.len() == 1
}

/// What gaze is doing, after "Camera: ". `read` is None when the gaze
/// thread couldn't start, and `panicked` says that it ended by itself.
pub fn camera_state(
    on: bool,
    calibrating: bool,
    panicked: bool,
    read: Option<&GazeRead>,
    monitors: &[Monitor],
) -> String {
    if calibrating {
        return "calibrating".into();
    }
    if !on {
        return "off".into();
    }
    if one_monitor(monitors) {
        return format!("needs two {MONITOR}s");
    }
    if panicked {
        return "stopped, will start again".into();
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

/// The monitor as calibration's report names it, a display on the Mac.
fn monitor_name(id: MonitorId, monitors: &[Monitor]) -> String {
    monitor_names(monitors)
        .into_iter()
        .find(|(m, _)| *m == id)
        .map_or_else(|| format!("display {}", id.0), |(_, name)| name)
}

/// The words asking for a new calibration, if this check calls for one.
pub fn ask_again(check: &Check) -> Option<String> {
    let why = match check {
        Check::Missing | Check::Fits | Check::Unchecked(_) => return None,
        Check::Changed(Change::CameraGone) => return Some(CAMERA_GONE.into()),
        Check::Changed(Change::Monitors) => &format!("the {MONITOR}s changed"),
        Check::Changed(Change::Camera) => "it's another camera",
        Check::Unusable(_) => "gaze.json can't be used",
    };
    Some(format!("calibrate the camera again: {why}"))
}

/// The check, while it still asks for anything. A camera that was gone asks
/// only while gaze is lost: it may be back before the check runs again, as
/// when a dock's monitors come up before its webcam.
fn standing(check: Option<&Check>, gaze: Option<GazeStatus>) -> Option<&Check> {
    let gone = Check::Changed(Change::CameraGone);
    check.filter(|c| **c != gone || gaze == Some(GazeStatus::Lost))
}

/// The ask for a calibration: only while gaze is on, with more than one
/// monitor, and once the calibration was checked. `gaze` is what the gaze
/// thread is doing, None if it doesn't run.
pub fn calibration_ask(
    on: bool,
    monitors: &[Monitor],
    check: Option<&Check>,
    gaze: Option<GazeStatus>,
) -> Option<String> {
    match standing(check, gaze).filter(|_| on && !one_monitor(monitors))? {
        Check::Missing => Some(CALIBRATE_FIRST.into()),
        c => ask_again(c),
    }
}

/// The ask while a gaze thread that panicked again `waits` for its next
/// start: only while gaze is on, with more than one monitor. None is known
/// while the hints don't run, and nothing reads gaze then.
pub fn stopped_ask(on: bool, waits: bool, monitors: &[Monitor]) -> Option<&'static str> {
    (on && waits && monitors.len() > 1).then_some(STOPPED)
}

/// The calibration item says "again": gaze is on, with more than one
/// monitor, and the camera or the monitors changed since, or the file
/// can't be used.
pub fn asks_again(
    on: bool,
    monitors: &[Monitor],
    check: Option<&Check>,
    gaze: Option<GazeStatus>,
) -> bool {
    on && !one_monitor(monitors)
        && matches!(
            standing(check, gaze),
            Some(Check::Changed(_) | Check::Unusable(_))
        )
}

/// Whether the hints pause gaze: they are paused, or can't run, as after a
/// start that failed. Nothing would read gaze then. Hints the session's lock
/// stopped, as on Windows, leave it to the lock, which gaze is told too: so
/// the log says it was the lock.
pub fn hints_pause(paused: bool, running: bool, locked: bool) -> bool {
    paused || !(running || locked)
}

/// Whether the calibration item can start the dots: with hints running,
/// none up already, and more than one monitor.
pub fn can_calibrate(running: bool, calibrating: bool, monitors: &[Monitor]) -> bool {
    running && !calibrating && !one_monitor(monitors)
}

/// The calibration item's words: with one monitor, why it is greyed, whether
/// gaze is on or not; else "again" when [`asks_again`] says so.
pub fn calibrate_words(again: bool, monitors: &[Monitor]) -> String {
    if one_monitor(monitors) {
        format!("{CALIBRATE} (needs two {MONITOR}s)")
    } else if again {
        format!("{CALIBRATE} again")
    } else {
        CALIBRATE.into()
    }
}

/// Logs a check of `gaze.json`, once it is the newest and differs from the
/// last.
pub fn log_check(check: &Check) {
    match (check, ask_again(check)) {
        (Check::Unusable(why), Some(ask)) => tracing::warn!("gaze: {ask}: {why}"),
        (_, Some(ask)) => tracing::warn!("gaze: {ask}"),
        (Check::Missing, None) => tracing::info!("gaze: no calibration yet"),
        // No ask: gaze checks the file again as it opens the camera, and
        // the camera item says if it can't be used.
        (Check::Unchecked(why), None) => {
            tracing::warn!("gaze: the calibration's camera wasn't checked: {why}");
        }
        (_, None) => tracing::info!("gaze: the calibration fits"),
    }
}

/// The check's answer may be out of date, so it runs again:
/// - It asks for a calibration, but gaze reads the camera with the one there
///   is: the file could only not be read just then, or the camera is back, or
///   on the USB port it had.
/// - The camera is lost: with `camera = "auto"` on Windows, whether there is
///   another one decides the ask, and that can change meanwhile.
pub fn check_again(check: Option<&Check>, gaze: Option<GazeStatus>) -> bool {
    match gaze {
        Some(GazeStatus::NoFace | GazeStatus::Tracking) => matches!(
            check,
            Some(Check::Missing | Check::Changed(_) | Check::Unusable(_))
        ),
        Some(GazeStatus::Lost) => matches!(
            check,
            Some(Check::Fits | Check::Unchecked(_) | Check::Changed(Change::CameraGone))
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    // The words each system uses, written out: the other tests build them
    // from `MONITOR`.
    #[test]
    fn the_mac_says_display_and_windows_monitor() {
        let words = camera_state(true, false, false, None, &desk()[..1]);
        let item = calibrate_words(false, &desk()[..1]);
        if cfg!(target_os = "macos") {
            assert_eq!(words, "needs two displays");
            assert_eq!(item, "Calibrate camera (needs two displays)");
        } else {
            assert_eq!(words, "needs two monitors");
            assert_eq!(item, "Calibrate camera (needs two monitors)");
        }
    }

    use hootkey_core::{GlobalPoint, Timestamp};
    use hootkey_gaze::{GazeEstimate, MonitorOrder, Newest};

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
        let state = |on, calibrating, r: Option<GazeRead>| {
            camera_state(on, calibrating, false, r.as_ref(), &desk)
        };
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
        assert_eq!(
            state(true, false, tracking(1, true)),
            format!("the left {MONITOR}")
        );
        assert_eq!(
            state(true, false, tracking(5, true)),
            format!("the right {MONITOR}")
        );
        assert_eq!(state(true, false, tracking(5, false)), "unsure");
        // A monitor the engine doesn't have.
        assert_eq!(state(true, false, tracking(9, true)), "display 9");

        // One monitor, as a laptop away from the desk: gaze is paused.
        let alone = &desk[..1];
        let paused = read(GazeStatus::Paused, Newest::None);
        let needs = format!("needs two {MONITOR}s");
        let state = |on, r, monitors| camera_state(on, false, false, r, monitors);
        assert_eq!(state(true, Some(&paused), alone), needs);
        assert_eq!(state(true, None, alone), needs);
        assert_eq!(state(false, Some(&paused), alone), "off");
        // None known, as with hints paused, isn't one.
        assert_eq!(state(true, Some(&paused), &[]), "paused");
    }

    #[test]
    fn the_camera_item_says_that_the_gaze_thread_stopped() {
        let desk = desk();
        // Whatever it was doing: only another thread does anything now.
        for status in [
            GazeStatus::Starting,
            GazeStatus::Paused,
            GazeStatus::Uncalibrated,
            GazeStatus::Lost,
        ] {
            let read = read(status, Newest::None);
            let state = |on, calibrating, monitors| {
                camera_state(on, calibrating, true, Some(&read), monitors)
            };
            assert_eq!(state(true, false, &desk), "stopped, will start again");
            assert_eq!(state(false, false, &desk), "off");
            assert_eq!(state(true, true, &desk), "calibrating");
            let needs = format!("needs two {MONITOR}s");
            assert_eq!(state(true, false, &desk[..1]), needs);
        }
    }

    #[test]
    fn the_dot_says_so_only_while_a_gaze_thread_that_is_wanted_waits() {
        let desk = desk();
        assert_eq!(stopped_ask(true, true, &desk), Some(STOPPED));
        assert_eq!(stopped_ask(true, false, &desk), None);
        assert_eq!(stopped_ask(false, true, &desk), None);
        assert_eq!(stopped_ask(true, true, &desk[..1]), None);
        // The hints are paused, at the desk or away from it.
        assert_eq!(stopped_ask(true, true, &[]), None);
    }

    #[test]
    fn a_calibration_is_asked_for_again_only_when_something_changed() {
        assert_eq!(ask_again(&Check::Missing), None);
        assert_eq!(ask_again(&Check::Fits), None);
        assert_eq!(ask_again(&Check::Unchecked("COM failed".into())), None);
        assert_eq!(
            ask_again(&Check::Changed(Change::Monitors)),
            Some(format!(
                "calibrate the camera again: the {MONITOR}s changed"
            ))
        );
        assert_eq!(
            ask_again(&Check::Changed(Change::Camera)).as_deref(),
            Some("calibrate the camera again: it's another camera")
        );
        assert_eq!(
            ask_again(&Check::Changed(Change::CameraGone)).as_deref(),
            Some(CAMERA_GONE)
        );
        let unusable = ask_again(&Check::Unusable("version 2".into())).unwrap();
        assert!(unusable.ends_with("gaze.json can't be used"));
    }

    #[test]
    fn a_calibration_is_asked_for_only_while_gaze_is_on() {
        let desk = desk();
        let tracking = Some(GazeStatus::Tracking);
        let ask = |on, check| calibration_ask(on, &desk, check, tracking);
        let again = |on, check| asks_again(on, &desk, check, tracking);
        let changed = Check::Changed(Change::Monitors);
        for check in [None, Some(&Check::Missing), Some(&changed)] {
            assert_eq!(ask(false, check), None);
            assert!(!again(false, check));
        }
        assert_eq!(ask(true, None), None, "not checked yet");
        assert_eq!(ask(true, Some(&Check::Fits)), None);
        // The cameras couldn't be listed: no ask, as gaze checks again.
        let unchecked = Check::Unchecked("no list".into());
        assert_eq!(ask(true, Some(&unchecked)), None);
        assert!(!again(true, Some(&unchecked)));
        assert_eq!(
            ask(true, Some(&Check::Missing)).as_deref(),
            Some(CALIBRATE_FIRST)
        );
        assert!(!again(true, Some(&Check::Missing)));
        assert_eq!(
            ask(true, Some(&changed)),
            Some(format!(
                "calibrate the camera again: the {MONITOR}s changed"
            ))
        );
        assert!(again(true, Some(&changed)));
        assert!(again(true, Some(&Check::Unusable("version 2".into()))));
    }

    #[test]
    fn with_one_monitor_nothing_is_asked_and_the_dots_cant_start() {
        let desk = desk();
        let alone = &desk[..1];
        let changed = Check::Changed(Change::Monitors);
        for check in [Check::Missing, changed, Check::Unusable("v2".into())] {
            assert_eq!(calibration_ask(true, alone, Some(&check), None), None);
            assert!(!asks_again(true, alone, Some(&check), None));
        }
        assert!(!can_calibrate(true, false, alone));
        assert!(can_calibrate(true, false, &desk));
        assert!(!can_calibrate(false, false, &desk), "hints aren't running");
        assert!(!can_calibrate(true, true, &desk), "the dots are up");
        // Back at the desk, it asks as before.
        assert_eq!(
            calibration_ask(true, &desk, Some(&Check::Missing), None).as_deref(),
            Some(CALIBRATE_FIRST)
        );
    }

    #[test]
    fn the_calibration_item_says_again_and_why_it_is_greyed() {
        let desk = desk();
        let needs_two = format!("Calibrate camera (needs two {MONITOR}s)");
        // Gaze on or off: the item is greyed either way, so it says why.
        for again in [false, true] {
            assert_eq!(calibrate_words(again, &desk[..1]), needs_two);
        }
        assert_eq!(calibrate_words(false, &desk), "Calibrate camera");
        assert_eq!(calibrate_words(true, &desk), "Calibrate camera again");
        // Hints not running: no displays are known, and other words say why.
        assert_eq!(calibrate_words(false, &[]), "Calibrate camera");
    }

    #[test]
    fn hints_that_cant_run_pause_gaze() {
        // (paused, running, locked)
        assert!(!hints_pause(false, true, false), "the hints run");
        assert!(hints_pause(false, false, false), "they failed to start");
        assert!(hints_pause(true, false, false), "paused, which stops them");
        assert!(hints_pause(true, false, true), "paused, then locked");
        // Windows stops them for the lock: gaze pauses for the lock itself.
        assert!(!hints_pause(false, false, true));
        // The Mac's run through the lock.
        assert!(!hints_pause(false, true, true));
    }

    #[test]
    fn a_file_that_asks_for_a_calibration_is_checked_again_once_gaze_works_with_it() {
        let unusable = Check::Unusable("in use by another process".into());
        let changed = [Change::Camera, Change::Monitors].map(Check::Changed);
        let unchecked = Check::Unchecked("no list of cameras".into());
        for status in [GazeStatus::NoFace, GazeStatus::Tracking] {
            for check in [&unusable, &changed[0], &changed[1], &Check::Missing] {
                assert!(check_again(Some(check), Some(status)), "{check:?}");
            }
            for check in [None, Some(&Check::Fits), Some(&unchecked)] {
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

    #[test]
    fn a_camera_that_is_gone_asks_only_while_gaze_is_lost() {
        let desk = desk();
        let gone = Check::Changed(Change::CameraGone);
        let ask = |on, monitors, gaze| calibration_ask(on, monitors, Some(&gone), gaze);
        let again = |gaze| asks_again(true, &desk, Some(&gone), gaze);
        let lost = Some(GazeStatus::Lost);
        assert_eq!(ask(true, &desk, lost).as_deref(), Some(CAMERA_GONE));
        assert!(again(lost));
        assert_eq!(ask(false, &desk, lost), None);
        assert_eq!(ask(true, &desk[..1], lost), None);
        // Back, or not looked for: the check is from before.
        for gaze in [
            None,
            Some(GazeStatus::Off),
            Some(GazeStatus::Starting),
            Some(GazeStatus::Paused),
            Some(GazeStatus::NoFace),
            Some(GazeStatus::Tracking),
        ] {
            assert_eq!(ask(true, &desk, gaze), None, "{gaze:?}");
            assert!(!again(gaze), "{gaze:?}");
        }
    }

    #[test]
    fn the_check_follows_a_camera_that_goes_and_comes_back() {
        let gone = Check::Changed(Change::CameraGone);
        // Lost: is there another? That can change either way.
        for check in [
            Check::Fits,
            Check::Unchecked("no list".into()),
            gone.clone(),
        ] {
            let lost = Some(GazeStatus::Lost);
            assert!(check_again(Some(&check), lost), "{check:?}");
        }
        for check in [None, Some(&Check::Missing)] {
            assert!(!check_again(check, Some(GazeStatus::Lost)), "{check:?}");
        }
        // Gaze reads it again: the ask is out of date.
        for asked in [Check::Changed(Change::Camera), gone] {
            for status in [GazeStatus::NoFace, GazeStatus::Tracking] {
                assert!(check_again(Some(&asked), Some(status)), "{status:?}");
            }
        }
    }
}
