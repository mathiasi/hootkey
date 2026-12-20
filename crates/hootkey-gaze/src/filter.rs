// SPDX-License-Identifier: GPL-3.0-or-later
//! The One Euro filter (Casiez, Roussel and Vogel, CHI 2012): a low-pass
//! filter whose cutoff rises with the signal's speed, so it is smooth while
//! the head is still and lags little when it turns. Tuned short, with no
//! dwell (M4, "Face and pose").

#![forbid(unsafe_code)]

use std::time::Duration;

use hootkey_core::Timestamp;

/// A One Euro filter's tuning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneEuroParams {
    /// The cutoff while still, Hz.
    pub min_cutoff_hz: f64,
    /// How much the cutoff rises per unit of speed: Hz per degree a second,
    /// or per mm a second.
    pub beta: f64,
    /// The cutoff for the speed estimate, Hz.
    pub d_cutoff_hz: f64,
}

impl OneEuroParams {
    /// Spike N's (D-067): 1 Hz still, 0.3 Hz more per °/s. With hysteresis
    /// of 0.5 it cost 0–80 ms at p50 after the head turned.
    pub const SHORT: Self = Self {
        min_cutoff_hz: 1.0,
        beta: 0.3,
        d_cutoff_hz: 1.0,
    };

    /// For the hit, in mm: 0.03 Hz more per mm/s. While the head turned, the
    /// hit moved about 10 mm for each degree of yaw (Spike O's passes), so
    /// this is [`Self::SHORT`] on the hit's scale.
    pub const HIT: Self = Self {
        min_cutoff_hz: 1.0,
        beta: 0.03,
        d_cutoff_hz: 1.0,
    };
}

impl Default for OneEuroParams {
    fn default() -> Self {
        Self::SHORT
    }
}

#[derive(Clone, Debug)]
pub struct OneEuro {
    params: OneEuroParams,
    /// The last frame's time in s, filtered value and filtered speed.
    last: Option<(f64, f64, f64)>,
}

fn alpha(cutoff_hz: f64, dt: f64) -> f64 {
    let tau = 1.0 / (2.0 * std::f64::consts::PI * cutoff_hz);
    1.0 / (1.0 + tau / dt)
}

impl OneEuro {
    pub fn new(params: OneEuroParams) -> Self {
        Self { params, last: None }
    }

    pub fn reset(&mut self) {
        self.last = None;
    }

    /// The filtered value of `x` at `t` seconds. The first value passes
    /// through; a value that isn't a number does too, and starts afresh. So
    /// does a value so far off that the speed overflows.
    pub fn filter(&mut self, t: f64, x: f64) -> f64 {
        let Some((t0, x0, dx0)) = self.last.filter(|_| x.is_finite()) else {
            self.last = x.is_finite().then_some((t, x, 0.0));
            return x;
        };
        let dt = (t - t0).max(1e-4);
        let dx = (x - x0) / dt;
        let edx = dx0 + alpha(self.params.d_cutoff_hz, dt) * (dx - dx0);
        let cutoff = self.params.min_cutoff_hz + self.params.beta * edx.abs();
        let y = x0 + alpha(cutoff, dt) * (x - x0);
        if !(edx.is_finite() && y.is_finite()) {
            // An outlier overflowed the speed: start afresh from this value.
            self.last = Some((t, x, 0.0));
            return x;
        }
        self.last = Some((t, y, edx));
        y
    }
}

/// Yaw and pitch, or the hit's x and y, each through its own One Euro
/// filter, started afresh after a gap without a face.
#[derive(Clone, Debug)]
pub struct AngleFilter {
    yaw: OneEuro,
    pitch: OneEuro,
    gap: Duration,
    last: Option<Timestamp>,
}

impl AngleFilter {
    /// `gap`: a longer time between two frames with a face starts afresh,
    /// so a face found again isn't pulled towards where it was lost.
    pub fn new(params: OneEuroParams, gap: Duration) -> Self {
        Self {
            yaw: OneEuro::new(params),
            pitch: OneEuro::new(params),
            gap,
            last: None,
        }
    }

    pub fn reset(&mut self) {
        self.yaw.reset();
        self.pitch.reset();
        self.last = None;
    }

    /// Yaw and pitch at `at`, filtered. The second value is true when this
    /// frame started afresh.
    pub fn filter(&mut self, at: Timestamp, yaw: f64, pitch: f64) -> ([f64; 2], bool) {
        let fresh = self
            .last
            .is_none_or(|last| at.duration_since(last) > self.gap);
        if fresh {
            self.reset();
        }
        self.last = Some(at);
        let t = at.0 as f64 / 1e9;
        (
            [self.yaw.filter(t, yaw), self.pitch.filter(t, pitch)],
            fresh,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    fn step(params: OneEuroParams) -> Vec<f64> {
        let mut f = OneEuro::new(params);
        f.filter(0.0, 0.0);
        // Frames at 5 fps after a step from 0 to 30.
        (1..=10)
            .map(|i| f.filter(f64::from(i) * 0.2, 30.0))
            .collect()
    }

    #[test]
    fn a_step_settles_and_beta_speeds_it_up() {
        let slow = step(OneEuroParams {
            beta: 0.0,
            ..OneEuroParams::SHORT
        });
        let fast = step(OneEuroParams::SHORT);
        assert!(slow[0] < fast[0], "{slow:?} {fast:?}");
        assert!(slow.windows(2).all(|w| w[1] >= w[0]));
        assert!(fast.windows(2).all(|w| w[1] >= w[0] && w[1] <= 30.0));
        // Tuned short: most of a 30° turn in the first frame at 5 fps, and
        // within 1° by the third.
        assert!(fast[0] > 20.0, "{fast:?}");
        assert!(fast[2] > 29.0, "{fast:?}");
    }

    #[test]
    fn still_jitter_is_damped() {
        let mut f = OneEuro::new(OneEuroParams::SHORT);
        let out: Vec<f64> = (0..50)
            .map(|i| f.filter(f64::from(i) * 0.2, if i % 2 == 0 { 0.5 } else { -0.5 }))
            .collect();
        let spread = out[10..].iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(spread < 0.5, "{spread}");
    }

    #[test]
    fn the_first_value_and_a_nan_pass_through() {
        let mut f = OneEuro::new(OneEuroParams::SHORT);
        assert_eq!(f.filter(5.0, 12.5), 12.5);
        assert!(f.filter(5.2, f64::NAN).is_nan());
        // After the NaN it starts afresh rather than staying NaN.
        assert_eq!(f.filter(5.4, -3.0), -3.0);
    }

    #[test]
    fn an_overflowing_outlier_doesnt_stick() {
        let mut f = OneEuro::new(OneEuroParams::SHORT);
        let out: Vec<f64> = [0.0, 1e308, 0.0, 0.0, 0.0]
            .iter()
            .enumerate()
            .map(|(i, &x)| f.filter(i as f64 * 0.2, x))
            .collect();
        assert!(out.iter().all(|v| v.is_finite()), "{out:?}");
        assert_eq!(out[4], 0.0);
    }

    #[test]
    fn a_gap_starts_afresh() {
        let mut f = AngleFilter::new(OneEuroParams::SHORT, Duration::from_millis(500));
        assert!(f.filter(Timestamp(0), 0.0, 0.0).1);
        let ([y, _], fresh) = f.filter(Timestamp(200 * MS), 30.0, 0.0);
        assert!(!fresh && y < 30.0);
        // 600 ms later: the old value is forgotten.
        let ([y, p], fresh) = f.filter(Timestamp(800 * MS), -20.0, 5.0);
        assert!(fresh);
        assert_eq!([y, p], [-20.0, 5.0]);
    }
}
