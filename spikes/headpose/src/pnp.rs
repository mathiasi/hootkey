// SPDX-License-Identifier: GPL-3.0-or-later
//! Head pose from 2D landmarks: our own PnP, no OpenCV. A generic 3D face,
//! a pinhole camera with an assumed focal length, and Gauss-Newton with a
//! little Levenberg-Marquardt damping on 6 unknowns: a rotation, kept as a
//! matrix and updated by small rotation vectors, and a translation.
//!
//! Frames: the camera's x points right in the image, y down, z away from
//! the camera. The face model's axes are the same when the face looks
//! straight into the camera: x to the image's right (the person's left), y
//! down, z into the head. Its origin is the nose tip. Units are millimetres.
//!
//! The face is an average adult's, from rough anthropometric sizes, not a
//! scan. It needn't be exact: calibration learns where each monitor's poses
//! fall, so the pose only has to be consistent from frame to frame.

pub type V3 = [f64; 3];
pub type M3 = [[f64; 3]; 3];

/// Named points of the generic face, mm.
pub mod face {
    use super::V3;

    pub const NOSE_TIP: V3 = [0.0, 0.0, 0.0];
    /// The eyes' centres. "Right" is the person's right: the image's left.
    pub const R_EYE: V3 = [-31.0, -38.0, 24.0];
    pub const L_EYE: V3 = [31.0, -38.0, 24.0];
    pub const R_EYE_OUTER: V3 = [-45.0, -37.0, 34.0];
    pub const R_EYE_INNER: V3 = [-16.0, -38.0, 27.0];
    pub const L_EYE_INNER: V3 = [16.0, -38.0, 27.0];
    pub const L_EYE_OUTER: V3 = [45.0, -37.0, 34.0];
    pub const R_MOUTH: V3 = [-25.0, 31.0, 27.0];
    pub const L_MOUTH: V3 = [25.0, 31.0, 27.0];
    pub const CHIN: V3 = [0.0, 70.0, 22.0];
    /// The root of the nose, between the eyes.
    pub const NASION: V3 = [0.0, -48.0, 21.0];
    pub const SUBNASALE: V3 = [0.0, 15.0, 15.0];

    /// YuNet's five, in the order `yunet` hands them over: the image-left
    /// eye, the image-right eye, the nose tip, the image-left mouth corner,
    /// the image-right one.
    pub const FIVE: [V3; 5] = [R_EYE, L_EYE, NOSE_TIP, R_MOUTH, L_MOUTH];
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub fx: f64,
    pub fy: f64,
    pub cx: f64,
    pub cy: f64,
}

impl Camera {
    /// Square pixels, the centre in the middle, `hfov_deg` across `width`.
    pub fn from_hfov(width: f64, height: f64, hfov_deg: f64) -> Self {
        let f = width / 2.0 / (hfov_deg.to_radians() / 2.0).tan();
        Self {
            fx: f,
            fy: f,
            cx: width / 2.0,
            cy: height / 2.0,
        }
    }

    pub fn project(&self, p: V3) -> [f64; 2] {
        [
            self.fx * p[0] / p[2] + self.cx,
            self.fy * p[1] / p[2] + self.cy,
        ]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub r: M3,
    /// The nose tip in the camera's frame, mm.
    pub t: V3,
    /// RMS reprojection error, pixels.
    pub rms: f64,
    pub iters: u32,
}

/// Where the head points, degrees. Yaw is positive with the nose to the
/// image's right (the camera's right, the person's left); pitch is
/// positive with the nose up; roll is positive clockwise in the image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Angles {
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
}

pub const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn mul(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

pub fn matmul(a: &M3, b: &M3) -> M3 {
    let mut c = [[0.0; 3]; 3];
    for (i, row) in c.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    c
}

/// Rodrigues: the rotation by |w| radians about w.
pub fn exp_so3(w: V3) -> M3 {
    let th2 = w[0] * w[0] + w[1] * w[1] + w[2] * w[2];
    let th = th2.sqrt();
    let (a, b) = if th < 1e-9 {
        (1.0, 0.5)
    } else {
        (th.sin() / th, (1.0 - th.cos()) / th2)
    };
    let k = [[0.0, -w[2], w[1]], [w[2], 0.0, -w[0]], [-w[1], w[0], 0.0]];
    let k2 = matmul(&k, &k);
    let mut r = IDENTITY;
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] += a * k[i][j] + b * k2[i][j];
        }
    }
    r
}

fn rot_x(a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn rot_y(a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rot_z(a: f64) -> M3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// The rotation with these angles, degrees: `angles(&from_angles(..))`
/// gives them back.
pub fn from_angles(yaw: f64, pitch: f64, roll: f64) -> M3 {
    matmul(
        &matmul(&rot_y(-yaw.to_radians()), &rot_x(-pitch.to_radians())),
        &rot_z(roll.to_radians()),
    )
}

/// The way the face looks, a unit vector in the camera's frame: the
/// model's -z.
pub fn forward(r: &M3) -> V3 {
    [-r[0][2], -r[1][2], -r[2][2]]
}

pub fn angles(r: &M3) -> Angles {
    let f = forward(r);
    let yaw = f[0].atan2(-f[2]);
    let pitch = (-f[1]).atan2(f[0].hypot(f[2]));
    let m = matmul(&matmul(&rot_x(pitch), &rot_y(yaw)), r);
    Angles {
        yaw: yaw.to_degrees(),
        pitch: pitch.to_degrees(),
        roll: m[1][0].atan2(m[0][0]).to_degrees(),
    }
}

/// Where the line from the nose tip along `forward` meets the camera's
/// plane (z = 0), mm in the camera's x and y. None when the face looks
/// away from that plane, or nearly along it.
pub fn hit(p: &Pose) -> Option<[f64; 2]> {
    let f = forward(&p.r);
    if f[2] > -0.1 {
        return None;
    }
    let s = -p.t[2] / f[2];
    Some([p.t[0] + s * f[0], p.t[1] + s * f[1]])
}

fn sq_err(model: &[V3], img: &[[f64; 2]], cam: &Camera, r: &M3, t: &V3) -> Option<f64> {
    let mut e = 0.0;
    for (x, u) in model.iter().zip(img) {
        let rx = mul(r, *x);
        let p = [rx[0] + t[0], rx[1] + t[1], rx[2] + t[2]];
        if p[2].is_nan() || p[2] < 1.0 {
            return None;
        }
        let q = cam.project(p);
        e += (q[0] - u[0]).powi(2) + (q[1] - u[1]).powi(2);
    }
    // A point or camera that isn't a number gives no pose.
    e.is_finite().then_some(e)
}

/// Solves A x = b by Gaussian elimination with partial pivoting.
fn solve6(mut a: [[f64; 6]; 6], mut b: [f64; 6]) -> Option<[f64; 6]> {
    for c in 0..6 {
        let p = (c..6).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        b.swap(c, p);
        for r in c + 1..6 {
            let f = a[r][c] / a[c][c];
            for k in c..6 {
                a[r][k] -= f * a[c][k];
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = [0.0; 6];
    for c in (0..6).rev() {
        let s: f64 = (c + 1..6).map(|k| a[c][k] * x[k]).sum();
        x[c] = (b[c] - s) / a[c][c];
    }
    Some(x)
}

/// A start with the face turned by `yaw` and `pitch`, degrees, placed so the
/// model's centroid lands on the points' centroid at the depth their spread
/// suggests.
pub fn guess(model: &[V3], img: &[[f64; 2]], cam: &Camera, yaw: f64, pitch: f64) -> (M3, V3) {
    let n = model.len() as f64;
    let r = from_angles(yaw, pitch, 0.0);
    let rm: Vec<V3> = model.iter().map(|x| mul(&r, *x)).collect();
    let mc = [0, 1, 2].map(|k| rm.iter().map(|x| x[k]).sum::<f64>() / n);
    let ic = [0, 1].map(|k| img.iter().map(|u| u[k]).sum::<f64>() / n);
    let ms = (rm
        .iter()
        .map(|x| (x[0] - mc[0]).powi(2) + (x[1] - mc[1]).powi(2))
        .sum::<f64>()
        / n)
        .sqrt();
    let is = (img
        .iter()
        .map(|u| (u[0] - ic[0]).powi(2) + (u[1] - ic[1]).powi(2))
        .sum::<f64>()
        / n)
        .sqrt()
        .max(1e-6);
    let z = cam.fx * ms / is;
    let t = [
        (ic[0] - cam.cx) * z / cam.fx - mc[0],
        (ic[1] - cam.cy) * z / cam.fy - mc[1],
        z - mc[2],
    ];
    (r, t)
}

/// Refines a start by damped Gauss-Newton. None if the points don't
/// match the model in number, there are fewer than 4, or the solve fails.
pub fn refine(model: &[V3], img: &[[f64; 2]], cam: &Camera, start: (M3, V3)) -> Option<Pose> {
    let n = model.len();
    if n < 4 || n != img.len() {
        return None;
    }
    let (mut r, mut t) = start;
    let mut err = sq_err(model, img, cam, &r, &t)?;
    let mut lambda = 1e-3;
    let mut iters = 0;
    'outer: while iters < 50 {
        iters += 1;
        let mut jtj = [[0.0; 6]; 6];
        let mut jtr = [0.0; 6];
        for (x, u) in model.iter().zip(img) {
            let a = mul(&r, *x);
            let p = [a[0] + t[0], a[1] + t[1], a[2] + t[2]];
            let iz = 1.0 / p[2];
            let res = [
                cam.fx * p[0] * iz + cam.cx - u[0],
                cam.fy * p[1] * iz + cam.cy - u[1],
            ];
            let du = [cam.fx * iz, 0.0, -cam.fx * p[0] * iz * iz];
            let dv = [0.0, cam.fy * iz, -cam.fy * p[1] * iz * iz];
            // d(p)/d(w) for p = exp(w) a + t is -[a]x.
            let s = [[0.0, a[2], -a[1]], [-a[2], 0.0, a[0]], [a[1], -a[0], 0.0]];
            for (d, e) in [(du, res[0]), (dv, res[1])] {
                let mut row = [0.0; 6];
                for k in 0..3 {
                    row[k] = d[0] * s[0][k] + d[1] * s[1][k] + d[2] * s[2][k];
                    row[3 + k] = d[k];
                }
                for i in 0..6 {
                    jtr[i] += row[i] * e;
                    for j in 0..6 {
                        jtj[i][j] += row[i] * row[j];
                    }
                }
            }
        }
        loop {
            let mut a = jtj;
            for (k, row) in a.iter_mut().enumerate() {
                row[k] += lambda * row[k] + 1e-9;
            }
            let Some(d) = solve6(a, jtr.map(|v| -v)) else {
                break 'outer;
            };
            let r2 = matmul(&exp_so3([d[0], d[1], d[2]]), &r);
            let t2 = [t[0] + d[3], t[1] + d[4], t[2] + d[5]];
            match sq_err(model, img, cam, &r2, &t2) {
                Some(e2) if e2 <= err => {
                    let gain = err - e2;
                    r = r2;
                    t = t2;
                    err = e2;
                    lambda = (lambda * 0.3).max(1e-9);
                    let step = d.iter().map(|v| v * v).sum::<f64>().sqrt();
                    if gain <= 1e-12 * (1.0 + err) || step < 1e-9 {
                        break 'outer;
                    }
                    break;
                }
                _ => {
                    lambda *= 10.0;
                    if lambda > 1e8 {
                        break 'outer;
                    }
                }
            }
        }
    }
    Some(Pose {
        r,
        t,
        rms: (err / n as f64).sqrt(),
        iters,
    })
}

/// The best of several starts: `prev` if given, the face looking at the
/// camera, and turned 35° each way and 25° up and down. A few points and a
/// generic face can have a second, mirrored minimum; more starts find the
/// lower one.
pub fn solve(model: &[V3], img: &[[f64; 2]], cam: &Camera, prev: Option<&Pose>) -> Option<Pose> {
    let mut starts = Vec::with_capacity(6);
    if let Some(p) = prev {
        starts.push((p.r, p.t));
    }
    for (y, p) in [
        (0.0, 0.0),
        (35.0, 0.0),
        (-35.0, 0.0),
        (0.0, 25.0),
        (0.0, -25.0),
    ] {
        starts.push(guess(model, img, cam, y, p));
    }
    starts
        .into_iter()
        .filter_map(|s| refine(model, img, cam, s))
        .filter(|p| p.t[2] > 0.0)
        .min_by(|a, b| a.rms.total_cmp(&b.rms))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [V3; 12] = [
        face::NOSE_TIP,
        face::R_EYE,
        face::L_EYE,
        face::R_EYE_OUTER,
        face::R_EYE_INNER,
        face::L_EYE_INNER,
        face::L_EYE_OUTER,
        face::R_MOUTH,
        face::L_MOUTH,
        face::CHIN,
        face::NASION,
        face::SUBNASALE,
    ];

    fn cam() -> Camera {
        Camera::from_hfov(640.0, 480.0, 60.0)
    }

    fn project(model: &[V3], r: &M3, t: V3) -> Vec<[f64; 2]> {
        model
            .iter()
            .map(|x| {
                let a = mul(r, *x);
                cam().project([a[0] + t[0], a[1] + t[1], a[2] + t[2]])
            })
            .collect()
    }

    #[test]
    fn angles_round_trip() {
        for (y, p, r) in [(0.0, 0.0, 0.0), (30.0, -12.0, 5.0), (-55.0, 20.0, -8.0)] {
            let a = angles(&from_angles(y, p, r));
            assert!((a.yaw - y).abs() < 1e-9, "{a:?}");
            assert!((a.pitch - p).abs() < 1e-9, "{a:?}");
            assert!((a.roll - r).abs() < 1e-9, "{a:?}");
        }
        // Yaw to the image's right moves the nose's direction to +x.
        assert!(forward(&from_angles(20.0, 0.0, 0.0))[0] > 0.0);
        // Pitch up moves it to -y, up in the image.
        assert!(forward(&from_angles(0.0, 20.0, 0.0))[1] < 0.0);
    }

    #[test]
    fn exact_points_give_the_pose_back() {
        for model in [&ALL[..], &face::FIVE[..]] {
            for (y, p, r) in [
                (0.0, 0.0, 0.0),
                (30.0, -12.0, 5.0),
                (-45.0, 15.0, -10.0),
                (50.0, 5.0, 0.0),
            ] {
                let rot = from_angles(y, p, r);
                let t = [40.0, -25.0, 650.0];
                let img = project(model, &rot, t);
                let pose = solve(model, &img, &cam(), None).expect("solved");
                let a = angles(&pose.r);
                assert!((a.yaw - y).abs() < 0.01, "n {} {y} {p} {a:?}", model.len());
                assert!(
                    (a.pitch - p).abs() < 0.01,
                    "n {} {y} {p} {a:?}",
                    model.len()
                );
                assert!((a.roll - r).abs() < 0.01, "{a:?}");
                for k in 0..3 {
                    assert!((pose.t[k] - t[k]).abs() < 0.1, "{:?}", pose.t);
                }
                assert!(pose.rms < 1e-6);
            }
        }
    }

    #[test]
    fn noisy_points_stay_close() {
        // A fixed, deterministic half-pixel jitter.
        let noise = [
            0.5, -0.4, 0.3, -0.5, 0.2, 0.45, -0.3, -0.2, 0.4, -0.45, 0.1, 0.35,
        ];
        let rot = from_angles(25.0, -10.0, 3.0);
        let t = [0.0, 30.0, 600.0];
        let mut img = project(&ALL, &rot, t);
        for (i, u) in img.iter_mut().enumerate() {
            u[0] += noise[i];
            u[1] -= noise[(i + 5) % noise.len()];
        }
        let a = angles(&solve(&ALL, &img, &cam(), None).unwrap().r);
        assert!((a.yaw - 25.0).abs() < 2.0, "{a:?}");
        assert!((a.pitch + 10.0).abs() < 2.0, "{a:?}");
    }

    #[test]
    fn hit_is_where_the_nose_points_on_the_camera_plane() {
        // 600 mm away, turned 45° to the image's right: the line meets the
        // plane 600 mm to the right of the nose.
        let p = Pose {
            r: from_angles(45.0, 0.0, 0.0),
            t: [0.0, 0.0, 600.0],
            rms: 0.0,
            iters: 0,
        };
        let h = hit(&p).unwrap();
        assert!((h[0] - 600.0).abs() < 1e-6 && h[1].abs() < 1e-6, "{h:?}");
        let away = Pose {
            r: from_angles(95.0, 0.0, 0.0),
            ..p
        };
        assert!(hit(&away).is_none());
    }

    #[test]
    fn too_few_points_fail() {
        let img = project(&ALL[..3], &IDENTITY, [0.0, 0.0, 600.0]);
        assert!(solve(&ALL[..3], &img, &cam(), None).is_none());
    }
}
