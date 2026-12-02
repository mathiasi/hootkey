// SPDX-License-Identifier: GPL-3.0-or-later
//! When vision runs (PLAN.md, "Background loop and power"), as a plain
//! function of what the app knows, so it is tested on every OS:
//!
//! | When | Background loop | Capture |
//! | --- | --- | --- |
//! | Normally | on | open |
//! | Battery saver | off | open: the hotkey reads unsettled tiles |
//! | `vision = "on-demand"` | off | open |
//! | `vision = "off"`, or the tray's switch | off | parked everywhere |
//! | A full-screen app in front for [`FULLSCREEN_AFTER`] | as above | closed there, device kept; open from the hotkey until the hints go |
//! | No input and no news on a monitor for [`IDLE`] | as above | parked there |
//! | `--measure` | as above | open everywhere, for t2 |
//!
//! A lock or a UAC prompt needs nothing here: capture loses access and
//! tries again by itself, and with no input it is parked after [`IDLE`].

use std::time::Duration;

use hootkey_capture::Capture;
use hootkey_core::MonitorId;

/// After this long with no input and no news on a monitor, its capture
/// lets its device go, and with it the NVIDIA driver's thread that wakes
/// 65 times a second (D-034). The next input opens it again.
pub const IDLE: Duration = Duration::from_secs(60);

/// A full-screen app must be in front this long before capture closes on
/// its monitor, so that a moment of the shell's own full-screen windows,
/// such as Alt-Tab's, doesn't close it and leave every tile dirty.
pub const FULLSCREEN_AFTER: Duration = Duration::from_secs(2);

/// `vision` in the config.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VisionMode {
    /// The background loop, and reads at the hotkey.
    #[default]
    On,
    /// Reads at the hotkey only.
    OnDemand,
    /// No capture at all.
    Off,
}

/// What the app knows when it decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerInputs {
    /// The config's, or `Off` while the tray's switch is off.
    pub mode: VisionMode,
    pub battery_saver: bool,
    /// `hootkey --measure`, which reads its marker from capture.
    pub measuring: bool,
    /// Since the last key or mouse input.
    pub input_idle: Duration,
    /// The monitor a full-screen app is in front on, and for how long.
    pub fullscreen: Option<(MonitorId, Duration)>,
    /// From the hotkey until the hints are gone.
    pub invoking: bool,
}

/// What to switch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerPlan {
    pub background: bool,
    pub capture: Vec<(MonitorId, Capture)>,
}

/// The plan for `monitors`, each with how long since a frame there was
/// news (see `TileCache::frame`).
pub fn plan(inputs: &PowerInputs, monitors: &[(MonitorId, Duration)]) -> PowerPlan {
    let background = inputs.mode == VisionMode::On && !inputs.battery_saver;
    let capture = monitors
        .iter()
        .map(|&(id, since_news)| {
            let fullscreen = inputs
                .fullscreen
                .is_some_and(|(m, held)| m == id && held >= FULLSCREEN_AFTER);
            let c = if inputs.measuring {
                Capture::Open
            } else if inputs.mode == VisionMode::Off
                || (inputs.input_idle >= IDLE && since_news >= IDLE)
            {
                Capture::Parked
            } else if fullscreen && !inputs.invoking {
                Capture::Closed
            } else {
                Capture::Open
            };
            (id, c)
        })
        .collect();
    PowerPlan {
        background,
        capture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: MonitorId = MonitorId(1);
    const B: MonitorId = MonitorId(2);

    fn normal() -> PowerInputs {
        PowerInputs {
            mode: VisionMode::On,
            battery_saver: false,
            measuring: false,
            input_idle: Duration::from_secs(1),
            fullscreen: None,
            invoking: false,
        }
    }

    fn busy() -> Vec<(MonitorId, Duration)> {
        vec![(A, Duration::ZERO), (B, Duration::ZERO)]
    }

    fn capture(p: &PowerPlan, id: MonitorId) -> Capture {
        p.capture.iter().find(|(m, _)| *m == id).unwrap().1
    }

    #[test]
    fn normally_everything_runs() {
        let p = plan(&normal(), &busy());
        assert!(p.background);
        assert_eq!(capture(&p, A), Capture::Open);
        assert_eq!(capture(&p, B), Capture::Open);
    }

    #[test]
    fn battery_saver_and_on_demand_stop_the_loop_but_not_capture() {
        let saver = PowerInputs {
            battery_saver: true,
            ..normal()
        };
        let on_demand = PowerInputs {
            mode: VisionMode::OnDemand,
            ..normal()
        };
        for inputs in [saver, on_demand] {
            let p = plan(&inputs, &busy());
            assert!(!p.background);
            assert_eq!(capture(&p, A), Capture::Open);
        }
    }

    #[test]
    fn off_parks_capture_everywhere_unless_measuring() {
        let off = PowerInputs {
            mode: VisionMode::Off,
            ..normal()
        };
        let p = plan(&off, &busy());
        assert!(!p.background);
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Parked));
        let measuring = PowerInputs {
            measuring: true,
            ..off
        };
        let p = plan(&measuring, &busy());
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Open));
    }

    #[test]
    fn a_full_screen_app_closes_its_monitor_after_a_while() {
        let moment = PowerInputs {
            fullscreen: Some((A, Duration::from_millis(500))),
            ..normal()
        };
        assert_eq!(capture(&plan(&moment, &busy()), A), Capture::Open);
        let held = PowerInputs {
            fullscreen: Some((A, FULLSCREEN_AFTER)),
            ..normal()
        };
        let p = plan(&held, &busy());
        assert_eq!(capture(&p, A), Capture::Closed);
        assert_eq!(capture(&p, B), Capture::Open);
        assert!(p.background);
        // Open from the hotkey until the hints go.
        let invoking = PowerInputs {
            invoking: true,
            ..held
        };
        assert_eq!(capture(&plan(&invoking, &busy()), A), Capture::Open);
    }

    #[test]
    fn a_still_monitor_with_no_input_is_parked() {
        let idle = PowerInputs {
            input_idle: IDLE,
            ..normal()
        };
        let monitors = [(A, IDLE), (B, Duration::from_secs(5))];
        let p = plan(&idle, &monitors);
        assert_eq!(capture(&p, A), Capture::Parked);
        // Something new on B: it stays open.
        assert_eq!(capture(&p, B), Capture::Open);
        // Any input opens both.
        let p = plan(&normal(), &monitors);
        assert_eq!(capture(&p, A), Capture::Open);
        // Parked wins over closed: the device goes too.
        let both = PowerInputs {
            fullscreen: Some((A, Duration::from_secs(90))),
            ..idle
        };
        assert_eq!(capture(&plan(&both, &monitors), A), Capture::Parked);
    }

    #[test]
    fn measuring_keeps_capture_open_when_idle_or_full_screen() {
        let inputs = PowerInputs {
            measuring: true,
            input_idle: IDLE * 2,
            fullscreen: Some((A, Duration::from_secs(9))),
            ..normal()
        };
        let p = plan(&inputs, &[(A, IDLE * 2)]);
        assert_eq!(capture(&p, A), Capture::Open);
    }
}
