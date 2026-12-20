// SPDX-License-Identifier: GPL-3.0-or-later
//! From Vision's face regions to the 68 landmarks that Hootkey's pose reads
//! (`hootkey_gaze::HeadPose`). Only the ten the pose is solved from and the
//! eyes' middles are real; the rest stay at zero, which nothing reads.
//!
//! Apple doesn't say what each point of a region is. The places here are from
//! a drawn face looking at the camera (`mac-headpose bench`, macOS 27.3,
//! revision 3 with 76 points), so a nose or a face's outline with another count
//! gives nothing. Of the eyes and the lips only the outermost points are used,
//! whatever their count.

use hootkey_gaze::{LANDMARKS, POSE_LANDMARKS};

pub type P = [f64; 2];

/// Vision's regions, in the frame's pixels with y down.
#[derive(Clone, Debug, Default)]
pub struct Regions {
    /// The two eyes' outlines, in either order.
    pub eyes: [Vec<P>; 2],
    /// Four down the nose's ridge, from its root to its tip, then one on each
    /// side of the tip.
    pub crest: Vec<P>,
    /// Eight round the nose: from the ridge down one side, along the base,
    /// whose middle is the fifth, and up the other side.
    pub nose: Vec<P>,
    pub lips: Vec<P>,
    /// Seventeen from cheek over chin to cheek: the chin is the ninth.
    pub contour: Vec<P>,
}

/// The ten points in [`POSE_LANDMARKS`]' order, and the eyes' middles, the
/// image's left one first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picked {
    pub points: [P; POSE_LANDMARKS.len()],
    pub eyes: [P; 2],
}

fn middle(v: &[P]) -> Option<P> {
    let n = v.len() as f64;
    (n > 0.0).then(|| [0, 1].map(|k| v.iter().map(|p| p[k]).sum::<f64>() / n))
}

/// The two points of `v` farthest along `axis`, each way.
fn ends(v: &[P], axis: P) -> Option<[P; 2]> {
    let along = |p: &P| p[0] * axis[0] + p[1] * axis[1];
    let by = |a: &&P, b: &&P| along(a).total_cmp(&along(b));
    Some([*v.iter().min_by(by)?, *v.iter().max_by(by)?])
}

/// None if a region is missing, or isn't laid out as above.
pub fn pick(r: &Regions) -> Option<Picked> {
    let mut eyes = [(middle(&r.eyes[0])?, 0), (middle(&r.eyes[1])?, 1)];
    if eyes[0].0[0] > eyes[1].0[0] {
        eyes.swap(0, 1);
    }
    let [(left, l), (right, r_)] = eyes;
    // The face's own way across, from eye to eye.
    let across = [right[0] - left[0], right[1] - left[1]];
    let [left_outer, left_inner] = ends(&r.eyes[l], across)?;
    let [right_inner, right_outer] = ends(&r.eyes[r_], across)?;
    let &[root, _, _, tip, _, _] = r.crest.as_slice() else {
        return None;
    };
    let &[_, _, _, _, base, _, _, _] = r.nose.as_slice() else {
        return None;
    };
    let chin = *r.contour.get(8).filter(|_| r.contour.len() == 17)?;
    let [mouth_left, mouth_right] = ends(&r.lips, across)?;
    Some(Picked {
        points: [
            left_outer,
            left_inner,
            right_inner,
            right_outer,
            tip,
            mouth_left,
            mouth_right,
            chin,
            root,
            base,
        ],
        eyes: [left, right],
    })
}

impl Picked {
    /// As the 68 landmarks, with each eye's other points at its middle, so
    /// that the plausibility check sees the eye where it is.
    pub fn landmarks(&self) -> [[f32; 2]; LANDMARKS] {
        let small = |p: P| p.map(|v| v as f32);
        let mut out = [[0.0; 2]; LANDMARKS];
        out[36..42].fill(small(self.eyes[0]));
        out[42..48].fill(small(self.eyes[1]));
        for (i, p) in POSE_LANDMARKS.into_iter().zip(self.points) {
            out[i] = small(p);
        }
        out
    }
}

/// The face's box as its points give it, as Hootkey follows a face on Windows
/// (`hootkey_gaze`'s `follow.rs`): the box's middle from the points' centre,
/// and its size, both in units of the points' spread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relation {
    offset: P,
    size: P,
}

/// The points' centre, and their root-mean-square distance from it, at
/// least 1.
fn spread(all: &[P]) -> (P, f64) {
    let c = middle(all).unwrap_or_default();
    let ss: f64 = all
        .iter()
        .map(|p| (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2))
        .sum();
    (c, (ss / all.len().max(1) as f64).sqrt().max(1.0))
}

impl Relation {
    /// Of a box (x, y, width, height) that a search gave to the points found
    /// in it.
    pub fn of([x, y, w, h]: [f64; 4], all: &[P]) -> Self {
        let (c, s) = spread(all);
        Self {
            offset: [(x + w / 2.0 - c[0]) / s, (y + h / 2.0 - c[1]) / s],
            size: [w / s, h / s],
        }
    }

    /// The box round these points.
    pub fn boxed(self, all: &[P]) -> [f64; 4] {
        let (c, s) = spread(all);
        let [w, h] = self.size.map(|v| v * s);
        [
            c[0] + self.offset[0] * s - w / 2.0,
            c[1] + self.offset[1] * s - h / 2.0,
            w,
            h,
        ]
    }
}

/// Where the nose's line meets the camera's plane, mm, as Spike N's `hit`:
/// from the pose's yaw and pitch and the nose tip's place.
pub fn hit(yaw_deg: f64, pitch_deg: f64, at: [f64; 3]) -> Option<P> {
    let (yaw, pitch) = (yaw_deg.to_radians(), pitch_deg.to_radians());
    let f = [
        yaw.sin() * pitch.cos(),
        -pitch.sin(),
        -yaw.cos() * pitch.cos(),
    ];
    if f[2] > -0.1 {
        return None;
    }
    let s = -at[2] / f[2];
    Some([at[0] + s * f[0], at[1] + s * f[1]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use hootkey_gaze::{Angles, Camera, FaceBox, FaceShape, HeadPose, Pose};

    /// The generic face's points, and others round them, seen at `angles`.
    fn seen(angles: Angles, camera: &Camera) -> Regions {
        let s = FaceShape::GENERIC;
        let g = s.points();
        let lid = |a: usize, b: usize, dy: f64| {
            let m = [0, 1, 2].map(|k| f64::midpoint(g[a][k], g[b][k]));
            [m[0], m[1] + dy, m[2] - 4.0]
        };
        let side = |x: f64, y: f64, z: f64| [x, y, z];
        let shape = [
            // An eye each, its outline starting at the top lid.
            vec![lid(2, 3, -5.0), g[3], lid(2, 3, 5.0), g[2]],
            vec![lid(0, 1, -5.0), g[0], lid(0, 1, 5.0), g[1]],
            vec![
                g[8],
                side(0.0, -32.0, 14.0),
                side(0.0, -16.0, 7.0),
                g[4],
                side(-14.0, 6.0, 14.0),
                side(14.0, 6.0, 14.0),
            ],
            vec![
                side(0.0, -32.0, 14.0),
                side(-16.0, -5.0, 20.0),
                side(-17.0, 12.0, 20.0),
                side(-8.0, 13.0, 16.0),
                g[9],
                side(8.0, 13.0, 16.0),
                side(17.0, 12.0, 20.0),
                side(16.0, -5.0, 20.0),
            ],
            vec![g[5], side(0.0, 24.0, 12.0), g[6], side(0.0, 40.0, 14.0)],
            (0..17)
                .map(|i| {
                    let t = f64::from(i - 8) / 8.0;
                    let [x, y, z] = g[7];
                    side(x + 70.0 * t, y - 70.0 * t * t, z + 68.0 * t * t)
                })
                .collect(),
        ];
        let pose = Pose::new(angles, [40.0, -20.0, 650.0]);
        let [a, b, crest, nose, lips, contour] = shape.map(|v| pose.project(&v, camera));
        Regions {
            eyes: [a, b],
            crest,
            nose,
            lips,
            contour,
        }
    }

    #[test]
    fn the_pose_comes_back_from_vision_regions() {
        let camera = Camera::from_hfov(640.0, 480.0, 60.0);
        for (yaw, pitch, roll) in [
            (0.0, 0.0, 0.0),
            (30.0, 5.0, 0.0),
            (-35.0, -10.0, 8.0),
            (10.0, 20.0, -12.0),
        ] {
            let regions = seen(Angles { yaw, pitch, roll }, &camera);
            let p = pick(&regions).unwrap();
            assert!(p.eyes[0][0] < p.eyes[1][0]);
            let (w, h) = (110.0, 110.0);
            let face = FaceBox {
                x: 260.0,
                y: 150.0,
                width: w,
                height: h,
            };
            let got = HeadPose::new(FaceShape::GENERIC, camera)
                .solve(&p.landmarks(), face)
                .unwrap();
            let a = got.angles();
            for (got, want) in [(a.yaw, yaw), (a.pitch, pitch), (a.roll, roll)] {
                assert!((got - want).abs() < 0.1, "{a:?}, not {yaw} {pitch} {roll}");
            }
        }
    }

    #[test]
    fn a_missing_region_gives_no_points() {
        let camera = Camera::from_hfov(640.0, 480.0, 60.0);
        let whole = seen(Angles::default(), &camera);
        assert!(pick(&whole).is_some());
        let mut r = whole.clone();
        r.lips.clear();
        assert_eq!(pick(&r), None);
        // Another layout could put the tip anywhere.
        let mut r = whole;
        r.crest.pop();
        assert_eq!(pick(&r), None);
        assert_eq!(pick(&Regions::default()), None);
    }

    #[test]
    fn a_box_follows_its_points() {
        let all = [[100.0, 100.0], [160.0, 110.0], [130.0, 170.0]];
        let at = [90.0, 80.0, 100.0, 100.0];
        let r = Relation::of(at, &all);
        let near = |a: [f64; 4], b: [f64; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9);
        assert!(near(r.boxed(&all), at));
        // Moved by (20, -10), and then twice as large about the origin.
        let moved = all.map(|p| [p[0] + 20.0, p[1] - 10.0]);
        assert!(near(r.boxed(&moved), [110.0, 70.0, 100.0, 100.0]));
        let larger = all.map(|p| p.map(|v| 2.0 * v));
        assert!(near(r.boxed(&larger), [180.0, 160.0, 200.0, 200.0]));
    }

    #[test]
    fn the_nose_line_meets_the_camera_plane() {
        // Straight ahead it meets the plane where the nose is; turned to the
        // image's right and up, to the right of it and above.
        let at = [10.0, 20.0, 600.0];
        assert_eq!(hit(0.0, 0.0, at), Some([10.0, 20.0]));
        let [x, y] = hit(45.0, 0.0, at).unwrap();
        assert!((x - 610.0).abs() < 1e-6 && (y - 20.0).abs() < 1e-6);
        assert!(hit(0.0, 10.0, at).unwrap()[1] < 20.0);
        assert_eq!(hit(95.0, 0.0, at), None);
    }
}
