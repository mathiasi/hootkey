// SPDX-License-Identifier: GPL-3.0-or-later
//! YuNet finds the face and the 3DMM fits it (D-066, Spike N's
//! `pair-track`). YuNet runs on every 10th frame, and at once after a frame
//! with no plausible face. In between, the box follows the last frame's 68
//! points: it keeps the relation to their centre and spread that it had on
//! the last frame YuNet ran.
//!
//! [`ByPoints`] is the gaze thread's [`HeadReader`] on such models: the
//! follower, then the head's pose from the points.

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::calibration::FacePoints;
use crate::camera::Camera;
use crate::detect::{Detection, largest};
use crate::face::{FaceBox, FaceShape, HeadPose, LANDMARKS, plausible};
use crate::frame::Frame;
use crate::pose::{self, Pose};
use crate::source::{HFOV_DEG, HeadReader};

/// YuNet runs on one frame in this many while the face is followed.
pub const DETECT_EVERY: u32 = 10;

/// 68 points in the frame's pixels.
pub type Landmarks = [[f32; 2]; LANDMARKS];

#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct ModelError(pub String);

/// The two face models.
pub trait FaceModels {
    /// YuNet on the frame: the faces it finds, in the frame's pixels.
    fn detect(&mut self, frame: &Frame<'_>) -> Result<Vec<Detection>, ModelError>;

    /// The 3DMM on `face_box`: its 68 points in the frame's pixels.
    fn landmarks(&mut self, frame: &Frame<'_>, face_box: FaceBox) -> Result<Landmarks, ModelError>;
}

/// A face in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    /// Where the 3DMM looked: YuNet's box, or the followed one.
    pub face_box: FaceBox,
    pub landmarks: Landmarks,
    /// YuNet ran on this frame.
    pub detected: bool,
    /// The points pass the plausibility check, so the next frame follows.
    pub plausible: bool,
}

/// The box as the points' centre and spread give it: the centre's offset
/// and the box's size, in units of the spread.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Relation {
    offset: [f32; 2],
    size: [f32; 2],
}

/// The points' centre, and their root-mean-square distance from it, at
/// least 1.
fn spread(points: &Landmarks) -> ([f32; 2], f32) {
    let n = points.len() as f32;
    let (sx, sy) = points
        .iter()
        .fold((0.0, 0.0), |(x, y), p| (x + p[0], y + p[1]));
    let c = [sx / n, sy / n];
    let ss: f32 = points
        .iter()
        .map(|p| (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2))
        .sum();
    (c, (ss / n).sqrt().max(1.0))
}

fn relation(b: FaceBox, points: &Landmarks) -> Relation {
    let (c, s) = spread(points);
    Relation {
        offset: [
            (b.x + b.width / 2.0 - c[0]) / s,
            (b.y + b.height / 2.0 - c[1]) / s,
        ],
        size: [b.width / s, b.height / s],
    }
}

fn boxed(r: Relation, points: &Landmarks) -> FaceBox {
    let (c, s) = spread(points);
    let (w, h) = (r.size[0] * s, r.size[1] * s);
    FaceBox {
        x: c[0] + r.offset[0] * s - w / 2.0,
        y: c[1] + r.offset[1] * s - h / 2.0,
        width: w,
        height: h,
    }
}

/// Follows the face from frame to frame.
#[derive(Clone, Debug, Default)]
pub struct Follower {
    /// Frames since YuNet last ran, that one included.
    since: u32,
    relation: Option<Relation>,
    /// The last frame's points, while they are plausible.
    last: Option<Landmarks>,
    /// YuNet ran on the last frame, and gave an answer.
    detected: bool,
}

impl Follower {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether YuNet was run on the last frame, even if it or the 3DMM
    /// then failed.
    pub fn detected(&self) -> bool {
        self.detected
    }

    /// Forgets the face: the next frame runs YuNet.
    pub fn reset(&mut self) {
        self.last = None;
        self.relation = None;
    }

    /// The face in `frame`, or None if YuNet found none. A model's error
    /// forgets the face too.
    pub fn next<M: FaceModels>(
        &mut self,
        frame: &Frame<'_>,
        models: &mut M,
    ) -> Result<Option<Face>, ModelError> {
        let r = self.find(frame, models);
        if !matches!(r, Ok(Some(_))) {
            self.reset();
        }
        r
    }

    fn find<M: FaceModels>(
        &mut self,
        frame: &Frame<'_>,
        models: &mut M,
    ) -> Result<Option<Face>, ModelError> {
        self.detected = false;
        let (w, h) = (frame.width as f32, frame.height as f32);
        // Follow while the box stays mostly in the frame.
        let inside = |b: &FaceBox| {
            b.width > 16.0
                && b.x > -0.25 * b.width
                && b.y > -0.25 * b.height
                && b.x + 0.75 * b.width < w
                && b.y + 0.75 * b.height < h
        };
        let followed = match (self.relation, &self.last) {
            (Some(r), Some(p)) if self.since < DETECT_EVERY => {
                Some(boxed(r, p)).filter(|b| inside(b))
            }
            _ => None,
        };
        let (face_box, detected) = match followed {
            Some(b) => (b, false),
            None => {
                // A run that fails, or whose outputs don't decode, is a run.
                self.detected = true;
                let found = models.detect(frame)?;
                let Some(d) = largest(&found) else {
                    return Ok(None);
                };
                (d.face_box, true)
            }
        };
        let landmarks = models.landmarks(frame, face_box)?;
        if detected {
            self.since = 1;
            self.relation = Some(relation(face_box, &landmarks));
        } else {
            self.since += 1;
        }
        let ok = plausible(&landmarks, face_box);
        // A face that fails the check is found again by YuNet.
        self.last = ok.then_some(landmarks);
        Ok(Some(Face {
            face_box,
            landmarks,
            detected,
            plausible: ok,
        }))
    }
}

/// The head from a face's 68 points: [`Follower`] gives the points, and
/// [`HeadPose`] solves the pose from them.
#[derive(Debug)]
pub struct ByPoints<M> {
    models: M,
    follower: Follower,
    /// For frames of this size.
    head: Option<((usize, usize), HeadPose)>,
}

impl<M> ByPoints<M> {
    pub fn new(models: M) -> Self {
        Self {
            models,
            follower: Follower::new(),
            head: None,
        }
    }
}

impl<M, C> HeadReader<C> for ByPoints<M>
where
    M: FaceModels,
    C: for<'a> Camera<Frame<'a> = Frame<'a>>,
{
    const FACE_POINTS: FacePoints = FacePoints::Facemap;

    fn usable(&self, frame: &Frame<'_>) -> bool {
        frame.check().is_ok()
    }

    fn read(&mut self, frame: &Frame<'_>) -> Result<Option<Pose>, ModelError> {
        let size = (frame.width, frame.height);
        let mut head = match self.head.take() {
            Some((s, head)) if s == size => head,
            _ => {
                let camera = pose::Camera::from_hfov(size.0 as f64, size.1 as f64, HFOV_DEG);
                HeadPose::new(FaceShape::GENERIC, camera)
            }
        };
        let found = self.follower.next(frame, &mut self.models);
        let pose = match &found {
            Ok(Some(face)) => head.solve(&face.landmarks, face.face_box),
            Ok(None) | Err(_) => None,
        };
        if pose.is_none() {
            head.reset();
        }
        self.head = Some((size, head));
        found.map(|_| pose)
    }

    /// YuNet ran, even if it or the 3DMM then failed.
    fn searched(&self) -> bool {
        self.follower.detected()
    }

    fn reset(&mut self) {
        self.follower.reset();
        if let Some((_, head)) = &mut self.head {
            head.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::camera::{CameraError, Mailbox, Wake};
    use crate::frame::PixelFormat;
    use crate::pose::Angles;
    use crate::testing::landmarks;

    /// A face that moves 5 pixels right each frame, and YuNet's box around
    /// it, 10% larger than the points'.
    #[derive(Default)]
    struct Fake {
        frame: u32,
        detects: Vec<u32>,
        fits: Vec<(u32, FaceBox)>,
        /// Frames from which YuNet finds nothing.
        gone_from: Option<u32>,
        /// Frames on which the points fail the plausibility check.
        implausible: Vec<u32>,
        fail_fit: bool,
        fail_detect: bool,
    }

    impl Fake {
        fn truth(&self) -> (Landmarks, FaceBox) {
            let pose = Pose::new(
                Angles {
                    yaw: 10.0,
                    pitch: 0.0,
                    roll: 0.0,
                },
                [5.0 * f64::from(self.frame) - 50.0, 0.0, 650.0],
            );
            let (mut lm, b) = landmarks(&pose);
            if self.implausible.contains(&self.frame) {
                // The eyes squeezed together.
                let mid = (lm[39][0] + lm[42][0]) / 2.0;
                for p in &mut lm[36..48] {
                    p[0] = mid + (p[0] - mid) * 0.3;
                }
            }
            let grow = |v: f32| v * 1.1;
            let wide = FaceBox {
                x: b.x - 0.05 * b.width,
                y: b.y - 0.05 * b.height,
                width: grow(b.width),
                height: grow(b.height),
            };
            (lm, wide)
        }
    }

    impl FaceModels for Fake {
        fn detect(&mut self, _: &Frame<'_>) -> Result<Vec<Detection>, ModelError> {
            self.detects.push(self.frame);
            if self.fail_detect {
                return Err(ModelError("YuNet's outputs".into()));
            }
            if self.gone_from.is_some_and(|f| self.frame >= f) {
                return Ok(vec![]);
            }
            let (_, b) = self.truth();
            Ok(vec![Detection {
                score: 0.9,
                face_box: b,
            }])
        }

        fn landmarks(&mut self, _: &Frame<'_>, face_box: FaceBox) -> Result<Landmarks, ModelError> {
            if self.fail_fit {
                return Err(ModelError("broken".into()));
            }
            self.fits.push((self.frame, face_box));
            Ok(self.truth().0)
        }
    }

    const DATA: [u8; 0] = [];

    fn frame() -> Frame<'static> {
        Frame {
            format: PixelFormat::Yuy2,
            width: 640,
            height: 480,
            stride: 1280,
            bottom_up: false,
            data: &DATA,
        }
    }

    fn run(f: &mut Follower, m: &mut Fake, frames: std::ops::Range<u32>) -> Vec<Option<Face>> {
        frames
            .map(|i| {
                m.frame = i;
                f.next(&frame(), m).unwrap()
            })
            .collect()
    }

    #[test]
    fn yunet_runs_every_tenth_frame_and_the_box_follows_between() {
        let (mut f, mut m) = (Follower::new(), Fake::default());
        let faces = run(&mut f, &mut m, 0..25);
        assert_eq!(m.detects, [0, 10, 20]);
        assert!(faces.iter().all(|x| x.is_some_and(|x| x.plausible)));
        // A followed box is where the last frame's points put the face,
        // within a pixel; the face moves about 4 a frame.
        for &(i, b) in &m.fits.clone() {
            m.frame = if m.detects.contains(&i) { i } else { i - 1 };
            let want = m.truth().1;
            assert!((b.x - want.x).abs() < 1.0, "frame {i}: {b:?} {want:?}");
            assert!((b.width - want.width).abs() < 1.0, "frame {i}");
        }
        assert!(!faces[3].unwrap().detected);
        assert!(faces[10].unwrap().detected);
    }

    #[test]
    fn an_implausible_face_is_found_again_at_once() {
        let mut m = Fake {
            implausible: vec![4],
            ..Fake::default()
        };
        let mut f = Follower::new();
        let faces = run(&mut f, &mut m, 0..8);
        assert_eq!(m.detects, [0, 5]);
        assert!(!faces[4].unwrap().plausible);
    }

    #[test]
    fn no_face_and_model_errors_forget_the_face() {
        let mut m = Fake {
            gone_from: Some(10),
            ..Fake::default()
        };
        let mut f = Follower::new();
        let faces = run(&mut f, &mut m, 0..12);
        assert!(faces[..10].iter().all(Option::is_some));
        assert_eq!(faces[10..], [None, None]);
        assert_eq!(m.detects, [0, 10, 11], "no face: YuNet runs each frame");
        m.gone_from = None;
        m.frame = 12;
        assert!(f.next(&frame(), &mut m).unwrap().unwrap().detected);
        m.fail_fit = true;
        m.frame = 13;
        // Followed: YuNet didn't run before the 3DMM failed.
        assert!(f.next(&frame(), &mut m).is_err());
        assert!(!f.detected());
        // Forgotten, so YuNet runs, then the 3DMM fails: YuNet still ran.
        m.frame = 14;
        assert!(f.next(&frame(), &mut m).is_err());
        assert!(f.detected());
        m.fail_fit = false;
        m.frame = 15;
        assert!(f.next(&frame(), &mut m).unwrap().unwrap().detected);
        // YuNet itself fails: it was still run.
        m.fail_detect = true;
        f.reset();
        m.frame = 16;
        assert!(f.next(&frame(), &mut m).is_err());
        assert!(f.detected());
    }

    /// A camera that lends [`Frame`]s: only its type is used, as the
    /// reader's.
    struct Eye;

    impl Camera for Eye {
        type Frame<'a> = Frame<'a>;

        fn read(
            &mut self,
            _: std::time::Duration,
            _: &mut dyn FnMut(&Frame<'_>),
        ) -> Result<bool, CameraError> {
            Ok(false)
        }

        fn waker(&self) -> Arc<dyn Wake> {
            Arc::new(Mailbox::<()>::default())
        }
    }

    fn reader(m: Fake) -> impl HeadReader<Eye> {
        ByPoints::new(m)
    }

    #[test]
    fn the_pose_goes_by_each_frames_size() {
        let at = |width, height| Frame {
            width,
            height,
            ..frame()
        };
        // The same points mean another pose in a frame of another size.
        let want = |(w, h): (usize, usize)| {
            let camera = pose::Camera::from_hfov(w as f64, h as f64, HFOV_DEG);
            let (points, face_box) = Fake::default().truth();
            HeadPose::new(FaceShape::GENERIC, camera)
                .solve(&points, face_box)
                .unwrap()
        };
        let (small, large) = ((640, 480), (1280, 720));
        let apart = |a: &Pose, b: &Pose| {
            (0..3)
                .map(|k| (a.position[k] - b.position[k]).abs())
                .fold(0.0, f64::max)
        };
        assert!(apart(&want(small), &want(large)) > 100.0);
        let mut r = reader(Fake::default());
        for size in [small, large, small] {
            let got = r.read(&at(size.0, size.1)).unwrap().unwrap();
            assert!(apart(&got, &want(size)) < 0.01, "{size:?}: {got:?}");
        }
    }

    #[test]
    fn a_reader_follows_until_its_reset() {
        let mut r = reader(Fake::default());
        let mut searched = || {
            assert!(r.read(&frame()).unwrap().is_some());
            r.searched()
        };
        assert_eq!([searched(), searched()], [true, false]);
        r.reset();
        assert!(r.read(&frame()).unwrap().is_some());
        assert!(r.searched());
        // The fakes' frame has no data: it isn't whole.
        assert!(!r.usable(&frame()));
        let data = [0; 1280 * 480];
        assert!(r.usable(&Frame {
            data: &data,
            ..frame()
        }));
    }

    #[test]
    fn a_reader_passes_a_models_error_on() {
        let mut r = reader(Fake {
            fail_fit: true,
            ..Fake::default()
        });
        assert_eq!(r.read(&frame()), Err(ModelError("broken".into())));
        assert!(r.searched(), "YuNet ran before the 3DMM failed");
        // No face is no error.
        let mut r = reader(Fake {
            gone_from: Some(0),
            ..Fake::default()
        });
        assert_eq!(r.read(&frame()), Ok(None));
    }

    #[test]
    fn a_box_leaving_the_frame_is_detected_again() {
        let mut m = Fake::default();
        let mut f = Follower::new();
        // The face jumps past the frame's right edge. That frame follows
        // the last box; the next would put the box mostly outside, so
        // YuNet runs.
        run(&mut f, &mut m, 0..1);
        run(&mut f, &mut m, 140..142);
        assert_eq!(m.detects, [0, 141]);
    }
}
