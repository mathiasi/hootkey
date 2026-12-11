// SPDX-License-Identifier: GPL-3.0-or-later
//! The One Euro filter (Casiez, Roussel and Vogel, CHI 2012): a low-pass
//! filter whose cutoff rises with the signal's speed, so it is smooth when
//! the head is still and lags little when it turns.

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Hz, the cutoff when still.
    pub min_cutoff: f64,
    /// How much the cutoff rises per unit of speed.
    pub beta: f64,
    /// Hz, the cutoff for the speed estimate.
    pub d_cutoff: f64,
}

#[derive(Clone, Debug)]
pub struct OneEuro {
    p: Params,
    last: Option<(f64, f64, f64)>, // time s, value, speed
}

fn alpha(cutoff: f64, dt: f64) -> f64 {
    let tau = 1.0 / (2.0 * std::f64::consts::PI * cutoff);
    1.0 / (1.0 + tau / dt)
}

impl OneEuro {
    pub fn new(p: Params) -> Self {
        Self { p, last: None }
    }

    pub fn reset(&mut self) {
        self.last = None;
    }

    /// The filtered value of `x` at `t` seconds.
    pub fn filter(&mut self, t: f64, x: f64) -> f64 {
        let Some((t0, x0, dx0)) = self.last else {
            self.last = Some((t, x, 0.0));
            return x;
        };
        let dt = (t - t0).max(1e-4);
        let dx = (x - x0) / dt;
        let edx = dx0 + alpha(self.p.d_cutoff, dt) * (dx - dx0);
        let cutoff = self.p.min_cutoff + self.p.beta * edx.abs();
        let y = x0 + alpha(cutoff, dt) * (x - x0);
        self.last = Some((t, y, edx));
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_settles_and_beta_speeds_it_up() {
        let run = |beta: f64| {
            let mut f = OneEuro::new(Params {
                min_cutoff: 1.0,
                beta,
                d_cutoff: 1.0,
            });
            f.filter(0.0, 0.0);
            // Frames at 10 fps after a step from 0 to 30.
            (1..=10)
                .map(|i| f.filter(i as f64 * 0.1, 30.0))
                .collect::<Vec<_>>()
        };
        let slow = run(0.0);
        let fast = run(0.5);
        assert!(slow[0] < fast[0], "{slow:?} {fast:?}");
        assert!(slow.windows(2).all(|w| w[1] >= w[0]));
        assert!(fast[9] > 29.0, "{fast:?}");
    }

    #[test]
    fn the_first_value_passes_through() {
        let mut f = OneEuro::new(Params {
            min_cutoff: 1.0,
            beta: 0.0,
            d_cutoff: 1.0,
        });
        assert_eq!(f.filter(5.0, 12.5), 12.5);
    }
}
