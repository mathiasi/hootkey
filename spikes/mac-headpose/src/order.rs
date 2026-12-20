// SPDX-License-Identifier: GPL-3.0-or-later
//! A pass's dots and their order, as Spike N had them, so that the two
//! systems' logs compare.

/// Where a dot can be on a display: its name in the log, and its place as
/// shares of the display's width and height.
pub const POINTS: [(&str, f64, f64); 5] = [
    ("centre", 0.5, 0.5),
    ("left", 0.06, 0.5),
    ("right", 0.94, 0.5),
    ("top", 0.5, 0.08),
    ("bottom", 0.5, 0.92),
];

/// How to sit: the name in the log, and what the banner says.
pub const POSTURES: [(&str, &str); 3] = [
    ("sit", "Sit as you usually do."),
    ("back", "Lean back in your chair."),
    ("in", "Lean in towards the screens."),
];

/// Left, top, right and bottom, from the main display's upper left corner.
pub type Rect = [f64; 4];

/// The place of point `p` on a display.
pub fn place(rect: Rect, p: usize) -> [f64; 2] {
    let (_, x, y) = POINTS[p];
    let [l, t, r, b] = rect;
    [(l + (r - l) * x).round(), (t + (b - t) * y).round()]
}

/// A small xorshift, so a pass's order can be made again from its logged seed.
pub struct Rng(u64);

impl Rng {
    /// Zero would stay zero, so it isn't used as it is.
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

/// One posture's dots, as (display, point): every display's five, in an order
/// where the next dot is always on another display.
pub fn order(rng: &mut Rng, displays: usize) -> Vec<(usize, usize)> {
    let mut v: Vec<_> = (0..displays)
        .flat_map(|d| (0..POINTS.len()).map(move |p| (d, p)))
        .collect();
    loop {
        rng.shuffle(&mut v);
        // With one display there is no other to go to.
        if displays < 2 || v.windows(2).all(|w| w[0].0 != w[1].0) {
            return v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_dot_comes_once_and_always_on_another_display() {
        for seed in 0..50 {
            for displays in [2, 3] {
                let v = order(&mut Rng::new(seed), displays);
                assert!(v.windows(2).all(|w| w[0].0 != w[1].0), "{v:?}");
                let mut sorted = v.clone();
                sorted.sort_unstable();
                sorted.dedup();
                assert_eq!(sorted.len(), displays * POINTS.len());
            }
        }
        assert_eq!(order(&mut Rng::new(7), 1).len(), POINTS.len());
    }

    #[test]
    fn a_seed_gives_its_order_again_and_postures_differ() {
        let (mut a, mut b) = (Rng::new(12345), Rng::new(12345));
        let first = order(&mut a, 2);
        assert_eq!(first, order(&mut b, 2));
        assert_ne!(first, order(&mut a, 2));
    }

    #[test]
    fn dots_are_on_their_display() {
        // A display to the right of the main one and higher up.
        let rect = [3008.0, -200.0, 4688.0, 850.0];
        assert_eq!(place(rect, 0), [3848.0, 325.0]);
        for p in 0..POINTS.len() {
            let [x, y] = place(rect, p);
            // With room for half a dot.
            assert!(x - 22.0 > rect[0] && x + 22.0 < rect[2]);
            assert!(y - 22.0 > rect[1] && y + 22.0 < rect[3]);
        }
        assert!(place(rect, 3)[1] < place(rect, 4)[1], "top is above bottom");
    }
}
