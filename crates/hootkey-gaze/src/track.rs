// SPDX-License-Identifier: GPL-3.0-or-later
//! From a frame's head angles to an estimate (M4, "Picking the monitor"):
//! the One Euro filter, the nearest monitor by the classifier, hysteresis,
//! the confidence, and every monitor in order.

#![forbid(unsafe_code)]

use std::time::Duration;

use hootkey_core::{MonitorId, Timestamp};
use thiserror::Error;

use crate::classify::{Classifier, confidence};
use crate::filter::{AngleFilter, OneEuroParams};
use crate::pose::Angles;
use crate::{GazeEstimate, MonitorOrder};

/// The numbers the invoke log will tune (M4, "Picking the monitor").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub filter: OneEuroParams,
    /// A longer gap between frames with a face starts the filter and the
    /// hysteresis afresh.
    pub gap: Duration,
    /// Hysteresis, Mahalanobis units: another monitor takes over only when
    /// it is nearer than the current one by more than this.
    pub margin: f64,
    /// Below this confidence the estimate isn't used and the cursor decides.
    pub min_confidence: f32,
}

impl Tuning {
    /// The starting values (D-067). The filter, the gap and the margin are
    /// Spike N's. Replayed on its passes at 5 fps, a floor of 0.6 left an
    /// estimate on 91% of frames, 89.6% of them right, against 86.8% right
    /// with no floor and no hysteresis.
    pub const START: Self = Self {
        filter: OneEuroParams::SHORT,
        gap: Duration::from_millis(500),
        margin: 0.5,
        min_confidence: 0.6,
    };
}

impl Default for Tuning {
    fn default() -> Self {
        Self::START
    }
}

#[derive(Debug, Error, PartialEq)]
pub enum TrackerError {
    #[error("the classifier tells {classifier} monitors apart, but {given} monitor IDs were given")]
    Monitors { classifier: usize, given: usize },
    #[error("monitor {0:?} is given twice")]
    Duplicate(MonitorId),
}

/// Turns each frame's head angles into an estimate.
#[derive(Clone, Debug)]
pub struct Tracker {
    classifier: Classifier,
    monitors: Vec<MonitorId>,
    filter: AngleFilter,
    margin: f64,
    /// The hysteresis' monitor, by its place in the classifier.
    current: Option<usize>,
}

impl Tracker {
    /// `monitors[i]` is the monitor the classifier calls i: the
    /// calibration's monitors as they are numbered now, each once.
    pub fn new(
        classifier: Classifier,
        monitors: Vec<MonitorId>,
        tuning: &Tuning,
    ) -> Result<Self, TrackerError> {
        if monitors.len() != classifier.monitors() {
            return Err(TrackerError::Monitors {
                classifier: classifier.monitors(),
                given: monitors.len(),
            });
        }
        let twice = monitors
            .iter()
            .enumerate()
            .find_map(|(i, id)| monitors[..i].contains(id).then_some(*id));
        if let Some(id) = twice {
            return Err(TrackerError::Duplicate(id));
        }
        Ok(Self {
            classifier,
            monitors,
            filter: AngleFilter::new(tuning.filter, tuning.gap),
            margin: tuning.margin,
            current: None,
        })
    }

    pub fn classifier(&self) -> &Classifier {
        &self.classifier
    }

    /// A frame with a pose at `at`. Gives an estimate however unsure, so the
    /// log can show its confidence; [`GazeEstimate::usable`] decides at the
    /// read. None only when the angles aren't numbers. A frame without a
    /// face needs no call: after [`Tuning::gap`] the next pose starts afresh.
    pub fn update(&mut self, at: Timestamp, angles: Angles) -> Option<GazeEstimate> {
        if !(angles.yaw.is_finite() && angles.pitch.is_finite()) {
            return None;
        }
        let ([yaw, pitch], fresh) = self.filter.filter(at, angles.yaw, angles.pitch);
        if fresh {
            self.current = None;
        }
        let ranked = self.classifier.rank([yaw, pitch]);
        let best = *ranked.first()?;
        // Hysteresis: the current monitor stays unless the nearest beats it
        // by more than the margin.
        let picked = match self
            .current
            .and_then(|c| ranked.iter().find(|r| r.monitor == c))
        {
            Some(current) if current.distance - best.distance <= self.margin => *current,
            _ => best,
        };
        self.current = Some(picked.monitor);
        let rival = ranked
            .iter()
            .find(|r| r.monitor != picked.monitor)
            .map_or(f64::INFINITY, |r| r.distance);
        let order = std::iter::once(picked.monitor)
            .chain(
                ranked
                    .iter()
                    .map(|r| r.monitor)
                    .filter(|&m| m != picked.monitor),
            )
            .filter_map(|i| self.monitors.get(i).copied());
        Some(GazeEstimate {
            monitor: *self.monitors.get(picked.monitor)?,
            confidence: confidence(picked.distance, rival) as f32,
            yaw_deg: yaw as f32,
            pitch_deg: pitch as f32,
            at,
            order: MonitorOrder::new(order),
        })
    }

    /// Forgets the filter and the hysteresis, as after a gap.
    pub fn reset(&mut self) {
        self.filter.reset();
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FLOORS;
    use crate::classify::Features;

    const MS: u64 = 1_000_000;
    const LAPTOP: MonitorId = MonitorId(1);
    const MIDDLE: MonitorId = MonitorId(6);
    const RIGHT: MonitorId = MonitorId(5);

    /// The desk in Spike N, roughly: the laptop 25° left and lower, the
    /// right monitor 30° right, each with a few degrees of spread.
    fn tracker(tuning: &Tuning) -> Tracker {
        let samples: Vec<Vec<Features>> = [(25.0, -12.0), (0.0, 0.0), (-30.0, 0.0)]
            .iter()
            .map(|&(yaw, pitch)| {
                (0..30)
                    .map(|k| {
                        let k = f64::from(k);
                        [yaw + 3.0 * (k * 0.7).sin(), pitch + 2.0 * (k * 1.3).cos()]
                    })
                    .collect()
            })
            .collect();
        let c = Classifier::fit(&samples, FLOORS).unwrap();
        Tracker::new(c, vec![LAPTOP, MIDDLE, RIGHT], tuning).unwrap()
    }

    fn angles(yaw: f64, pitch: f64) -> Angles {
        Angles {
            yaw,
            pitch,
            roll: 0.0,
        }
    }

    /// Frames at 5 fps from `from` ms, the head at `yaw` and `pitch`.
    fn hold(t: &mut Tracker, from: u64, frames: u64, yaw: f64, pitch: f64) -> Vec<GazeEstimate> {
        (0..frames)
            .filter_map(|i| t.update(Timestamp((from + 200 * i) * MS), angles(yaw, pitch)))
            .collect()
    }

    #[test]
    fn each_monitor_with_the_rest_in_order() {
        let mut t = tracker(&Tuning::START);
        let e = hold(&mut t, 0, 5, 24.0, -10.0);
        let last = e.last().unwrap();
        assert_eq!(last.monitor, LAPTOP);
        assert_eq!(last.order.as_slice(), [LAPTOP, MIDDLE, RIGHT]);
        assert!(last.confidence > 0.99, "{}", last.confidence);
        assert!((last.yaw_deg - 24.0).abs() < 0.1 && (last.pitch_deg + 10.0).abs() < 0.1);
        t.reset();
        let last = *hold(&mut t, 2000, 5, -28.0, 1.0).last().unwrap();
        assert_eq!(last.monitor, RIGHT);
        assert_eq!(last.order.as_slice(), [RIGHT, MIDDLE, LAPTOP]);
    }

    #[test]
    fn a_turn_takes_over_at_once() {
        // No dwell: one frame after the head reaches the right monitor, the
        // estimate is there, through the filter.
        let mut t = tracker(&Tuning::START);
        hold(&mut t, 0, 5, 0.0, 0.0);
        let e = t.update(Timestamp(1000 * MS), angles(-30.0, 0.0)).unwrap();
        assert_eq!(e.monitor, RIGHT);
    }

    #[test]
    fn hysteresis_holds_near_the_midpoint() {
        // Between the middle and the right monitor, a little nearer the
        // right one: from the middle, the middle stays, unsure; from
        // nowhere, the right one is picked.
        let tuning = Tuning {
            filter: OneEuroParams {
                beta: 100.0,
                ..OneEuroParams::SHORT
            },
            ..Tuning::START
        };
        let mut t = tracker(&tuning);
        let mid = t.classifier.mean(1).unwrap();
        let right = t.classifier.mean(2).unwrap();
        let x = [mid[0] + 0.51 * (right[0] - mid[0]), 0.0];
        let ranked = t.classifier.rank(x);
        assert_eq!(ranked[0].monitor, 2);
        assert!(ranked[1].distance - ranked[0].distance < tuning.margin);

        hold(&mut t, 0, 5, 0.0, 0.0);
        let held = *hold(&mut t, 1000, 5, x[0], x[1]).last().unwrap();
        assert_eq!(held.monitor, MIDDLE);
        assert!(held.confidence < 0.5);
        assert_eq!(held.order.as_slice(), [MIDDLE, RIGHT, LAPTOP]);

        t.reset();
        let fresh = *hold(&mut t, 3000, 5, x[0], x[1]).last().unwrap();
        assert_eq!(fresh.monitor, RIGHT);
        assert!(fresh.confidence > 0.5);
    }

    #[test]
    fn without_margin_the_nearest_wins() {
        let mut t = tracker(&Tuning {
            margin: 0.0,
            ..Tuning::START
        });
        hold(&mut t, 0, 5, 0.0, 0.0);
        let e = *hold(&mut t, 1000, 10, -16.0, 0.0).last().unwrap();
        assert_eq!(e.monitor, RIGHT);
    }

    #[test]
    fn a_gap_forgets_the_last_monitor() {
        let mut t = tracker(&Tuning::START);
        hold(&mut t, 0, 5, 0.0, 0.0);
        // The face comes back 2 s later, a little nearer the right monitor
        // than the middle one, by less than the margin: only a fresh start
        // picks the right one. Nor does the filter drag it from the middle.
        let mid = t.classifier.mean(1).unwrap();
        let right = t.classifier.mean(2).unwrap();
        let x = [mid[0] + 0.51 * (right[0] - mid[0]), 0.0];
        let ranked = t.classifier.rank(x);
        assert_eq!(ranked[0].monitor, 2);
        assert!(ranked[1].distance - ranked[0].distance < Tuning::START.margin);
        let e = t.update(Timestamp(3000 * MS), angles(x[0], x[1])).unwrap();
        assert_eq!(e.yaw_deg, x[0] as f32);
        assert_eq!(e.monitor, RIGHT);
    }

    #[test]
    fn angles_that_arent_numbers_give_nothing() {
        let mut t = tracker(&Tuning::START);
        assert!(t.update(Timestamp(0), angles(f64::NAN, 0.0)).is_none());
        assert!(t.update(Timestamp(0), angles(0.0, f64::INFINITY)).is_none());
        assert!(t.update(Timestamp(0), angles(0.0, 0.0)).is_some());
    }

    #[test]
    fn the_ids_must_match_the_classifier() {
        let c = tracker(&Tuning::START).classifier;
        assert_eq!(
            Tracker::new(c, vec![LAPTOP, MIDDLE], &Tuning::START).err(),
            Some(TrackerError::Monitors {
                classifier: 3,
                given: 2
            })
        );
        let c = tracker(&Tuning::START).classifier;
        assert_eq!(
            Tracker::new(c, vec![LAPTOP, MIDDLE, LAPTOP], &Tuning::START).err(),
            Some(TrackerError::Duplicate(LAPTOP))
        );
    }
}
