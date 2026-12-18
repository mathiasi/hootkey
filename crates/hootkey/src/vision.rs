// SPDX-License-Identifier: GPL-3.0-or-later
//! What an app does with vision's loop while it runs: switch it as the power
//! policy says ([`hootkey_engine::power`]), and log that and, once a minute,
//! what the loop did. Counts and times only. Where the policy's inputs come
//! from is each app's own.

#![forbid(unsafe_code)]

use std::time::Duration;

use hootkey_capture::Capture;
use hootkey_core::MonitorId;
use hootkey_engine::power::{self, PowerInputs};
use hootkey_engine::vision::Vision;

fn capture_name(c: Capture) -> &'static str {
    match c {
        Capture::Open => "open",
        Capture::Closed => "closed",
        Capture::Parked => "parked",
    }
}

/// `5:open 6:parked`: each monitor's capture, for the log.
fn capture_summary(capture: &[(MonitorId, Capture)]) -> String {
    capture
        .iter()
        .map(|(m, c)| format!("{}:{}", m.0, capture_name(*c)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Switches capture, the background loop and vision at the hotkey as the
/// power policy says for `inputs`, and logs it if anything changed.
pub fn apply_power(vision: &Vision, inputs: &PowerInputs) {
    let monitors: Vec<MonitorId> = vision.monitors().collect();
    let plan = power::plan(inputs, &monitors);
    if plan.capture == vision.capture()
        && plan.background == vision.background()
        && plan.hotkey == vision.hotkey()
    {
        return;
    }
    vision.apply(&plan);
    tracing::info!(
        capture = %capture_summary(&plan.capture),
        background = plan.background,
        hotkey = plan.hotkey,
        mode = ?inputs.mode,
        battery_saver = inputs.battery_saver,
        hot = inputs.hot,
        away = inputs.away,
        fullscreen = inputs.fullscreen.map(|(m, _)| m.0),
        input_idle_s = inputs.input_idle.as_secs(),
        "vision's power changed"
    );
}

/// What the loop did in the last minute. `gaps_composed` and `gaps_time` are
/// the accessibility provider's compositions for its gaps.
pub fn log_minute(vision: &Vision, gaps_composed: u32, gaps_time: Duration) {
    let s = vision.take_stats();
    tracing::info!(
        frames = s.frames,
        wakes = s.wakes,
        passes = s.passes,
        reads = s.reads,
        tiles_read = s.tiles_read,
        searched = s.searched,
        read_errors = s.read_errors,
        read_ms = u64::try_from(s.read_time.as_millis()).unwrap_or(u64::MAX),
        tile_ms = u64::try_from(s.tile_time.as_millis()).unwrap_or(u64::MAX),
        repeating = vision.repeating(),
        gaps_composed,
        gaps_ms = u64::try_from(gaps_time.as_millis()).unwrap_or(u64::MAX),
        background = vision.background(),
        capture = %capture_summary(&vision.capture()),
        "vision in the last minute"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_names_each_monitors_capture() {
        let capture = [
            (MonitorId(5), Capture::Open),
            (MonitorId(6), Capture::Parked),
            (MonitorId(1), Capture::Closed),
        ];
        assert_eq!(capture_summary(&capture), "5:open 6:parked 1:closed");
        assert_eq!(capture_summary(&[]), "");
    }
}
