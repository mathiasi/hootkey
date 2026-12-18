// SPDX-License-Identifier: GPL-3.0-or-later
//! When vision runs (PLAN.md, "Background loop and power"), as a plain
//! function of what the app knows, so it is tested on every OS:
//!
//! | When | Background loop | Capture |
//! | --- | --- | --- |
//! | Normally | on | open |
//! | Battery saver, or the Mac's Low Power Mode | off | open: the hotkey reads unsettled tiles |
//! | The Mac is hot | off | open |
//! | `vision = "on-demand"` | off | open |
//! | `vision = "off"`, or the tray's switch | off, and none at the hotkey | parked everywhere |
//! | A full-screen app in front for [`FULLSCREEN_AFTER`], and no input for [`FULLSCREEN_IDLE`] | as above | closed there, device kept; open from the hotkey until the hints go |
//! | No input for [`IDLE`] | as above | parked everywhere; open from the hotkey until the hints go |
//! | `--measure` | as above | open everywhere, for t2 |
//! | Locked, or the displays asleep, where the app says so | off | parked everywhere, whatever else holds |
//! | The system doesn't let the app record the screen | off, and none at the hotkey | parked everywhere, whatever else holds |
//!
//! Capture opened at the hotkey has no new image for 20–70 ms (step 7's
//! outcome in PLAN.md), so that hotkey has no vision where it was closed or
//! parked: those tiles are blind until read again ([`crate::vision`]).
//!
//! On Windows a lock or a UAC prompt needs nothing here: capture loses
//! access and tries again by itself, and with no input it is parked after
//! [`IDLE`]. On the Mac a lock doesn't pause a stream, which then gets the
//! lock screen's 30 to 54 frames a second, and one that the displays' sleep
//! ended would go on trying to open (D-050).
//!
//! Parking waits for no input alone, not also for a still screen: the
//! taskbar's clock changes every minute on every monitor, so a screen is
//! never still for a minute.

use std::time::Duration;

use hootkey_capture::Capture;
use hootkey_core::MonitorId;

/// After this long with no input, capture lets its devices go, and with
/// them the NVIDIA driver's threads that wake 65 times a second each
/// (D-034). The next input opens it again.
pub const IDLE: Duration = Duration::from_secs(60);

/// A full-screen app must be in front this long before capture closes on
/// its monitor, so that a moment of the shell's own full-screen windows,
/// such as Alt-Tab's, doesn't close it and leave every tile dirty.
pub const FULLSCREEN_AFTER: Duration = Duration::from_secs(2);

/// Capture closes under a full-screen app only after this long with no input
/// (D-zykja). Closed, it has nothing for the next hotkey to read, and a
/// full-screen remote desktop or canvas app is where vision is needed most;
/// with no input, as when a video plays, no hotkey is likely. The next input
/// opens it again. The 10 s are a choice, not measured.
pub const FULLSCREEN_IDLE: Duration = Duration::from_secs(10);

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
    /// Battery saver on Windows, Low Power Mode on the Mac.
    pub battery_saver: bool,
    /// Whether the machine is too hot for work that can wait: the thermal
    /// state on the Mac. Always false on Windows.
    pub hot: bool,
    /// Whether the screen is locked or the displays are asleep, on the Mac.
    /// Always false on Windows.
    pub away: bool,
    /// Whether the system lets the app record the screen: Screen Recording
    /// on the Mac. Always true on Windows, which has no such permission.
    pub capture_allowed: bool,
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
    /// Vision at the hotkey: a refresh, and its hints.
    pub hotkey: bool,
    pub capture: Vec<(MonitorId, Capture)>,
}

/// The plan for `monitors`.
///
/// While capture isn't allowed it is parked, not left open to fail: on the
/// Mac a stream that was refused tries again only when its switch opens, so
/// the plan has to open it once it is allowed. The same goes for one that the
/// displays' sleep ended.
pub fn plan(inputs: &PowerInputs, monitors: &[MonitorId]) -> PowerPlan {
    let hotkey = inputs.capture_allowed && inputs.mode != VisionMode::Off;
    let background = hotkey
        && inputs.mode == VisionMode::On
        && !inputs.battery_saver
        && !inputs.hot
        && !inputs.away;
    let capture = monitors
        .iter()
        .map(|&id| {
            let fullscreen = inputs
                .fullscreen
                .is_some_and(|(m, held)| m == id && held >= FULLSCREEN_AFTER);
            let unused = fullscreen && inputs.input_idle >= FULLSCREEN_IDLE;
            let idle = inputs.input_idle >= IDLE && !inputs.invoking;
            let c = if !inputs.capture_allowed || inputs.away {
                Capture::Parked
            } else if inputs.measuring {
                Capture::Open
            } else if inputs.mode == VisionMode::Off || idle {
                Capture::Parked
            } else if unused && !inputs.invoking {
                Capture::Closed
            } else {
                Capture::Open
            };
            (id, c)
        })
        .collect();
    PowerPlan {
        background,
        hotkey,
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
            hot: false,
            away: false,
            capture_allowed: true,
            measuring: false,
            input_idle: Duration::from_secs(1),
            fullscreen: None,
            invoking: false,
        }
    }

    fn busy() -> Vec<MonitorId> {
        vec![A, B]
    }

    fn capture(p: &PowerPlan, id: MonitorId) -> Capture {
        p.capture.iter().find(|(m, _)| *m == id).unwrap().1
    }

    #[test]
    fn normally_everything_runs() {
        let p = plan(&normal(), &busy());
        assert!(p.background && p.hotkey);
        assert_eq!(capture(&p, A), Capture::Open);
        assert_eq!(capture(&p, B), Capture::Open);
    }

    #[test]
    fn battery_saver_heat_and_on_demand_stop_the_loop_but_not_capture() {
        let saver = PowerInputs {
            battery_saver: true,
            ..normal()
        };
        let hot = PowerInputs {
            hot: true,
            ..normal()
        };
        let on_demand = PowerInputs {
            mode: VisionMode::OnDemand,
            ..normal()
        };
        for inputs in [saver, hot, on_demand] {
            let p = plan(&inputs, &busy());
            assert!(!p.background && p.hotkey);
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
        assert!(!p.background && !p.hotkey);
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Parked));
        let measuring = PowerInputs {
            measuring: true,
            ..off
        };
        let p = plan(&measuring, &busy());
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Open));
    }

    #[test]
    fn a_full_screen_app_without_input_closes_its_monitor_after_a_while() {
        let moment = PowerInputs {
            fullscreen: Some((A, Duration::from_millis(500))),
            input_idle: FULLSCREEN_IDLE,
            ..normal()
        };
        assert_eq!(capture(&plan(&moment, &busy()), A), Capture::Open);
        let held = PowerInputs {
            fullscreen: Some((A, FULLSCREEN_AFTER)),
            ..moment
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

    /// Closed, capture has no image in time for the hotkey, so whoever works
    /// in a full-screen app keeps it open (D-zykja).
    #[test]
    fn a_full_screen_app_in_use_keeps_capture_open() {
        let used = |input_idle| PowerInputs {
            fullscreen: Some((A, Duration::from_secs(600))),
            input_idle,
            ..normal()
        };
        let almost = used(FULLSCREEN_IDLE - Duration::from_millis(1));
        let p = plan(&almost, &busy());
        assert!(p.background && p.hotkey);
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Open));
        let p = plan(&used(FULLSCREEN_IDLE), &busy());
        assert_eq!(capture(&p, A), Capture::Closed);
        // Any input opens it again.
        let p = plan(&used(Duration::ZERO), &busy());
        assert_eq!(capture(&p, A), Capture::Open);
        // Without a full-screen app, 10 s without input change nothing.
        let windowed = PowerInputs {
            input_idle: FULLSCREEN_IDLE,
            ..normal()
        };
        let p = plan(&windowed, &busy());
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Open));
    }

    #[test]
    fn a_minute_without_input_parks_every_monitor() {
        let almost = PowerInputs {
            input_idle: IDLE - Duration::from_millis(1),
            ..normal()
        };
        assert!(
            plan(&almost, &busy())
                .capture
                .iter()
                .all(|&(_, c)| c == Capture::Open)
        );
        let idle = PowerInputs {
            input_idle: IDLE,
            ..normal()
        };
        let p = plan(&idle, &busy());
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Parked));
        // The loop stays on, for what came before.
        assert!(p.background);
        // Any input opens them again.
        assert_eq!(capture(&plan(&normal(), &busy()), A), Capture::Open);
        // Parked wins over closed: the device goes too.
        let both = PowerInputs {
            fullscreen: Some((A, Duration::from_secs(90))),
            ..idle
        };
        assert_eq!(capture(&plan(&both, &busy()), A), Capture::Parked);
        // The hotkey opens them, whether or not it counts as input.
        let invoking = PowerInputs {
            invoking: true,
            ..idle
        };
        let p = plan(&invoking, &busy());
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Open));
        // Not with vision off.
        let off = PowerInputs {
            mode: VisionMode::Off,
            ..invoking
        };
        let p = plan(&off, &busy());
        assert!(p.capture.iter().all(|&(_, c)| c == Capture::Parked));
    }

    #[test]
    fn without_the_permission_nothing_runs_whatever_else_holds() {
        let refused = PowerInputs {
            capture_allowed: false,
            ..normal()
        };
        let cases = [
            refused,
            PowerInputs {
                mode: VisionMode::OnDemand,
                ..refused
            },
            PowerInputs {
                invoking: true,
                ..refused
            },
            PowerInputs {
                measuring: true,
                ..refused
            },
            // Parked wins over closed.
            PowerInputs {
                fullscreen: Some((A, FULLSCREEN_AFTER)),
                input_idle: FULLSCREEN_IDLE,
                ..refused
            },
        ];
        for inputs in cases {
            let p = plan(&inputs, &busy());
            assert!(!p.background && !p.hotkey, "{inputs:?}");
            let parked = [(A, Capture::Parked), (B, Capture::Parked)];
            assert_eq!(p.capture, parked, "{inputs:?}");
        }
    }

    /// A refused stream tries again only when its switch opens, so the plan
    /// has to go from parked to open, at once with input and otherwise at
    /// the next one.
    #[test]
    fn when_the_permission_comes_back_capture_opens_again() {
        let after = |allowed, input_idle| {
            let inputs = PowerInputs {
                capture_allowed: allowed,
                input_idle,
                ..normal()
            };
            plan(&inputs, &busy())
        };
        let in_use = Duration::from_secs(1);
        assert_eq!(capture(&after(false, in_use), A), Capture::Parked);
        let back = after(true, in_use);
        assert!(back.background && back.hotkey);
        assert!(back.capture.iter().all(|&(_, c)| c == Capture::Open));
        assert_eq!(capture(&after(true, IDLE), A), Capture::Parked);
    }

    /// The stream has to go from parked to open once the user is back: one
    /// that the displays' sleep ended opens again only then.
    #[test]
    fn a_lock_or_sleeping_displays_park_capture_until_the_user_is_back() {
        let away = PowerInputs {
            away: true,
            ..normal()
        };
        let cases = [
            away,
            // The password's keys are input, and the tap may see the hotkey.
            PowerInputs {
                invoking: true,
                ..away
            },
            PowerInputs {
                measuring: true,
                ..away
            },
            PowerInputs {
                fullscreen: Some((A, FULLSCREEN_AFTER)),
                input_idle: FULLSCREEN_IDLE,
                ..away
            },
        ];
        for inputs in cases {
            let p = plan(&inputs, &busy());
            assert!(!p.background, "{inputs:?}");
            let parked = [(A, Capture::Parked), (B, Capture::Parked)];
            assert_eq!(p.capture, parked, "{inputs:?}");
        }
        let back = plan(&normal(), &busy());
        assert!(back.background);
        assert!(back.capture.iter().all(|&(_, c)| c == Capture::Open));
    }

    #[test]
    fn measuring_keeps_capture_open_when_idle_or_full_screen() {
        let inputs = PowerInputs {
            measuring: true,
            input_idle: IDLE * 2,
            fullscreen: Some((A, Duration::from_secs(9))),
            ..normal()
        };
        let p = plan(&inputs, &[A]);
        assert_eq!(capture(&p, A), Capture::Open);
    }
}
