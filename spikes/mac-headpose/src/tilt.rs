// SPDX-License-Identifier: GPL-3.0-or-later
//! `scroll`'s rules: the head's tilt since the key went down as a speed, and a
//! speed as whole pixels. Positive is down the page, as the head goes down.

use std::collections::VecDeque;

use hootkey_gaze::{OneEuro, OneEuroParams};

/// Calmer than the one that picks a display. On Spike O's passes at 10 fps,
/// with the dead zone below, a head that looks at one dot then leaves the
/// zone in 0.8% of the frames.
const FILTER: OneEuroParams = OneEuroParams {
    min_cutoff_hz: 1.0,
    beta: 0.1,
    d_cutoff_hz: 1.0,
};
/// The head's place when the key goes down is the middle of its last readings,
/// over this many seconds.
const RECENT: f64 = 0.7;
/// With no reading younger than this, seconds, nothing moves. At 10 fps the
/// newest is 0.15 to 0.3 s old.
const STALE: f64 = 0.6;
/// How fast the speed follows what's wanted, seconds: the head is read ten
/// times a second, and the page moves sixty.
const EASE: f64 = 0.06;

/// How a tilt becomes a speed.
#[derive(Clone, Copy, Debug)]
pub struct Curve {
    /// Degrees either way that do nothing.
    pub dead: f64,
    /// Degrees at which it goes no faster.
    pub full: f64,
    /// Points a second there.
    pub most: f64,
}

/// In the first real trial the user tilted 10 to 20°, and up to 31. With 2500
/// points a second at 20° that was too fast to control.
impl Default for Curve {
    fn default() -> Self {
        Self {
            dead: 5.0,
            full: 30.0,
            most: 2000.0,
        }
    }
}

impl Curve {
    /// Slow just outside the dead zone, and then faster and faster.
    pub fn speed(&self, down: f64) -> f64 {
        let share = ((down.abs() - self.dead) / (self.full - self.dead)).clamp(0.0, 1.0);
        share * share * self.most * down.signum()
    }
}

/// The head, and where it was when the key went down.
#[derive(Debug)]
pub struct Tilt {
    curve: Curve,
    filter: OneEuro,
    /// When each frame was taken, seconds, and its pitch, filtered.
    recent: VecDeque<(f64, f64)>,
    held: bool,
    neutral: Option<f64>,
}

impl Tilt {
    pub fn new(curve: Curve) -> Self {
        Self {
            curve,
            filter: OneEuro::new(FILTER),
            recent: VecDeque::new(),
            held: false,
            neutral: None,
        }
    }

    /// A frame taken at `t`, with the head's pitch, or None with no face.
    pub fn frame(&mut self, t: f64, pitch: Option<f64>) {
        let Some(pitch) = pitch.filter(|p| p.is_finite()) else {
            return;
        };
        if self.recent.back().is_some_and(|(last, _)| t - last > STALE) {
            self.filter.reset();
            self.recent.clear();
        }
        let pitch = self.filter.filter(t, pitch);
        self.recent.push_back((t, pitch));
        while self.recent.front().is_some_and(|(o, _)| t - o > RECENT) {
            self.recent.pop_front();
        }
        if self.held && self.neutral.is_none() {
            self.neutral = Some(pitch);
        }
    }

    /// The key went down at `now`. With no face just before, the first frame
    /// that has one says where the head is.
    pub fn press(&mut self, now: f64) {
        let young = self.recent.iter().filter(|(t, _)| now - t <= RECENT);
        let mut all: Vec<f64> = young.map(|(_, p)| *p).collect();
        all.sort_by(f64::total_cmp);
        self.neutral = all.get(all.len() / 2).copied();
        self.held = true;
    }

    pub fn release(&mut self) {
        self.held = false;
        self.neutral = None;
    }

    /// Degrees down from where the head was, or None when that isn't known:
    /// the key is up, or no face was seen lately.
    pub fn down(&self, now: f64) -> Option<f64> {
        let (t, pitch) = self.recent.back()?;
        let neutral = self.neutral.filter(|_| self.held)?;
        // Our pitch is positive with the head up.
        (now - t <= STALE).then_some(neutral - pitch)
    }

    /// The speed that's wanted, points a second.
    pub fn want(&self, now: f64) -> f64 {
        self.down(now).map_or(0.0, |d| self.curve.speed(d))
    }
}

/// Turns a speed into whole pixels, tick by tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mover {
    speed: f64,
    /// The part of a pixel that is still owed.
    rest: f64,
}

impl Mover {
    /// The pixels for the next `dt` seconds.
    pub fn step(&mut self, want: f64, dt: f64) -> i32 {
        self.speed += (want - self.speed) * (1.0 - (-dt / EASE).exp());
        if want == 0.0 && self.speed.abs() < 10.0 {
            *self = Self::default();
        }
        self.rest += self.speed * dt;
        let whole = self.rest.trunc();
        self.rest -= whole;
        whole as i32
    }

    /// At once, as when the key goes up.
    pub fn stop(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten frames a second from `from` for `secs`, all with this pitch.
    fn look(t: &mut Tilt, from: f64, secs: f64, pitch: f64) -> f64 {
        let n = (secs * 10.0).round() as u32;
        (0..n).for_each(|i| t.frame(from + f64::from(i) / 10.0, Some(pitch)));
        from + f64::from(n) / 10.0
    }

    #[test]
    fn the_curve_is_flat_then_rises_both_ways_then_stops_rising() {
        let c = Curve::default();
        for still in [0.0, 4.9, -5.0] {
            assert_eq!(c.speed(still).abs(), 0.0);
        }
        // Slow enough to read at 10°, and at 20° still slower than J's 800.
        assert!((50.0..150.0).contains(&c.speed(10.0)));
        assert!((200.0..500.0).contains(&c.speed(15.0)));
        assert!((500.0..800.0).contains(&c.speed(20.0)));
        assert_eq!(c.speed(-12.0), -c.speed(12.0));
        assert_eq!(c.speed(30.0), 2000.0);
        assert_eq!(c.speed(60.0), 2000.0);
    }

    #[test]
    fn only_a_tilt_since_the_key_went_down_counts() {
        let mut t = Tilt::new(Curve::default());
        // The head is already 15° down, and that's where it starts from.
        let now = look(&mut t, 0.0, 2.0, -15.0);
        assert_eq!(t.want(now), 0.0);
        t.press(now);
        assert_eq!(t.want(now), 0.0);
        let now = look(&mut t, now, 1.0, -35.0);
        assert!(t.want(now) > 300.0, "down the page: {}", t.want(now));
        let now = look(&mut t, now, 2.0, 5.0);
        assert!(t.want(now) < -300.0, "up the page: {}", t.want(now));
        t.release();
        assert_eq!(t.want(now), 0.0);
    }

    #[test]
    fn one_odd_frame_before_the_key_does_not_move_the_middle() {
        let mut t = Tilt::new(Curve::default());
        let now = look(&mut t, 0.0, 1.0, 2.0);
        t.frame(now, Some(30.0));
        t.press(now + 0.1);
        assert!((t.neutral.unwrap() - 2.0).abs() < 1.0);
    }

    #[test]
    fn a_lost_face_stops_it_and_the_middle_is_kept() {
        let mut t = Tilt::new(Curve::default());
        let now = look(&mut t, 0.0, 1.0, 0.0);
        t.press(now);
        let now = look(&mut t, now, 1.0, -14.0);
        assert!(t.want(now) > 0.0);
        for i in 0..10 {
            t.frame(now + f64::from(i) / 10.0, None);
        }
        assert_eq!(t.want(now + 1.0), 0.0);
        let now = look(&mut t, now + 1.0, 0.5, -14.0);
        assert!(t.want(now) > 0.0);
    }

    #[test]
    fn with_no_face_at_the_key_the_first_one_is_the_middle() {
        let mut t = Tilt::new(Curve::default());
        t.press(5.0);
        assert_eq!(t.want(5.0), 0.0);
        let now = look(&mut t, 5.5, 0.5, -20.0);
        assert_eq!(t.want(now), 0.0);
        let now = look(&mut t, now, 1.0, -35.0);
        assert!(t.want(now) > 0.0);
    }

    #[test]
    fn slow_speeds_still_move_by_whole_pixels() {
        let mut m = Mover::default();
        let px: Vec<i32> = (0..120).map(|_| m.step(30.0, 1.0 / 60.0)).collect();
        // 2 s at 30 a second, less what the start takes.
        assert!((56..=60).contains(&px.iter().sum::<i32>()), "{px:?}");
        assert!(px.iter().all(|p| (0..=1).contains(p)));
        let up: i32 = (0..60).map(|_| m.step(-600.0, 1.0 / 60.0)).sum();
        assert!((-600..-500).contains(&up), "{up}");
    }

    #[test]
    fn it_stops_at_once_or_eases_out() {
        let mut m = Mover::default();
        (0..60).for_each(|_| {
            m.step(1000.0, 1.0 / 60.0);
        });
        let mut eased = m;
        let tail: i32 = (0..60).map(|_| eased.step(0.0, 1.0 / 60.0)).sum();
        assert!((1..80).contains(&tail), "{tail}");
        assert_eq!(eased.step(0.0, 1.0 / 60.0), 0);
        m.stop();
        assert_eq!(m.step(0.0, 1.0 / 60.0), 0);
    }
}
