// SPDX-License-Identifier: GPL-3.0-or-later
//! The head's angles through Apple's Vision, two ways from the same frame:
//! the angles its face detector gives, and Hootkey's own pose from the points
//! its landmark request finds. Both requests are made once and used again: a
//! new one each frame cost another project a fifth of its time.

use hootkey_gaze::{Angles, Camera, FaceBox, FaceShape, HeadPose, Pose};
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_ml::MLComputeDeviceProtocol;
use objc2_core_video::{CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber};
use objc2_vision::{
    VNDetectFaceLandmarksRequest, VNDetectFaceRectanglesRequest, VNFaceLandmarkRegion2D,
    VNFaceObservation, VNFaceObservationAccepting, VNImageRequestHandler, VNRequest,
    VNRequestFaceLandmarksConstellation, VNSequenceRequestHandler,
};

use crate::cost::{self, Cost};
use crate::points::{self, P, Picked, Regions, Relation};

/// The camera's assumed field of view across, degrees: Hootkey's, so that the
/// numbers compare. The StreamCam isn't calibrated either.
pub const HFOV_DEG: f64 = 60.0;

/// The revisions asked for by number, so a later macOS gives the same.
const REVISION: usize = 3;

/// The largest face in a frame.
#[derive(Clone, Debug)]
pub struct Face {
    /// x, y, width and height in the frame's pixels, y down.
    pub at: [f64; 4],
    pub score: f64,
    /// Vision's yaw, pitch and roll as it gives them, but in degrees.
    pub raw: [Option<f64>; 3],
}

impl Face {
    /// Vision's angles with our signs ([`Angles`]). Its pitch is positive
    /// with the head down and its roll counterclockwise: both turn round.
    /// Its yaw is "counterclockwise" too, which seen from above is the nose
    /// to the image's right, as ours; `live` checks that against our pose.
    pub fn angles(&self) -> Option<Angles> {
        let [yaw, pitch, roll] = self.raw;
        Some(Angles {
            yaw: yaw?,
            pitch: -pitch?,
            roll: -roll.unwrap_or(0.0),
        })
    }
}

/// The points found on a face, and the pose they give.
#[derive(Clone, Debug)]
pub struct Points {
    /// All of Vision's points, in the frame's pixels, y down.
    pub all: Vec<P>,
    pub regions: Regions,
    pub picked: Option<Picked>,
    pub pose: Option<Pose>,
}

/// What one frame gave.
#[derive(Clone, Debug, Default)]
pub struct Read {
    pub faces: usize,
    /// The box came from the last points, with no search.
    pub followed: bool,
    pub face: Option<Face>,
    pub points: Option<Points>,
    pub rects: Cost,
    pub marks: Cost,
    pub pnp: Cost,
}

/// How Vision is run. The default is the plain way.
#[derive(Clone, Copy, Debug)]
pub struct Way {
    /// The processor both requests are given, by a part of its class's name;
    /// None leaves it to Vision.
    pub on: Option<&'static str>,
    /// Vision's own hint to use less.
    pub background: bool,
    /// One handler for all frames, not a new one for each.
    pub kept: bool,
    /// Between searches of the whole frame, only round the last face.
    pub around: bool,
    /// The whole frame is searched on one frame in this many. In between,
    /// unless `around`, the box follows the last points.
    pub every: u32,
    /// The landmark request finds the face itself.
    pub alone: bool,
    /// No landmark request: only the face and Vision's own angles.
    pub search_only: bool,
    /// What the landmark request is given on a followed frame.
    pub give: Give,
    /// The search's revision. The second has no pitch.
    pub revision: usize,
}

/// A followed face, for the landmark request. Vision lines up a box that
/// isn't its own detector's again first, at about 1.6 ms of a core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Give {
    /// The box the last points give.
    Box,
    /// The same, said to be the newest detector's, with the last angles.
    AsFound,
    /// What the last search found, while the last points put the face within
    /// [`STILL`] of it; else the box they give.
    Found,
    /// As `Found`, but what the last landmark request gave back. Cheaper
    /// still, but the points then no longer follow the head's pitch.
    Result,
}

/// How far a followed box may be from the one found, as a share of its
/// width, for the found one to be used again.
const STILL: f64 = 0.1;

impl Way {
    pub const PLAIN: Self = Self {
        on: None,
        background: false,
        kept: false,
        around: false,
        every: 1,
        alone: false,
        search_only: false,
        give: Give::Box,
        revision: REVISION,
    };
    /// Vision's own angles and nothing more, which need a search each time.
    pub const SEARCH: Self = Self {
        search_only: true,
        ..Self::PLAIN
    };
    /// Follows the face, and gives Vision its own last find while the head is
    /// still: the cheapest whose angles keep following the head.
    pub const FOUND: Self = Self {
        every: 10,
        give: Give::Found,
        ..Self::PLAIN
    };
    /// Follows the face, and searches with the second revision. Every box is
    /// lined up again, which costs more and read the drawn heads best.
    pub const SECOND: Self = Self {
        every: 10,
        revision: 2,
        ..Self::PLAIN
    };
}

impl Default for Way {
    fn default() -> Self {
        Self::PLAIN
    }
}

/// The last frame's face.
struct Last {
    at: [f64; 4],
    /// What Vision found or gave back, and its box.
    seen: Retained<VNFaceObservation>,
    seen_at: [f64; 4],
    relation: Option<Relation>,
    all: Vec<P>,
    /// Vision's angles when it last searched.
    raw: [Option<f64>; 3],
    /// Frames since the whole frame was searched, that one included.
    since: u32,
}

pub struct Reader {
    way: Way,
    rects: Retained<VNDetectFaceRectanglesRequest>,
    marks: Retained<VNDetectFaceLandmarksRequest>,
    kept: Option<Retained<VNSequenceRequestHandler>>,
    last: Option<Last>,
    /// For frames of this size.
    pose: Option<((usize, usize), HeadPose)>,
    hz: f64,
}

/// A face a search found, and its box for the next request.
type Found = (Face, Retained<VNFaceObservation>);

/// What runs the requests on a frame.
enum Handler<'a> {
    New(Retained<VNImageRequestHandler>),
    Kept(Retained<VNSequenceRequestHandler>, &'a CVPixelBuffer),
}

impl Handler<'_> {
    fn run(&self, request: &VNRequest) -> Result<(), String> {
        let requests = NSArray::from_slice(&[request]);
        match self {
            Self::New(h) => h.performRequests_error(&requests),
            // SAFETY: nothing writes to the frame meanwhile.
            Self::Kept(h, buf) => unsafe {
                h.performRequests_onCVPixelBuffer_error(&requests, buf)
            },
        }
        .map_err(|e| describe(&e))
    }
}

fn describe(e: &NSError) -> String {
    format!("{} ({} {})", e.localizedDescription(), e.domain(), e.code())
}

fn degrees(n: Option<Retained<NSNumber>>) -> Option<f64> {
    n.map(|n| n.as_f64().to_degrees()).filter(|v| v.is_finite())
}

/// The processors a request can run on, by stage: their classes' names.
pub fn devices(request: &VNRequest) -> Result<Vec<(String, Vec<String>)>, String> {
    // SAFETY: plain getters, from macOS 14.
    let all = unsafe { request.supportedComputeStageDevicesAndReturnError() }
        .map_err(|e| describe(&e))?;
    let (stages, lists) = all.to_vecs();
    let name = |d: &ProtocolObject<dyn MLComputeDeviceProtocol>| {
        // SAFETY: every object is an `AnyObject`.
        let o = unsafe { &*(&raw const *d).cast::<AnyObject>() };
        o.class().name().to_string_lossy().into_owned()
    };
    Ok(stages
        .iter()
        .zip(&lists)
        .map(|(s, l)| (s.to_string(), l.iter().map(|d| name(&d)).collect()))
        .collect())
}

/// Gives every stage of a request the processor whose class's name has `on`
/// in it.
fn put_on(request: &VNRequest, on: &str) -> Result<(), String> {
    // SAFETY: as in `devices`; each stage is given a device it supports.
    unsafe {
        let all = request
            .supportedComputeStageDevicesAndReturnError()
            .map_err(|e| describe(&e))?;
        for ((_, names), (stage, list)) in devices(request)?.iter().zip({
            let (s, l) = all.to_vecs();
            s.into_iter().zip(l)
        }) {
            let i = names
                .iter()
                .position(|n| n.contains(on))
                .ok_or_else(|| format!("{stage} can't run on {on}, only on {names:?}"))?;
            request.setComputeDevice_forComputeStage(Some(&list.objectAtIndex(i)), &stage);
        }
    }
    Ok(())
}

impl Reader {
    pub fn new(hz: f64, way: Way) -> Result<Self, String> {
        // SAFETY: both revisions are in macOS 12, below our minimum, and the
        // third one of the landmarks has this constellation.
        let (rects, marks) = unsafe {
            let rects = VNDetectFaceRectanglesRequest::new();
            rects.setRevision(way.revision);
            let marks = VNDetectFaceLandmarksRequest::new();
            marks.setRevision(REVISION);
            marks.setConstellation(VNRequestFaceLandmarksConstellation::Constellation76Points);
            rects.setPreferBackgroundProcessing(way.background);
            marks.setPreferBackgroundProcessing(way.background);
            (rects, marks)
        };
        if let Some(on) = way.on {
            put_on(&rects, on)?;
            put_on(&marks, on)?;
        }
        Ok(Self {
            way,
            rects,
            marks,
            // SAFETY: a plain initializer.
            kept: way.kept.then(|| unsafe { VNSequenceRequestHandler::new() }),
            last: None,
            pose: None,
            hz,
        })
    }

    /// The two requests, for a look at what they can run on.
    pub fn requests(&self) -> [(&'static str, &VNRequest); 2] {
        [("faces", &self.rects), ("points", &self.marks)]
    }

    fn handler<'a>(&self, buf: &'a CVPixelBuffer) -> Handler<'a> {
        match &self.kept {
            Some(k) => Handler::Kept(k.clone(), buf),
            // SAFETY: an empty dictionary has no values of a wrong type, and
            // nothing writes to the frame while this holds it.
            None => Handler::New(unsafe {
                VNImageRequestHandler::initWithCVPixelBuffer_options(
                    VNImageRequestHandler::alloc(),
                    buf,
                    &NSDictionary::new(),
                )
            }),
        }
    }

    /// Finds the largest face and its angles, then its points and our pose
    /// from them.
    pub fn read(&mut self, buf: &CVPixelBuffer) -> Result<Read, String> {
        let r = autoreleasepool(|_| self.read_in_pool(buf));
        // A face that was lost, or has no pose, is searched for again.
        if !matches!(
            &r,
            Ok(Read {
                points: Some(Points { pose: Some(_), .. }),
                ..
            })
        ) {
            self.last = None;
            if let Some((_, pose)) = &mut self.pose {
                pose.reset();
            }
        }
        r
    }

    fn read_in_pool(&mut self, buf: &CVPixelBuffer) -> Result<Read, String> {
        let handler = self.handler(buf);
        let size = (CVPixelBufferGetWidth(buf), CVPixelBufferGetHeight(buf));
        let mut out = Read::default();
        if self.way.alone {
            self.points(&handler, None, size, &mut out)?;
            return Ok(out);
        }
        let due = self.last.as_ref().is_none_or(|l| l.since >= self.way.every);
        let followed = self
            .last
            .as_ref()
            .filter(|_| !due && !self.way.around)
            .and_then(|l| Some(l.relation?.boxed(&l.all)))
            .filter(|b| mostly_inside(*b, size));
        let mut whole = false;
        let seen = if let Some(at) = followed {
            out.followed = true;
            out.faces = 1;
            out.face = Some(Face {
                at,
                score: 1.0,
                raw: [None; 3],
            });
            Some(self.given(at, size))
        } else {
            let round = self
                .last
                .as_ref()
                .filter(|_| !due && self.way.around)
                .map(|l| l.at);
            whole = round.is_none();
            let (found, rects) = cost::of(self.hz, || self.largest(&handler, round, size));
            out.rects = rects;
            let (faces, found) = found?;
            out.faces = faces;
            found.map(|(face, seen)| {
                out.face = Some(face);
                seen
            })
        };
        let Some(seen) = seen else { return Ok(out) };
        if self.way.search_only {
            return Ok(out);
        }
        let back = self.points(&handler, Some(&seen), size, &mut out)?;
        if let (Some(face), Some(points)) = (&out.face, &out.points) {
            let (since, relation) = match &self.last {
                Some(l) if !whole => (l.since + 1, l.relation.filter(|_| out.followed)),
                _ => (1, None),
            };
            let (seen, seen_at) = match (&self.last, back) {
                (_, Some(back)) if self.way.give == Give::Result => {
                    let at = self::face(&back, WHOLE, size).at;
                    (back, at)
                }
                (Some(l), _) if out.followed => (l.seen.clone(), l.seen_at),
                _ => (seen, face.at),
            };
            self.last = Some(Last {
                at: face.at,
                seen,
                seen_at,
                relation: relation.or_else(|| Some(Relation::of(face.at, &points.all))),
                all: points.all.clone(),
                raw: match &self.last {
                    Some(l) if out.followed => l.raw,
                    _ => face.raw,
                },
                since,
            });
        }
        Ok(out)
    }

    /// The points Vision puts in a box on a frame, whether or not it finds a
    /// face there: for a look at its regions with no one at the camera.
    pub fn points_in(&mut self, buf: &CVPixelBuffer, at: [f64; 4]) -> Result<Read, String> {
        autoreleasepool(|_| {
            let size = (CVPixelBufferGetWidth(buf), CVPixelBufferGetHeight(buf));
            let mut out = Read {
                face: Some(Face {
                    at,
                    score: 1.0,
                    raw: [None; 3],
                }),
                ..Read::default()
            };
            self.points(&self.handler(buf), Some(&boxed(at, size)), size, &mut out)?;
            Ok(out)
        })
    }

    /// A box of ours for the landmark request.
    fn given(&self, at: [f64; 4], size: (usize, usize)) -> Retained<VNFaceObservation> {
        match (self.way.give, &self.last) {
            (Give::AsFound, _) => {}
            (Give::Found | Give::Result, Some(l)) if apart(at, l.seen_at) < STILL => {
                return l.seen.clone();
            }
            _ => return boxed(at, size),
        }
        let of = |v: f64| NSNumber::new_f64(v.to_radians());
        let [yaw, pitch, roll] = self
            .last
            .as_ref()
            .map_or([0.0; 3], |l| l.raw.map(|v| v.unwrap_or(0.0)));
        // SAFETY: a box within the frame, and angles in radians.
        unsafe {
            VNFaceObservation::faceObservationWithRequestRevision_boundingBox_roll_yaw_pitch(
                REVISION,
                part_of(at, size),
                Some(&of(roll)),
                Some(&of(yaw)),
                Some(&of(pitch)),
            )
        }
    }

    /// How many faces there are, and the largest, in the whole frame or
    /// `round` a box in it.
    fn largest(
        &self,
        handler: &Handler<'_>,
        round: Option<[f64; 4]>,
        size: (usize, usize),
    ) -> Result<(usize, Option<Found>), String> {
        let part = round.map_or(WHOLE, |at| round_it(at, size));
        // SAFETY: the part is within the frame.
        unsafe { self.rects.setRegionOfInterest(part) };
        handler
            .run(&self.rects)
            .map_err(|e| format!("finding faces: {e}"))?;
        // SAFETY: plain getters on this request's own results.
        let all = unsafe { self.rects.results() }.unwrap_or_default();
        Ok((
            all.len(),
            biggest(&all).map(|o| {
                if round.is_none() {
                    return (face(&o, WHOLE, size), o);
                }
                let f = face(&o, part, size);
                let at = boxed(f.at, size);
                (f, at)
            }),
        ))
    }

    /// The points in a given box, or of the largest face the request finds.
    fn points(
        &mut self,
        handler: &Handler<'_>,
        seen: Option<&VNFaceObservation>,
        size: (usize, usize),
        out: &mut Read,
    ) -> Result<Option<Retained<VNFaceObservation>>, String> {
        let (found, marks) = cost::of(self.hz, || {
            let given = seen.map(|s| NSArray::from_slice(&[s]));
            // SAFETY: the box is one Vision made, or one within the frame.
            unsafe { self.marks.setInputFaceObservations(given.as_deref()) };
            let done = handler.run(&self.marks);
            // SAFETY: lets the face go before the next frame.
            unsafe { self.marks.setInputFaceObservations(None) };
            done.map_err(|e| format!("finding points: {e}"))?;
            // SAFETY: plain getters on this request's own results.
            let all = unsafe { self.marks.results() }.unwrap_or_default();
            let Some(o) = biggest(&all) else {
                return Ok::<_, String>(None);
            };
            Ok(regions(&o, size).map(|r| (all.len(), face(&o, WHOLE, size), r, o)))
        });
        out.marks = marks;
        let Some((n, own, (all, regions), back)) = found? else {
            return Ok(None);
        };
        match &mut out.face {
            Some(_) => {}
            None => {
                out.faces = n;
                out.face = Some(own);
            }
        }
        let at = out.face.as_ref().map_or([0.0; 4], |f| f.at);
        let (solved, pnp) = cost::of(self.hz, || {
            let picked = points::pick(&regions);
            let pose = picked.and_then(|p| self.solve(&p, at, size));
            (picked, pose)
        });
        out.pnp = pnp;
        out.points = Some(Points {
            all,
            regions,
            picked: solved.0,
            pose: solved.1,
        });
        Ok(Some(back))
    }

    /// Hootkey's own steps: the plausibility check and the pose.
    fn solve(&mut self, p: &Picked, at: [f64; 4], size: (usize, usize)) -> Option<Pose> {
        if self.pose.as_ref().is_none_or(|(s, _)| *s != size) {
            let camera = Camera::from_hfov(size.0 as f64, size.1 as f64, HFOV_DEG);
            self.pose = Some((size, HeadPose::new(FaceShape::GENERIC, camera)));
        }
        let [x, y, width, height] = at.map(|v| v as f32);
        let (_, pose) = self.pose.as_mut()?;
        pose.solve(
            &p.landmarks(),
            FaceBox {
                x,
                y,
                width,
                height,
            },
        )
    }
}

const WHOLE: CGRect = CGRect {
    origin: CGPoint { x: 0.0, y: 0.0 },
    size: CGSize {
        width: 1.0,
        height: 1.0,
    },
};

/// How far two boxes' middles or sizes are apart, as a share of the width.
fn apart(a: [f64; 4], b: [f64; 4]) -> f64 {
    let middle = |b: [f64; 4]| [b[0] + b[2] / 2.0, b[1] + b[3] / 2.0, b[2], b[3]];
    let (a, b) = (middle(a), middle(b));
    let most = a
        .iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    most / a[2].max(1.0)
}

/// Windows' rule for following a box on.
fn mostly_inside([x, y, w, h]: [f64; 4], size: (usize, usize)) -> bool {
    w > 16.0
        && x > -0.25 * w
        && y > -0.25 * h
        && x + 0.75 * w < size.0 as f64
        && y + 0.75 * h < size.1 as f64
}

fn biggest(all: &NSArray<VNFaceObservation>) -> Option<Retained<VNFaceObservation>> {
    let area = |o: &Retained<VNFaceObservation>| {
        // SAFETY: a plain getter.
        let s = unsafe { o.boundingBox() }.size;
        s.width * s.height
    };
    all.iter().max_by(|a, b| area(a).total_cmp(&area(b)))
}

/// The part of the frame twice as wide and high as a box, as shares of the
/// frame from its lower left corner.
fn round_it([x, y, w, h]: [f64; 4], (fw, fh): (usize, usize)) -> CGRect {
    let (fw, fh) = (fw as f64, fh as f64);
    let (l, r) = ((x - w / 2.0).max(0.0), (x + 1.5 * w).min(fw));
    let (t, b) = ((y - h / 2.0).max(0.0), (y + 1.5 * h).min(fh));
    if r - l < 1.0 || b - t < 1.0 {
        return WHOLE;
    }
    CGRect {
        origin: CGPoint {
            x: l / fw,
            y: 1.0 - b / fh,
        },
        size: CGSize {
            width: (r - l) / fw,
            height: (b - t) / fh,
        },
    }
}

/// A face whose box is relative to `part` of the frame.
fn face(o: &VNFaceObservation, part: CGRect, (w, h): (usize, usize)) -> Face {
    // SAFETY: plain getters. The box is a share of the part, from its lower
    // left corner.
    unsafe {
        let b = o.boundingBox();
        let (w, h) = (w as f64, h as f64);
        let (pw, ph) = (part.size.width, part.size.height);
        let (x, y) = (
            part.origin.x + b.origin.x * pw,
            part.origin.y + b.origin.y * ph,
        );
        let (bw, bh) = (b.size.width * pw, b.size.height * ph);
        Face {
            at: [x * w, (1.0 - y - bh) * h, bw * w, bh * h],
            score: f64::from(o.confidence()),
            raw: [degrees(o.yaw()), degrees(o.pitch()), degrees(o.roll())],
        }
    }
}

fn regions(o: &VNFaceObservation, (w, h): (usize, usize)) -> Option<(Vec<P>, Regions)> {
    let size = CGSize {
        width: w as f64,
        height: h as f64,
    };
    let of = |r: Option<Retained<VNFaceLandmarkRegion2D>>| {
        let Some(r) = r else { return Vec::new() };
        // SAFETY: the region owns `pointCount` points, and outlives this.
        let points = unsafe {
            match r.pointCount() {
                0 => return Vec::new(),
                n => std::slice::from_raw_parts(r.pointsInImageOfSize(size).as_ptr(), n),
            }
        };
        // From the lower left corner to the upper left.
        points.iter().map(|p| [p.x, h as f64 - p.y]).collect()
    };
    // SAFETY: plain getters.
    unsafe {
        let l = o.landmarks()?;
        Some((
            of(l.allPoints()),
            Regions {
                eyes: [of(l.leftEye()), of(l.rightEye())],
                crest: of(l.noseCrest()),
                nose: of(l.nose()),
                lips: of(l.outerLips()),
                contour: of(l.faceContour()),
            },
        ))
    }
}

/// A box in a frame's pixels, for a request.
fn boxed(at: [f64; 4], size: (usize, usize)) -> Retained<VNFaceObservation> {
    // SAFETY: a box within the frame.
    unsafe { VNFaceObservation::observationWithBoundingBox(part_of(at, size)) }
}

/// A box in a frame's pixels as Vision has it, cut to the frame.
fn part_of([x, y, w, h]: [f64; 4], (fw, fh): (usize, usize)) -> CGRect {
    let (fw, fh) = (fw as f64, fh as f64);
    let (l, r) = (x.clamp(0.0, fw), (x + w).clamp(0.0, fw));
    let (t, b) = (y.clamp(0.0, fh), (y + h).clamp(0.0, fh));
    CGRect {
        origin: CGPoint {
            x: l / fw,
            y: 1.0 - b / fh,
        },
        size: CGSize {
            width: (r - l) / fw,
            height: (b - t) / fh,
        },
    }
}
