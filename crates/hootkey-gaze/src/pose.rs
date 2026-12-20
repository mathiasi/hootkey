// SPDX-License-Identifier: GPL-3.0-or-later
//! Head pose from 2D landmarks: our own PnP, without OpenCV (M4, "Face and
//! pose"). A 3D face shape, a pinhole camera with an assumed field of view,
//! and damped Gauss-Newton on the 6 unknowns: a rotation, kept as a matrix
//! and updated by small rotation vectors, and a translation.
//!
//! Axes: the camera's x points right in the image, y down, and z away from
//! the camera. A face shape has the same axes when the face looks straight
//! into the camera: x to the image's right (the person's left), y down, z
//! into the head. Units are millimetres.

#![forbid(unsafe_code)]

/// A point or direction in 3D, mm.
pub type Vec3 = [f64; 3];
type Mat3 = [[f64; 3]; 3];

const IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// A pinhole camera, in the frame's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub fx: f64,
    pub fy: f64,
    pub cx: f64,
    pub cy: f64,
}

impl Camera {
    /// Square pixels, the centre in the middle, `hfov_deg` across `width`.
    /// The C920 isn't calibrated: Spike N assumed 60° across (D-066), and
    /// the monitors' calibration absorbs most of a wrong guess.
    pub fn from_hfov(width: f64, height: f64, hfov_deg: f64) -> Self {
        let f = width / 2.0 / (hfov_deg.to_radians() / 2.0).tan();
        Self {
            fx: f,
            fy: f,
            cx: width / 2.0,
            cy: height / 2.0,
        }
    }

    /// `hfov_deg` across a picture of 4 to 3 as high as this one, whatever
    /// this one's width: a camera that cuts off the sides to make a 4:3
    /// picture, as the StreamCam does, then has the same focal length at both
    /// shapes, in shares of the height. At 4:3 it is [`Self::from_hfov`]. On
    /// the Mac another app may set the size (D-m94gc).
    pub fn from_height(width: f64, height: f64, hfov_deg: f64) -> Self {
        Self {
            cx: width / 2.0,
            ..Self::from_hfov(height * 4.0 / 3.0, height, hfov_deg)
        }
    }

    /// Where a point in the camera's frame lands in the image.
    pub fn project(&self, p: Vec3) -> [f64; 2] {
        [
            self.fx * p[0] / p[2] + self.cx,
            self.fy * p[1] / p[2] + self.cy,
        ]
    }
}

/// Where the head points, degrees. Yaw is positive with the nose turned to
/// the image's right (the camera's right, the person's left); pitch is
/// positive with the nose up; roll is positive clockwise in the image.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Angles {
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
}

/// A face shape's place in the camera's frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    rotation: Mat3,
    /// The shape's origin in the camera's frame, mm. For [`crate::FaceShape`]
    /// that is the nose tip.
    pub position: Vec3,
    /// The root-mean-square distance between the landmarks and the shape's
    /// points as this pose projects them, pixels.
    pub rms_px: f64,
}

impl Pose {
    /// The shape turned by `angles` and moved to `position`.
    pub fn new(angles: Angles, position: Vec3) -> Self {
        Self {
            rotation: from_angles(angles),
            position,
            rms_px: 0.0,
        }
    }

    pub fn angles(&self) -> Angles {
        angles(&self.rotation)
    }

    /// Where the shape's points land in the image at this pose: synthetic
    /// landmarks, for tests.
    pub fn project(&self, shape: &[Vec3], camera: &Camera) -> Vec<[f64; 2]> {
        shape
            .iter()
            .map(|x| camera.project(self.place(*x)))
            .collect()
    }

    fn place(&self, x: Vec3) -> Vec3 {
        let r = mul(&self.rotation, x);
        [
            r[0] + self.position[0],
            r[1] + self.position[1],
            r[2] + self.position[2],
        ]
    }
}

/// The pose that best puts `shape`'s points on `image`'s, its landmarks in
/// the same order. Starts from `prev`, the last frame's pose, if given, and
/// from the face looking at the camera and turned 35° each way and 25° up
/// and down: a few points on a generic face can have a second, mirrored
/// minimum, and more starts find the lower one. None with fewer than 4
/// points, counts that differ, values that aren't numbers, or no pose in
/// front of the camera.
pub fn solve(
    shape: &[Vec3],
    image: &[[f64; 2]],
    camera: &Camera,
    prev: Option<&Pose>,
) -> Option<Pose> {
    if shape.len() < 4 || shape.len() != image.len() {
        return None;
    }
    let starts = prev.map(|p| (p.rotation, p.position)).into_iter().chain(
        [
            (0.0, 0.0),
            (35.0, 0.0),
            (-35.0, 0.0),
            (0.0, 25.0),
            (0.0, -25.0),
        ]
        .map(|(yaw, pitch)| guess(shape, image, camera, yaw, pitch)),
    );
    starts
        .filter_map(|start| refine(shape, image, camera, start))
        .filter(|p| p.position[2] > 0.0)
        .min_by(|a, b| a.rms_px.total_cmp(&b.rms_px))
}

/// A start with the face turned by `yaw` and `pitch`, degrees, placed so the
/// shape's centroid lands on the landmarks' centroid at the depth their
/// spread suggests.
fn guess(
    shape: &[Vec3],
    image: &[[f64; 2]],
    camera: &Camera,
    yaw: f64,
    pitch: f64,
) -> (Mat3, Vec3) {
    let n = shape.len() as f64;
    let r = from_angles(Angles {
        yaw,
        pitch,
        roll: 0.0,
    });
    let turned: Vec<Vec3> = shape.iter().map(|x| mul(&r, *x)).collect();
    let mc = [0, 1, 2].map(|k| turned.iter().map(|x| x[k]).sum::<f64>() / n);
    let ic = [0, 1].map(|k| image.iter().map(|u| u[k]).sum::<f64>() / n);
    let shape_spread = (turned
        .iter()
        .map(|x| (x[0] - mc[0]).powi(2) + (x[1] - mc[1]).powi(2))
        .sum::<f64>()
        / n)
        .sqrt();
    let image_spread = (image
        .iter()
        .map(|u| (u[0] - ic[0]).powi(2) + (u[1] - ic[1]).powi(2))
        .sum::<f64>()
        / n)
        .sqrt()
        .max(1e-6);
    let z = camera.fx * shape_spread / image_spread;
    let t = [
        (ic[0] - camera.cx) * z / camera.fx - mc[0],
        (ic[1] - camera.cy) * z / camera.fy - mc[1],
        z - mc[2],
    ];
    (r, t)
}

/// The summed squared reprojection error, pixels²; None if a point falls
/// behind the camera, isn't a finite number, or the sum isn't one.
fn squared_error(
    shape: &[Vec3],
    image: &[[f64; 2]],
    camera: &Camera,
    r: &Mat3,
    t: &Vec3,
) -> Option<f64> {
    let mut e = 0.0;
    for (x, u) in shape.iter().zip(image) {
        let rx = mul(r, *x);
        let p = [rx[0] + t[0], rx[1] + t[1], rx[2] + t[2]];
        if !(p.iter().all(|v| v.is_finite()) && p[2] >= 1.0) {
            return None;
        }
        let q = camera.project(p);
        e += (q[0] - u[0]).powi(2) + (q[1] - u[1]).powi(2);
    }
    e.is_finite().then_some(e)
}

/// Refines a start by Gauss-Newton with a little Levenberg-Marquardt
/// damping. It converges in a few steps from a near start; 30 is the cap.
fn refine(
    shape: &[Vec3],
    image: &[[f64; 2]],
    camera: &Camera,
    start: (Mat3, Vec3),
) -> Option<Pose> {
    const MAX_STEPS: u32 = 30;
    let (mut r, mut t) = start;
    let mut err = squared_error(shape, image, camera, &r, &t)?;
    let mut lambda = 1e-3;
    'steps: for _ in 0..MAX_STEPS {
        let mut jtj = [[0.0; 6]; 6];
        let mut jtr = [0.0; 6];
        for (x, u) in shape.iter().zip(image) {
            let a = mul(&r, *x);
            let p = [a[0] + t[0], a[1] + t[1], a[2] + t[2]];
            let iz = 1.0 / p[2];
            let res = [
                camera.fx * p[0] * iz + camera.cx - u[0],
                camera.fy * p[1] * iz + camera.cy - u[1],
            ];
            let du = [camera.fx * iz, 0.0, -camera.fx * p[0] * iz * iz];
            let dv = [0.0, camera.fy * iz, -camera.fy * p[1] * iz * iz];
            // d(p)/d(w) for p = exp(w) a + t, at w = 0, is -[a]x.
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
                break 'steps;
            };
            let r2 = matmul(&exp_so3([d[0], d[1], d[2]]), &r);
            let t2 = [t[0] + d[3], t[1] + d[4], t[2] + d[5]];
            match squared_error(shape, image, camera, &r2, &t2) {
                Some(e2) if e2 <= err => {
                    let gain = err - e2;
                    r = r2;
                    t = t2;
                    err = e2;
                    lambda = (lambda * 0.3).max(1e-9);
                    let step = d.iter().map(|v| v * v).sum::<f64>().sqrt();
                    if gain <= 1e-12 * (1.0 + err) || step < 1e-9 {
                        break 'steps;
                    }
                    break;
                }
                _ => {
                    lambda *= 10.0;
                    if lambda > 1e8 {
                        break 'steps;
                    }
                }
            }
        }
    }
    Some(Pose {
        rotation: r,
        position: t,
        rms_px: (err / shape.len() as f64).sqrt(),
    })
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
        let (pivot, pivot_b) = (a[c], b[c]);
        for r in c + 1..6 {
            let f = a[r][c] / pivot[c];
            for (x, p) in a[r][c..].iter_mut().zip(&pivot[c..]) {
                *x -= f * p;
            }
            b[r] -= f * pivot_b;
        }
    }
    let mut x = [0.0; 6];
    for c in (0..6).rev() {
        let s: f64 = (c + 1..6).map(|k| a[c][k] * x[k]).sum();
        x[c] = (b[c] - s) / a[c][c];
    }
    Some(x)
}

fn mul(m: &Mat3, v: Vec3) -> Vec3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn matmul(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut c = [[0.0; 3]; 3];
    for (i, row) in c.iter_mut().enumerate() {
        for (j, x) in row.iter_mut().enumerate() {
            *x = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    c
}

/// Rodrigues: the rotation by |w| radians about w.
fn exp_so3(w: Vec3) -> Mat3 {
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

fn rot_x(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn rot_y(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rot_z(a: f64) -> Mat3 {
    let (s, c) = a.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// The rotation with these angles: `angles(&from_angles(a))` is `a`.
fn from_angles(a: Angles) -> Mat3 {
    matmul(
        &matmul(&rot_y(-a.yaw.to_radians()), &rot_x(-a.pitch.to_radians())),
        &rot_z(a.roll.to_radians()),
    )
}

/// The way the face looks, a unit vector in the camera's frame: the shape's
/// -z.
fn forward(r: &Mat3) -> Vec3 {
    [-r[0][2], -r[1][2], -r[2][2]]
}

fn angles(r: &Mat3) -> Angles {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FACE;

    fn camera() -> Camera {
        Camera::from_hfov(640.0, 480.0, 60.0)
    }

    fn close(a: Angles, b: Angles, tol: f64) -> bool {
        (a.yaw - b.yaw).abs() < tol
            && (a.pitch - b.pitch).abs() < tol
            && (a.roll - b.roll).abs() < tol
    }

    #[test]
    fn by_the_height_a_wider_picture_has_the_same_focal_length() {
        let small = Camera::from_height(640.0, 480.0, 60.0);
        assert_eq!(small, Camera::from_hfov(640.0, 480.0, 60.0));
        let wide = Camera::from_height(1280.0, 720.0, 60.0);
        assert!((wide.fx - 1.5 * small.fx).abs() < 1e-9);
        assert_eq!((wide.cx, wide.cy), (640.0, 360.0));
        // That is 75.2° across at 16:9.
        let across = 2.0 * (640.0 / wide.fx).atan().to_degrees();
        assert!((across - 75.2).abs() < 0.05, "{across}");
    }

    #[test]
    fn angles_round_trip_and_point_the_documented_way() {
        for (yaw, pitch, roll) in [(0.0, 0.0, 0.0), (30.0, -12.0, 5.0), (-55.0, 20.0, -8.0)] {
            let a = Angles { yaw, pitch, roll };
            assert!(close(Pose::new(a, [0.0; 3]).angles(), a, 1e-9));
        }
        let turned = |yaw, pitch| {
            forward(&from_angles(Angles {
                yaw,
                pitch,
                roll: 0.0,
            }))
        };
        // Yaw to the image's right moves the nose's direction to +x; pitch
        // up moves it to -y, up in the image.
        assert!(turned(20.0, 0.0)[0] > 0.0);
        assert!(turned(0.0, 20.0)[1] < 0.0);
        // Looking straight at the camera is looking along -z.
        assert_eq!(turned(0.0, 0.0), [-0.0, -0.0, -1.0]);
    }

    #[test]
    fn exact_landmarks_give_the_pose_back() {
        for (yaw, pitch, roll) in [
            (0.0, 0.0, 0.0),
            (30.0, -12.0, 5.0),
            (-45.0, 15.0, -10.0),
            (50.0, 5.0, 0.0),
            (-20.0, -25.0, 3.0),
        ] {
            let truth = Pose::new(Angles { yaw, pitch, roll }, [40.0, -25.0, 650.0]);
            let image = truth.project(&FACE, &camera());
            let pose = solve(&FACE, &image, &camera(), None).unwrap();
            assert!(
                close(pose.angles(), truth.angles(), 0.01),
                "{yaw} {pitch}: {:?}",
                pose.angles()
            );
            for k in 0..3 {
                assert!(
                    (pose.position[k] - truth.position[k]).abs() < 0.1,
                    "{:?}",
                    pose.position
                );
            }
            assert!(pose.rms_px < 1e-6, "{}", pose.rms_px);
        }
    }

    #[test]
    fn the_last_pose_is_a_start() {
        let truth = Pose::new(
            Angles {
                yaw: 42.0,
                pitch: -8.0,
                roll: 2.0,
            },
            [-30.0, 10.0, 700.0],
        );
        let image = truth.project(&FACE, &camera());
        let near = Pose::new(
            Angles {
                yaw: 40.0,
                pitch: -7.0,
                roll: 0.0,
            },
            [-25.0, 12.0, 690.0],
        );
        let pose = solve(&FACE, &image, &camera(), Some(&near)).unwrap();
        assert!(
            close(pose.angles(), truth.angles(), 0.01),
            "{:?}",
            pose.angles()
        );
    }

    #[test]
    fn half_a_pixel_of_noise_moves_the_angles_little() {
        // A fixed half-pixel jitter, so the test is deterministic.
        let jitter = [0.5, -0.4, 0.3, -0.5, 0.2, 0.45, -0.3, -0.2, 0.4, -0.45];
        let truth = Pose::new(
            Angles {
                yaw: 25.0,
                pitch: -10.0,
                roll: 3.0,
            },
            [0.0, 30.0, 600.0],
        );
        let mut image = truth.project(&FACE, &camera());
        for (i, u) in image.iter_mut().enumerate() {
            u[0] += jitter[i];
            u[1] -= jitter[(i + 5) % jitter.len()];
        }
        let a = solve(&FACE, &image, &camera(), None).unwrap().angles();
        assert!((a.yaw - 25.0).abs() < 2.0, "{a:?}");
        assert!((a.pitch + 10.0).abs() < 2.0, "{a:?}");
    }

    #[test]
    fn bad_input_gives_no_pose() {
        let image = Pose::new(Angles::default(), [0.0, 0.0, 600.0]).project(&FACE, &camera());
        // Too few points, or counts that differ.
        assert!(solve(&FACE[..3], &image[..3], &camera(), None).is_none());
        assert!(solve(&FACE, &image[..9], &camera(), None).is_none());
        // A landmark that isn't a number.
        let mut nan = image;
        nan[4][0] = f64::NAN;
        assert!(solve(&FACE, &nan, &camera(), None).is_none());
        // A last pose infinitely far away would put every point on the
        // principal point with no error: it is no start.
        let centre = vec![[320.0, 240.0]; FACE.len()];
        let far = Pose::new(Angles::default(), [0.0, 0.0, f64::INFINITY]);
        let p = solve(&FACE, &centre, &camera(), Some(&far));
        assert!(
            p.is_none_or(|p| p.position.iter().all(|v| v.is_finite())),
            "{p:?}"
        );
    }
}
