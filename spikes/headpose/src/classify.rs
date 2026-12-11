// SPDX-License-Identifier: GPL-3.0-or-later
//! M4's classifier ("Picking the monitor"): each monitor's mean over its
//! calibration samples, one covariance pooled over all monitors with a floor
//! added to each feature's variance, and the nearest monitor by Mahalanobis
//! distance. Platform-free.

#[derive(Clone, Debug)]
pub struct Model {
    /// Each monitor's label and mean.
    pub means: Vec<(u32, Vec<f64>)>,
    /// The pooled covariance with the floors, inverted.
    pub inv: Vec<Vec<f64>>,
    /// The pooled covariance before the floors, for the report.
    pub pooled: Vec<Vec<f64>>,
}

/// Inverts a small symmetric matrix by Gauss-Jordan; None if singular.
pub fn invert(m: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = m.len();
    let mut a: Vec<Vec<f64>> = m
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut r = row.clone();
            r.extend((0..n).map(|j| if i == j { 1.0 } else { 0.0 }));
            r
        })
        .collect();
    for c in 0..n {
        let p = (c..n).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        let d = a[c][c];
        for v in a[c].iter_mut() {
            *v /= d;
        }
        for r in 0..n {
            if r != c {
                let f = a[r][c];
                if f != 0.0 {
                    for k in 0..2 * n {
                        a[r][k] -= f * a[c][k];
                    }
                }
            }
        }
    }
    Some(a.into_iter().map(|r| r[n..].to_vec()).collect())
}

impl Model {
    /// Fits on labelled samples. `floors` are standard deviations, one per
    /// feature: their squares are added to the pooled variances. None with
    /// fewer than two labels or a singular covariance.
    pub fn fit(samples: &[(u32, Vec<f64>)], floors: &[f64]) -> Option<Self> {
        let d = floors.len();
        let kept: Vec<(u32, Vec<f64>)> = samples
            .iter()
            .filter(|s| s.1.len() == d && s.1.iter().all(|x| x.is_finite()))
            .cloned()
            .collect();
        let samples = kept.as_slice();
        let mut labels: Vec<u32> = samples.iter().map(|s| s.0).collect();
        labels.sort_unstable();
        labels.dedup();
        if labels.len() < 2 {
            return None;
        }
        let means: Vec<(u32, Vec<f64>)> = labels
            .iter()
            .map(|&l| {
                let xs: Vec<&Vec<f64>> =
                    samples.iter().filter(|s| s.0 == l).map(|s| &s.1).collect();
                let n = xs.len() as f64;
                (
                    l,
                    (0..d)
                        .map(|k| xs.iter().map(|x| x[k]).sum::<f64>() / n)
                        .collect(),
                )
            })
            .collect();
        let mut cov = vec![vec![0.0; d]; d];
        for (l, x) in samples {
            let m = &means.iter().find(|m| m.0 == *l)?.1;
            for i in 0..d {
                for j in 0..d {
                    cov[i][j] += (x[i] - m[i]) * (x[j] - m[j]);
                }
            }
        }
        let dof = (samples.len() as f64 - labels.len() as f64).max(1.0);
        for row in cov.iter_mut() {
            for v in row.iter_mut() {
                *v /= dof;
            }
        }
        let mut floored = cov.clone();
        for (k, f) in floors.iter().enumerate() {
            floored[k][k] += f * f;
        }
        Some(Self {
            means,
            inv: invert(&floored)?,
            pooled: cov,
        })
    }

    pub fn dist(&self, a: &[f64], b: &[f64]) -> f64 {
        let d: Vec<f64> = a.iter().zip(b).map(|(x, y)| x - y).collect();
        let mut s = 0.0;
        for (i, di) in d.iter().enumerate() {
            for (j, dj) in d.iter().enumerate() {
                s += di * self.inv[i][j] * dj;
            }
        }
        // Round-off can take a true zero just below it; a NaN stays a NaN,
        // so it ranks last rather than as a match.
        if s < 0.0 { 0.0 } else { s.sqrt() }
    }

    /// Every monitor with its distance from `x`, nearest first. A distance
    /// that isn't a finite number (a NaN, or an overflow from a wild
    /// feature) is left out; empty if none is left, which is no estimate.
    pub fn rank(&self, x: &[f64]) -> Vec<(u32, f64)> {
        let mut v: Vec<(u32, f64)> = self
            .means
            .iter()
            .map(|(l, m)| (*l, self.dist(x, m)))
            .filter(|(_, d)| d.is_finite())
            .collect();
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v
    }

    /// The nearest monitor, or None if there is no estimate.
    pub fn nearest(&self, x: &[f64]) -> Option<u32> {
        self.rank(x).first().map(|r| r.0)
    }

    pub fn mean(&self, label: u32) -> Option<&[f64]> {
        self.means
            .iter()
            .find(|m| m.0 == label)
            .map(|m| m.1.as_slice())
    }

    /// The distance between two monitors' means.
    pub fn separation(&self, a: u32, b: u32) -> Option<f64> {
        Some(self.dist(self.mean(a)?, self.mean(b)?))
    }
}

/// Hysteresis on top of `rank`: the current monitor is kept unless another
/// is nearer by more than `margin`, in Mahalanobis units.
#[derive(Clone, Debug, Default)]
pub struct Sticky {
    pub current: Option<u32>,
}

impl Sticky {
    pub fn update(&mut self, ranked: &[(u32, f64)], margin: f64) -> Option<u32> {
        let (best, d_best) = *ranked.first()?;
        self.current = match self.current {
            Some(c) if c != best => {
                let d_cur = ranked.iter().find(|r| r.0 == c).map_or(f64::MAX, |r| r.1);
                if d_cur - d_best > margin {
                    Some(best)
                } else {
                    Some(c)
                }
            }
            _ => Some(best),
        };
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<(u32, Vec<f64>)> {
        let mut v = Vec::new();
        for (l, x) in [(1, -30.0), (2, 0.0), (3, 30.0)] {
            for k in 0..20 {
                let e = (k as f64 * 0.7).sin();
                v.push((l, vec![x + 2.0 * e, -5.0 + 4.0 * (k as f64 * 1.3).cos()]));
            }
        }
        v
    }

    #[test]
    fn nearest_by_mahalanobis_with_floors() {
        let m = Model::fit(&samples(), &[1.0, 5.0]).unwrap();
        assert_eq!(m.rank(&[-25.0, 10.0])[0].0, 1);
        assert_eq!(m.rank(&[3.0, -20.0])[0].0, 2);
        assert_eq!(m.rank(&[40.0, 0.0])[0].0, 3);
        // No estimate from features that aren't numbers or overflow.
        assert_eq!(m.nearest(&[f64::NAN, 0.0]), None);
        assert_eq!(m.nearest(&[1e200, 0.0]), None);
        // Pitch's floor makes it count less than yaw.
        let s12 = m.separation(1, 2).unwrap();
        assert!(s12 > 5.0, "{s12}");
    }

    #[test]
    fn invert_gives_the_identity_back() {
        let a = vec![
            vec![4.0, 1.0, 0.5],
            vec![1.0, 3.0, 0.2],
            vec![0.5, 0.2, 2.0],
        ];
        let inv = invert(&a).unwrap();
        for i in 0..3 {
            for j in 0..3 {
                let s: f64 = (0..3).map(|k| a[i][k] * inv[k][j]).sum();
                assert!((s - if i == j { 1.0 } else { 0.0 }).abs() < 1e-12);
            }
        }
        assert!(invert(&[vec![1.0, 2.0], vec![2.0, 4.0]]).is_none());
    }

    #[test]
    fn hysteresis_keeps_the_current_monitor_inside_the_margin() {
        let mut s = Sticky::default();
        assert_eq!(s.update(&[(1, 0.5), (2, 2.0)], 1.0), Some(1));
        // 2 is nearer, but by less than the margin.
        assert_eq!(s.update(&[(2, 1.0), (1, 1.6)], 1.0), Some(1));
        // Now by more.
        assert_eq!(s.update(&[(2, 0.4), (1, 2.0)], 1.0), Some(2));
    }
}
