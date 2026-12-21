// SPDX-License-Identifier: GPL-3.0-or-later
//! What both apps say about gaze, and when they ask for a calibration (M4's
//! step 7 on Windows, step 12 on the Mac): the words of the tray's and the
//! menu's "Camera" item, and the ask while gaze is on. Each app reads the
//! gaze thread and checks `gaze.json` in its own way; the rest is here.
//!
//! While gaze is on, a calibration is asked for when there is none, or
//! when the camera or the monitors changed since. While it is off, nothing
//! is asked.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(windows),
    allow(dead_code, reason = "the Mac app reads gaze from M4's step 12")
)]

use hootkey_core::{Monitor, MonitorId};
use hootkey_gaze::{Change, Check, GazeRead, GazeStatus, MONITOR, monitor_names};

/// The ask when gaze is on without a calibration.
pub const CALIBRATE_FIRST: &str = "calibrate the camera to use it";

/// What gaze is doing, after "Camera: ". `read` is None when the gaze
/// thread couldn't start.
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
        Check::Changed(Change::Monitors) => &format!("the {MONITOR}s changed"),
        Check::Changed(Change::Camera) => "it's another camera",
        Check::Unusable(_) => "gaze.json can't be used",
    };
    Some(format!("calibrate the camera again: {why}"))
}

/// The ask for a calibration: only while gaze is on, and once the
/// calibration was checked.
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
/// it: the file could only not be read just then, so the ask may be out of
/// date.
pub fn check_again(check: Option<&Check>, gaze: Option<GazeStatus>) -> bool {
    matches!(check, Some(Check::Unusable(_)))
        && matches!(gaze, Some(GazeStatus::NoFace | GazeStatus::Tracking))
}

#[cfg(test)]
mod tests {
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
        let unusable = ask_again(&Check::Unusable("version 2".into())).unwrap();
        assert!(unusable.ends_with("gaze.json can't be used"));
    }

    #[test]
    fn a_calibration_is_asked_for_only_while_gaze_is_on() {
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
            calibration_ask(true, Some(&changed)),
            Some(format!(
                "calibrate the camera again: the {MONITOR}s changed"
            ))
        );
        assert!(asks_again(true, Some(&changed)));
        assert!(asks_again(true, Some(&Check::Unusable("version 2".into()))));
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
