// SPDX-License-Identifier: GPL-3.0-or-later
//! What the gaze thread did, for its line in `hootkey.log` once a minute
//! (M4, "Log and report"): counts and times only, never pixels.

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// A minute's counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Minute {
    /// Frames the camera gave, those dropped to keep 5 a second included.
    pub read: u32,
    /// Frames the models ran on.
    pub frames: u32,
    /// Of those, frames with a face that gave a pose.
    pub faces: u32,
    /// Frames YuNet ran on.
    pub detections: u32,
    /// Times the camera was lost, the models couldn't load, `gaze.json`
    /// couldn't be read, or a model failed on a frame.
    pub errors: u32,
    /// Each frame's time on the gaze thread, ms: from the read's return to
    /// the estimate's publishing, models included.
    ms: Vec<f32>,
}

impl Minute {
    pub fn frame_read(&mut self) {
        self.read += 1;
    }

    pub fn frame(&mut self, ms: f32, face: bool, detected: bool) {
        self.frames += 1;
        self.faces += u32::from(face);
        self.detections += u32::from(detected);
        self.ms.push(ms);
    }

    pub fn error(&mut self) {
        self.errors += 1;
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The `p`th percentile of the frames' times, nearest rank, 0 with no
    /// frames.
    pub fn ms_at(&self, p: f64) -> f64 {
        let mut v = self.ms.clone();
        v.sort_by(f32::total_cmp);
        if v.is_empty() {
            return 0.0;
        }
        let rank = (p / 100.0 * v.len() as f64).ceil().max(1.0) as usize;
        f64::from(v[rank.min(v.len()) - 1])
    }
}

/// When the next line is due.
#[derive(Clone, Copy, Debug)]
pub struct Every {
    period: Duration,
    next: Instant,
}

impl Every {
    pub fn new(period: Duration, now: Instant) -> Self {
        Self {
            period,
            next: now + period,
        }
    }

    /// Whether a line is due at `now`; if so, the next is a period later.
    pub fn due(&mut self, now: Instant) -> bool {
        if now < self.next {
            return false;
        }
        self.next = now + self.period;
        true
    }

    /// Starts a new period at `now`.
    pub fn restart(&mut self, now: Instant) {
        self.next = now + self.period;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_are_by_nearest_rank() {
        let mut m = Minute::default();
        assert!(m.is_empty());
        assert_eq!(m.ms_at(50.0), 0.0);
        for i in (1..=20).rev() {
            m.frame(i as f32, i % 2 == 0, i % 10 == 0);
        }
        assert_eq!((m.frames, m.faces, m.detections), (20, 10, 2));
        assert_eq!(m.ms_at(50.0), 10.0);
        assert_eq!(m.ms_at(95.0), 19.0);
        assert_eq!(m.ms_at(100.0), 20.0);
        assert_eq!(m.ms_at(0.0), 1.0);
        m.error();
        assert_eq!(m.errors, 1);
        m.frame_read();
        assert_eq!(m.read, 1);
        assert!(!m.is_empty());
    }

    #[test]
    fn a_line_is_due_once_a_period() {
        let t = Instant::now();
        let s = Duration::from_secs(1);
        let mut e = Every::new(Duration::from_secs(60), t);
        assert!(!e.due(t + 59 * s));
        assert!(e.due(t + 60 * s));
        assert!(!e.due(t + 61 * s));
        assert!(e.due(t + 125 * s));
        e.restart(t + 200 * s);
        assert!(!e.due(t + 230 * s));
        assert!(e.due(t + 260 * s));
    }
}
