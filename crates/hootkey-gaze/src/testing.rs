// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic faces for the unit tests: no images, no model files.

#![forbid(unsafe_code)]

use crate::face::{FaceBox, LANDMARKS};
use crate::points::Regions;
use crate::pose::{Camera, Pose, Vec3};

/// Spike N's generic face, as [`crate::FaceShape::GENERIC`] holds it.
pub const FACE: [Vec3; 10] = [
    [-45.0, -37.0, 34.0],
    [-16.0, -38.0, 27.0],
    [16.0, -38.0, 27.0],
    [45.0, -37.0, 34.0],
    [0.0, 0.0, 0.0],
    [-25.0, 31.0, 27.0],
    [25.0, 31.0, 27.0],
    [0.0, 70.0, 22.0],
    [0.0, -48.0, 21.0],
    [0.0, 15.0, 15.0],
];

/// All 68 points of a face in the pose's axes: [`FACE`] at the pose's
/// landmarks, the eyes' outlines around their corners, and the rest on a
/// rough jaw and brow. Only the pose's points and the eyes matter.
pub fn face68() -> [Vec3; LANDMARKS] {
    let mut p = [[0.0, 20.0, 30.0]; LANDMARKS];
    // The jaw, 0-16, and the brows, 17-26: an arc, enough to fill a box.
    for (i, q) in p.iter_mut().enumerate().take(17) {
        let a = (i as f64 / 16.0 - 0.5) * std::f64::consts::PI;
        *q = [70.0 * a.sin(), 70.0 * a.cos() - 10.0, 60.0];
    }
    for (i, q) in p.iter_mut().enumerate().skip(17).take(10) {
        *q = [-50.0 + 100.0 * (i - 17) as f64 / 9.0, -55.0, 30.0];
    }
    for (i, &k) in crate::face::POSE_LANDMARKS.iter().enumerate() {
        p[k] = FACE[i];
    }
    // The person's right eye, 36 (outer) to 39 (inner), lids above and below.
    p[37] = [-36.0, -41.0, 29.0];
    p[38] = [-25.0, -41.0, 28.0];
    p[40] = [-25.0, -35.0, 28.0];
    p[41] = [-36.0, -35.0, 29.0];
    // The left eye, 42 (inner) to 45 (outer).
    p[43] = [25.0, -41.0, 28.0];
    p[44] = [36.0, -41.0, 29.0];
    p[46] = [36.0, -35.0, 29.0];
    p[47] = [25.0, -35.0, 28.0];
    p
}

/// [`face68`] as a 3DMM's mean face holds it: 204 values, x to the image's
/// right, y up, z out of the face, the origin behind the head.
pub fn mean_face() -> Vec<f32> {
    face68()
        .iter()
        .flat_map(|p| [p[0], 10.0 - p[1], 120.0 - p[2]])
        .map(|v| v as f32)
        .collect()
}

pub fn camera() -> Camera {
    Camera::from_hfov(640.0, 480.0, 60.0)
}

/// The 68 landmarks a camera sees at `pose`, and the box around them.
pub fn landmarks(pose: &Pose) -> ([[f32; 2]; LANDMARKS], FaceBox) {
    let image = pose.project(&face68(), &camera());
    let mut out = [[0.0f32; 2]; LANDMARKS];
    for (o, u) in out.iter_mut().zip(&image) {
        *o = [u[0] as f32, u[1] as f32];
    }
    let (x0, x1) = out
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[0]), b.max(p[0])));
    let (y0, y1) = out
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
    (
        out,
        FaceBox {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        },
    )
}

/// Vision's regions as `camera` sees [`FACE`] at `pose`, with other points
/// round it, the person's left eye first.
pub fn regions(pose: &Pose, camera: &Camera) -> Regions {
    let g = FACE;
    let lid = |a: usize, b: usize, dy: f64| {
        let m = [0, 1, 2].map(|k| f64::midpoint(g[a][k], g[b][k]));
        [m[0], m[1] + dy, m[2] - 4.0]
    };
    let shape: [Vec<Vec3>; 6] = [
        // An eye each, its outline starting at the top lid.
        vec![lid(2, 3, -5.0), g[3], lid(2, 3, 5.0), g[2]],
        vec![lid(0, 1, -5.0), g[0], lid(0, 1, 5.0), g[1]],
        vec![
            g[8],
            [0.0, -32.0, 14.0],
            [0.0, -16.0, 7.0],
            g[4],
            [-14.0, 6.0, 14.0],
            [14.0, 6.0, 14.0],
        ],
        vec![
            [0.0, -32.0, 14.0],
            [-16.0, -5.0, 20.0],
            [-17.0, 12.0, 20.0],
            [-8.0, 13.0, 16.0],
            g[9],
            [8.0, 13.0, 16.0],
            [17.0, 12.0, 20.0],
            [16.0, -5.0, 20.0],
        ],
        vec![g[5], [0.0, 24.0, 12.0], g[6], [0.0, 40.0, 14.0]],
        (0..17)
            .map(|i| {
                let t = f64::from(i - 8) / 8.0;
                let [x, y, z] = g[7];
                [x + 70.0 * t, y - 70.0 * t * t, z + 68.0 * t * t]
            })
            .collect(),
    ];
    let [left, right, crest, nose, lips, contour] = shape.map(|v| {
        let seen = pose.project(&v, camera);
        seen.iter().map(|p| p.map(|c| c as f32)).collect()
    });
    Regions {
        eyes: [left, right],
        crest,
        nose,
        lips,
        contour,
    }
}
