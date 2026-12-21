// SPDX-License-Identifier: GPL-3.0-or-later
//! The head from what Apple's Vision finds, on the Mac (D-m94gc, Spike O's
//! `follow-found`): a search for the face in the whole frame, then its 76
//! points, then our own pose from ten of them.
//!
//! The search runs on every 10th frame, and at once after a frame without a
//! usable face. In between, the box follows the points ([`Relation`]), as on
//! Windows. Vision first lines up a box that isn't its own search's, at
//! about 1.6 ms of a core. So while the face is still where the last search
//! found it, Vision is given that again.
//!
//! [`ByVision`] has no system calls: they come through [`Vision`], which
//! `mac` gives.

#![forbid(unsafe_code)]

use crate::boxes::{Relation, mostly_inside};
use crate::calibration::FacePoints;
use crate::camera::Camera;
use crate::face::{FaceBox, FaceShape, HeadPose};
use crate::points::{P, Regions};
use crate::pose::{self, Pose};
use crate::source::{HFOV_DEG, HeadReader, ModelError};

/// The whole frame is searched on one frame in this many while the face is
/// followed.
pub const SEARCH_EVERY: u32 = 10;

/// How far a followed box may be from the one the search found, as a share
/// of its width, for the found one to be used again.
const STILL: f32 = 0.1;

/// Where the points are looked for.
#[derive(Debug)]
pub enum At<'a, S> {
    /// What a search found.
    Found(&'a S),
    /// A followed box.
    Box(FaceBox),
}

/// The points found on a face.
#[derive(Clone, Debug)]
pub struct Points {
    pub all: Vec<P>,
    pub regions: Regions,
}

/// Vision's two requests.
pub trait Vision {
    type Frame;
    /// What runs the requests on one frame.
    type Look;
    /// A face as a search found it, to be given back for its points.
    type Found;

    /// The frame's size in pixels; None for one without a picture.
    fn size(frame: &Self::Frame) -> Option<(usize, usize)>;

    fn look(&self, frame: &Self::Frame) -> Result<Self::Look, ModelError>;

    /// The largest face in the whole frame, if there is one, and its box.
    fn search(&self, look: &Self::Look) -> Result<Option<(FaceBox, Self::Found)>, ModelError>;

    /// The points of the face at `at`, if there is one.
    fn points(
        &self,
        look: &Self::Look,
        at: At<'_, Self::Found>,
    ) -> Result<Option<Points>, ModelError>;

    /// Runs one frame's calls, and then lets go of what the system kept for
    /// them.
    fn pooled<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
}

/// The face of the last frame, while it can be followed.
#[derive(Debug)]
struct Last<S> {
    all: Vec<P>,
    relation: Relation,
    /// The last search's face, and its box.
    found: S,
    found_at: FaceBox,
    /// Frames since that search, its own included.
    since: u32,
}

/// The gaze thread's reader on Apple's Vision.
#[derive(Debug)]
pub struct ByVision<V: Vision> {
    vision: V,
    last: Option<Last<V::Found>>,
    /// For frames of this size.
    head: Option<((usize, usize), HeadPose)>,
    searched: bool,
}

impl<V: Vision> ByVision<V> {
    pub fn new(vision: V) -> Self {
        Self {
            vision,
            last: None,
            head: None,
            searched: false,
        }
    }

    fn forget(&mut self) {
        self.last = None;
        if let Some((_, head)) = &mut self.head {
            head.reset();
        }
    }

    fn find(&mut self, frame: &V::Frame) -> Result<Option<Pose>, ModelError> {
        let Some(size) = V::size(frame) else {
            return Ok(None);
        };
        // Another app may change the size while the camera is read: the box
        // and the pose are in the old one's pixels.
        if self.head.as_ref().is_none_or(|(s, _)| *s != size) {
            let camera = pose::Camera::from_height(size.0 as f64, size.1 as f64, HFOV_DEG);
            self.head = Some((size, HeadPose::new(FaceShape::GENERIC, camera)));
            self.last = None;
        }
        let look = self.vision.look(frame)?;
        // Taken: a frame that gives no pose leaves nothing to follow.
        let followed = self.last.take().and_then(|l| {
            let at = l.relation.boxed(&l.all);
            (l.since < SEARCH_EVERY && mostly_inside(&at, size)).then_some((l, at))
        });
        let (at, points, last) = match followed {
            Some((last, at)) => {
                let given = if apart(at, last.found_at) < STILL {
                    At::Found(&last.found)
                } else {
                    At::Box(at)
                };
                (at, self.vision.points(&look, given)?, Ok(last))
            }
            None => {
                // A search that fails is a search.
                self.searched = true;
                let Some((at, found)) = self.vision.search(&look)? else {
                    return Ok(None);
                };
                (
                    at,
                    self.vision.points(&look, At::Found(&found))?,
                    Err(found),
                )
            }
        };
        let Some(Points { all, regions }) = points else {
            return Ok(None);
        };
        let pose = regions.landmarks().and_then(|l| {
            let (_, head) = self.head.as_mut()?;
            head.solve(&l, at)
        });
        self.last = pose.is_some().then(|| match last {
            Ok(last) => Last {
                all,
                since: last.since + 1,
                ..last
            },
            Err(found) => Last {
                relation: Relation::of(at, &all),
                all,
                found,
                found_at: at,
                since: 1,
            },
        });
        Ok(pose)
    }
}

impl<V, C> HeadReader<C> for ByVision<V>
where
    V: Vision,
    C: for<'a> Camera<Frame<'a> = V::Frame>,
{
    const FACE_POINTS: FacePoints = FacePoints::Vision;

    fn usable(&self, frame: &V::Frame) -> bool {
        V::size(frame).is_some()
    }

    fn read(&mut self, frame: &V::Frame) -> Result<Option<Pose>, ModelError> {
        self.searched = false;
        let r = V::pooled(|| self.find(frame));
        if !matches!(r, Ok(Some(_))) {
            self.forget();
        }
        r
    }

    fn searched(&self) -> bool {
        self.searched
    }

    fn reset(&mut self) {
        self.forget();
    }
}

/// How far two boxes' middles or sizes are apart, as a share of the first's
/// width.
fn apart(a: FaceBox, b: FaceBox) -> f32 {
    let of = |b: FaceBox| [b.x + b.width / 2.0, b.y + b.height / 2.0, b.width, b.height];
    let most = of(a)
        .iter()
        .zip(of(b))
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    most / a.width.max(1.0)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::camera::{CameraError, Wake};
    use crate::pose::Angles;
    use crate::testing::regions;

    const SMALL: (usize, usize) = (640, 480);

    /// A picture: its size, and the head in it.
    #[derive(Clone, Copy)]
    struct Shot {
        size: Option<(usize, usize)>,
        head: Option<Pose>,
    }

    fn turned(yaw: f64, x: f64) -> Shot {
        let angles = Angles {
            yaw,
            ..Angles::default()
        };
        Shot {
            size: Some(SMALL),
            head: Some(Pose::new(angles, [x, 0.0, 600.0])),
        }
    }

    #[derive(Debug, PartialEq)]
    enum Asked {
        Search,
        Found,
        Box,
    }

    /// Finds what is in the picture, and keeps what it was asked.
    #[derive(Default)]
    struct Fake {
        asked: RefCell<Vec<Asked>>,
        search_fails: Cell<bool>,
        points_fail: Cell<bool>,
        /// The regions are laid out in another way.
        unknown: Cell<bool>,
    }

    impl Vision for Fake {
        type Frame = Shot;
        type Look = Shot;
        type Found = ();

        fn size(frame: &Shot) -> Option<(usize, usize)> {
            frame.size
        }

        fn look(&self, frame: &Shot) -> Result<Shot, ModelError> {
            Ok(*frame)
        }

        fn search(&self, look: &Shot) -> Result<Option<(FaceBox, ())>, ModelError> {
            self.asked.borrow_mut().push(Asked::Search);
            if self.search_fails.get() {
                return Err(ModelError("the search".into()));
            }
            Ok(seen(look).map(|p| {
                let (x, y) = bounds(&p.all);
                let face = FaceBox {
                    x: x.0,
                    y: y.0,
                    width: x.1 - x.0,
                    height: y.1 - y.0,
                };
                (face, ())
            }))
        }

        fn points(&self, look: &Shot, at: At<'_, ()>) -> Result<Option<Points>, ModelError> {
            let found = seen(look);
            self.asked.borrow_mut().push(match at {
                At::Found(()) => Asked::Found,
                At::Box(b) => {
                    // Round the face as it was one frame ago.
                    if let Some(p) = &found {
                        let (x, y) = bounds(&p.all);
                        let near = [x.0 - b.x, y.0 - b.y, x.1 - x.0 - b.width];
                        assert!(near.iter().all(|d| d.abs() < 150.0), "{near:?}");
                    }
                    Asked::Box
                }
            });
            if self.points_fail.get() {
                return Err(ModelError("the points".into()));
            }
            Ok(found.map(|mut p| {
                if self.unknown.get() {
                    p.regions.crest.pop();
                }
                p
            }))
        }
    }

    fn seen(shot: &Shot) -> Option<Points> {
        let (w, h) = shot.size?;
        let camera = pose::Camera::from_height(w as f64, h as f64, HFOV_DEG);
        let r = regions(&shot.head?, &camera);
        let all = [
            &r.eyes[0], &r.eyes[1], &r.crest, &r.nose, &r.lips, &r.contour,
        ];
        Some(Points {
            all: all.into_iter().flatten().copied().collect(),
            regions: r.clone(),
        })
    }

    fn bounds(all: &[P]) -> ((f32, f32), (f32, f32)) {
        let of = |k: usize| {
            all.iter()
                .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[k]), b.max(p[k])))
        };
        (of(0), of(1))
    }

    /// The camera these frames would come from.
    struct Eye;

    impl Camera for Eye {
        type Frame<'a> = Shot;

        fn read(&mut self, _: Duration, _: &mut dyn FnMut(&Shot)) -> Result<bool, CameraError> {
            Ok(false)
        }

        fn waker(&self) -> Arc<dyn Wake> {
            Arc::new(crate::camera::Mailbox::<()>::default())
        }
    }

    type Reader = ByVision<Fake>;

    fn read(r: &mut Reader, shot: Shot) -> Result<Option<Pose>, ModelError> {
        HeadReader::<Eye>::read(r, &shot)
    }

    fn searched(r: &Reader) -> bool {
        HeadReader::<Eye>::searched(r)
    }

    /// What was asked of Vision since the last look.
    fn asked(r: &Reader) -> Vec<Asked> {
        r.vision.asked.take()
    }

    #[test]
    fn the_whole_frame_is_searched_on_every_tenth() {
        let mut r = Reader::new(Fake::default());
        let mut searches = Vec::new();
        for i in 0..25 {
            let pose = read(&mut r, turned(10.0, 0.0)).unwrap().unwrap();
            assert!((pose.angles().yaw - 10.0).abs() < 0.1);
            if searched(&r) {
                searches.push(i);
            }
        }
        assert_eq!(searches, [0, 10, 20]);
        // A head that keeps still is given back as it was found.
        let asked = asked(&r);
        assert_eq!(asked.iter().filter(|a| **a == Asked::Search).count(), 3);
        assert_eq!(asked.iter().filter(|a| **a == Asked::Found).count(), 25);
    }

    #[test]
    fn a_head_that_moves_is_followed_by_its_points() {
        let mut r = Reader::new(Fake::default());
        read(&mut r, turned(0.0, 0.0)).unwrap();
        // 60 mm aside, of a face 140 mm wide. This frame still looks where
        // the last one had the face; the next has the new place.
        read(&mut r, turned(0.0, 60.0)).unwrap();
        assert_eq!(asked(&r), [Asked::Search, Asked::Found, Asked::Found]);
        let pose = read(&mut r, turned(0.0, 60.0)).unwrap().unwrap();
        assert_eq!(asked(&r), [Asked::Box]);
        assert!((pose.position[0] - 60.0).abs() < 1.0);
        // Back where it was found.
        read(&mut r, turned(0.0, 0.0)).unwrap();
        read(&mut r, turned(0.0, 0.0)).unwrap();
        assert_eq!(asked(&r), [Asked::Box, Asked::Found]);
    }

    #[test]
    fn a_lost_face_is_searched_for_at_once() {
        let mut r = Reader::new(Fake::default());
        let empty = Shot {
            size: Some(SMALL),
            head: None,
        };
        read(&mut r, turned(0.0, 0.0)).unwrap();
        assert_eq!(read(&mut r, empty), Ok(None));
        assert!(!searched(&r));
        for _ in 0..2 {
            assert_eq!(read(&mut r, empty), Ok(None));
            assert!(searched(&r));
        }
        assert!(read(&mut r, turned(0.0, 0.0)).unwrap().is_some());
        assert!(searched(&r));
        // Forgotten too when the thread says so.
        HeadReader::<Eye>::reset(&mut r);
        read(&mut r, turned(0.0, 0.0)).unwrap();
        assert!(searched(&r));
        // And when its points give no pose.
        r.vision.unknown.set(true);
        assert_eq!(read(&mut r, turned(0.0, 0.0)), Ok(None));
        r.vision.unknown.set(false);
        read(&mut r, turned(0.0, 0.0)).unwrap();
        assert!(searched(&r));
    }

    #[test]
    fn a_face_leaving_the_frame_is_searched_for() {
        let mut r = Reader::new(Fake::default());
        read(&mut r, turned(0.0, 0.0)).unwrap();
        // Past the right edge, at 346 mm.
        read(&mut r, turned(0.0, 400.0)).unwrap();
        assert!(!searched(&r));
        read(&mut r, turned(0.0, 400.0)).unwrap();
        assert!(searched(&r));
    }

    #[test]
    fn another_size_gives_the_same_head() {
        // Chrome joins at 1280x720, where the StreamCam has the sides too.
        let mut r = Reader::new(Fake::default());
        let wide = |s: Shot| Shot {
            size: Some((1280, 720)),
            ..s
        };
        let small = turned(-20.0, 50.0);
        for shot in [small, wide(small), small] {
            let pose = read(&mut r, shot).unwrap().unwrap();
            assert!(searched(&r), "the old box is in other pixels");
            assert!((pose.angles().yaw + 20.0).abs() < 0.1);
            for (got, want) in pose.position.iter().zip([50.0, 0.0, 600.0]) {
                assert!((got - want).abs() < 1.0, "{:?}", pose.position);
            }
        }
    }

    #[test]
    fn an_error_is_passed_on_and_forgets_the_face() {
        let mut r = Reader::new(Fake::default());
        r.vision.search_fails.set(true);
        let e = read(&mut r, turned(0.0, 0.0));
        assert_eq!(e, Err(ModelError("the search".into())));
        assert!(searched(&r), "a search that fails is a search");
        r.vision.search_fails.set(false);
        read(&mut r, turned(0.0, 0.0)).unwrap();
        r.vision.points_fail.set(true);
        let e = read(&mut r, turned(0.0, 0.0));
        assert_eq!(e, Err(ModelError("the points".into())));
        assert!(!searched(&r));
        r.vision.points_fail.set(false);
        read(&mut r, turned(0.0, 0.0)).unwrap();
        assert!(searched(&r));
    }

    #[test]
    fn a_frame_without_a_picture_isnt_usable() {
        let r = Reader::new(Fake::default());
        let usable = |s: Shot| HeadReader::<Eye>::usable(&r, &s);
        assert!(usable(turned(0.0, 0.0)));
        assert!(!usable(Shot {
            size: None,
            ..turned(0.0, 0.0)
        }));
        assert_eq!(<Reader as HeadReader<Eye>>::FACE_POINTS, FacePoints::Vision);
    }
}
