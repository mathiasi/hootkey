// SPDX-License-Identifier: GPL-3.0-or-later
//! Apple's two requests on a frame: where the faces are, and the points of
//! one. Both are made once and used again.

#![allow(unsafe_code, reason = "Vision's calls")]

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
use objc2_foundation::{NSArray, NSDictionary, NSError};
use objc2_vision::{
    VNDetectFaceLandmarksRequest, VNDetectFaceRectanglesRequest, VNFaceLandmarkRegion2D,
    VNFaceObservation, VNFaceObservationAccepting, VNImageRequestHandler, VNRequest,
    VNRequestFaceLandmarksConstellation,
};

use super::camera::Sample;
use crate::face::FaceBox;
use crate::points::{P, Regions};
use crate::source::ModelError;
use crate::vision::{At, Points, Vision};

/// Both requests' revision, asked for by number so that a later macOS gives
/// the same points: which is which was read from this one (`points.rs`).
const REVISION: usize = 3;

#[derive(Debug)]
pub struct AppleVision {
    faces: Retained<VNDetectFaceRectanglesRequest>,
    points: Retained<VNDetectFaceLandmarksRequest>,
}

impl AppleVision {
    pub fn new() -> Self {
        // SAFETY: both revisions are in macOS 12, below our minimum, and the
        // points' third one has this constellation.
        unsafe {
            let faces = VNDetectFaceRectanglesRequest::new();
            faces.setRevision(REVISION);
            let points = VNDetectFaceLandmarksRequest::new();
            points.setRevision(REVISION);
            points.setConstellation(VNRequestFaceLandmarksConstellation::Constellation76Points);
            Self { faces, points }
        }
    }
}

/// A frame that the requests run on.
#[derive(Debug)]
pub struct Look {
    handler: Retained<VNImageRequestHandler>,
    size: (usize, usize),
}

impl Look {
    fn run(&self, request: &VNRequest, what: &str) -> Result<(), ModelError> {
        self.handler
            .performRequests_error(&NSArray::from_slice(&[request]))
            .map_err(|e| ModelError(format!("{what}: {}", describe(&e))))
    }
}

fn describe(e: &NSError) -> String {
    format!("{} ({} {})", e.localizedDescription(), e.domain(), e.code())
}

impl Vision for AppleVision {
    type Frame = Sample;
    type Look = Look;
    type Found = Retained<VNFaceObservation>;

    fn size(frame: &Sample) -> Option<(usize, usize)> {
        let picture = frame.picture()?;
        let size = (
            CVPixelBufferGetWidth(&picture),
            CVPixelBufferGetHeight(&picture),
        );
        (size.0 > 0 && size.1 > 0).then_some(size)
    }

    fn look(&self, frame: &Sample) -> Result<Look, ModelError> {
        let (Some(picture), Some(size)) = (frame.picture(), Self::size(frame)) else {
            return Err(ModelError("the frame has no picture".into()));
        };
        // SAFETY: an empty dictionary has no values of a wrong type, and
        // nothing writes to the picture while the handler holds it.
        let handler = unsafe {
            VNImageRequestHandler::initWithCVPixelBuffer_options(
                VNImageRequestHandler::alloc(),
                &picture,
                &NSDictionary::new(),
            )
        };
        Ok(Look { handler, size })
    }

    fn search(&self, look: &Look) -> Result<Option<(FaceBox, Self::Found)>, ModelError> {
        look.run(&self.faces, "finding faces")?;
        // SAFETY: a getter on this request's own results.
        let all = unsafe { self.faces.results() }.unwrap_or_default();
        Ok(largest(&all).map(|o| {
            // SAFETY: a plain getter.
            let at = unsafe { o.boundingBox() };
            (face_box(at, look.size), o)
        }))
    }

    fn points(&self, look: &Look, at: At<'_, Self::Found>) -> Result<Option<Points>, ModelError> {
        let ours;
        let face: &VNFaceObservation = match at {
            At::Found(o) => o,
            At::Box(b) => {
                // SAFETY: a box within the frame.
                ours = unsafe {
                    VNFaceObservation::observationWithBoundingBox(share_of(b, look.size))
                };
                &ours
            }
        };
        // SAFETY: the face is one that Vision made.
        unsafe {
            self.points
                .setInputFaceObservations(Some(&NSArray::from_slice(&[face])));
        }
        let ran = look.run(&self.points, "finding a face's points");
        // SAFETY: lets go of the face.
        unsafe { self.points.setInputFaceObservations(None) };
        ran?;
        // SAFETY: a getter on this request's own results.
        let all = unsafe { self.points.results() }.unwrap_or_default();
        Ok(largest(&all).and_then(|o| points(&o, look.size)))
    }

    fn pooled<T>(f: impl FnOnce() -> T) -> T {
        autoreleasepool(|_| f())
    }
}

fn largest(all: &NSArray<VNFaceObservation>) -> Option<Retained<VNFaceObservation>> {
    let area = |o: &Retained<VNFaceObservation>| {
        // SAFETY: a plain getter.
        let s = unsafe { o.boundingBox() }.size;
        s.width * s.height
    };
    all.iter().max_by(|a, b| area(a).total_cmp(&area(b)))
}

/// Vision's box in the frame's pixels, y down. Its own is in shares of the
/// frame, from the lower left corner.
fn face_box(at: CGRect, (w, h): (usize, usize)) -> FaceBox {
    let (w, h) = (w as f64, h as f64);
    FaceBox {
        x: (at.origin.x * w) as f32,
        y: ((1.0 - at.origin.y - at.size.height) * h) as f32,
        width: (at.size.width * w) as f32,
        height: (at.size.height * h) as f32,
    }
}

/// The other way, cut to the frame.
fn share_of(b: FaceBox, (w, h): (usize, usize)) -> CGRect {
    let share = |from: f32, length: f32, of: usize| {
        let (from, of) = (f64::from(from), of as f64);
        let to = (from + f64::from(length)).clamp(0.0, of) / of;
        (from.clamp(0.0, of) / of, to)
    };
    let (left, right) = share(b.x, b.width, w);
    let (top, bottom) = share(b.y, b.height, h);
    CGRect {
        origin: CGPoint {
            x: left,
            y: 1.0 - bottom,
        },
        size: CGSize {
            width: right - left,
            height: bottom - top,
        },
    }
}

/// The face's points, in the frame's pixels.
fn points(o: &VNFaceObservation, (w, h): (usize, usize)) -> Option<Points> {
    let size = CGSize {
        width: w as f64,
        height: h as f64,
    };
    let of = |r: Option<Retained<VNFaceLandmarkRegion2D>>| -> Vec<P> {
        let Some(r) = r else { return Vec::new() };
        // SAFETY: the region owns `pointCount` points, and outlives the copy.
        let points = unsafe {
            match r.pointCount() {
                0 => return Vec::new(),
                n => std::slice::from_raw_parts(r.pointsInImageOfSize(size).as_ptr(), n),
            }
        };
        points
            .iter()
            .map(|p| [p.x as f32, (size.height - p.y) as f32])
            .collect()
    };
    // SAFETY: plain getters.
    unsafe {
        let l = o.landmarks()?;
        Some(Points {
            all: of(l.allPoints()),
            regions: Regions {
                eyes: [of(l.leftEye()), of(l.rightEye())],
                crest: of(l.noseCrest()),
                nose: of(l.nose()),
                lips: of(l.outerLips()),
                contour: of(l.faceContour()),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::camera::CmioCamera;
    use crate::mac::pictures::{picture, sample};
    use crate::pose::Pose;
    use crate::source::HeadReader;
    use crate::vision::ByVision;

    /// Spike O's drawn head: its features sit on an egg of 152 by
    /// 208 pixels, `x` from the frame's left, and move as it turns.
    fn head(yaw: f64, x: f64) -> Sample {
        let (sy, cy) = yaw.to_radians().sin_cos();
        let blob = |px: f64, py: f64, at: [f64; 2], r: [f64; 2], soft: f64| {
            let d = ((px - at[0]) / r[0]).hypot((py - at[1]) / r[1]);
            ((1.0 + soft - d) / soft).clamp(0.0, 1.0)
        };
        // The share, the brightness, the place (right, down, out of the egg),
        // the size and the soft edge of each feature.
        type Mark = (f64, f64, [f64; 3], [f64; 2], f64);
        let mut marks: Vec<Mark> = Vec::new();
        for s in [-1.0, 1.0] {
            marks.extend([
                (0.6, 50.0, [s * 32.0, -44.0, 0.0], [19.0, 4.0], 0.5),
                (0.4, 110.0, [s * 32.0, -25.0, 0.0], [20.0, 12.0], 0.6),
                (1.0, 215.0, [s * 32.0, -24.0, 0.0], [14.0, 6.0], 0.2),
                (1.0, 35.0, [s * 32.0, -24.0, 0.0], [6.0, 6.0], 0.2),
                (0.7, 60.0, [s * 8.0, 27.0, 12.0], [5.0, 3.0], 0.6),
                (0.25, 110.0, [s * 13.0, 13.0, 8.0], [5.0, 20.0], 0.8),
            ]);
        }
        marks.extend([
            (0.35, 225.0, [0.0, 0.0, 12.0], [5.0, 26.0], 0.8),
            (0.8, 105.0, [0.0, 57.0, 4.0], [26.0, 8.0], 0.4),
            (0.8, 50.0, [0.0, 56.0, 4.0], [25.0, 1.5], 0.5),
            (0.3, 110.0, [0.0, 77.0, 0.0], [18.0, 4.0], 0.8),
        ]);
        let luma = |px: f64, py: f64| {
            let mut v = 95.0 + py / 24.0;
            let mut lay = |share: f64, to: f64| v += (to - v) * share;
            lay(blob(px, py, [x, 480.0], [170.0, 90.0], 0.05), 60.0);
            lay(blob(px, py, [x, 360.0], [38.0, 60.0], 0.1), 140.0);
            lay(blob(px, py, [x, 200.0], [88.0, 112.0], 0.05), 40.0);
            let side = ((px - x) / 75.0).powi(2);
            lay(
                blob(px, py, [x, 232.0], [76.0, 104.0], 0.05),
                182.0 - 45.0 * side,
            );
            for (share, to, [dx, dy, out], [w, h], soft) in &marks {
                let bulge = 1.0 - (dx / 76.0).powi(2) - (dy / 104.0).powi(2);
                let z = 80.0 * bulge.max(0.0).sqrt() + out;
                let at = [x + dx * cy + z * sy, 232.0 + dy];
                lay(share * blob(px, py, at, [w * cy, *h], *soft), *to);
            }
            v
        };
        let skin = |px: f64, py: f64| blob(px, py, [x, 232.0], [76.0, 104.0], 0.05) > 0.5;
        sample(&picture(luma, skin))
    }

    type Reader = ByVision<AppleVision>;

    fn read(r: &mut Reader, s: &Sample) -> Option<Pose> {
        assert!(HeadReader::<CmioCamera>::usable(r, s));
        HeadReader::<CmioCamera>::read(r, s).expect("Vision runs")
    }

    /// The whole reader on Apple's own models, with no camera:
    /// `scripts/mac-test.sh -p hootkey-gaze -- drawn_head --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "runs Vision's models, which CI's virtual Mac may not have"]
    fn a_drawn_head_is_read_and_followed() {
        let mut r = Reader::new(AppleVision::new());
        let searched = |r: &Reader| HeadReader::<CmioCamera>::searched(r);
        let mut yaws = Vec::new();
        for yaw in [-20.0, -10.0, 0.0, 10.0] {
            HeadReader::<CmioCamera>::reset(&mut r);
            let s = head(yaw, 320.0);
            let first = read(&mut r, &s).expect("a pose").angles();
            assert!(searched(&r));
            let next = read(&mut r, &s).expect("a pose").angles();
            assert!(!searched(&r));
            println!("drawn at {yaw}: {first:.1?}, then followed {next:.1?}");
            assert!((first.yaw - next.yaw).abs() < 1.0);
            yaws.push(next.yaw);
        }
        // A drawing isn't a face of the generic shape, so its angles are
        // only roughly right, and at 20 Vision finds no face in it. The
        // order and the signs are what counts.
        assert!(yaws.windows(2).all(|w| w[1] > w[0] + 3.0), "{yaws:?}");
        assert!(yaws[0] < -8.0 && yaws[3] > 8.0, "{yaws:?}");

        // It moves aside, and is followed without a search.
        HeadReader::<CmioCamera>::reset(&mut r);
        let at = |r: &mut Reader, x| read(r, &head(0.0, x)).expect("a pose").position[0];
        let from = at(&mut r, 250.0);
        let to = [290.0, 330.0, 370.0].map(|x| at(&mut r, x));
        println!("moved aside: {from:.0} mm, then {to:.0?}");
        assert!(!searched(&r));
        assert!(to[0] > from + 20.0 && to[1] > to[0] + 20.0 && to[2] > to[1] + 20.0);

        // Gone: no pose, then a search in each frame until it is back.
        let wall = sample(&picture(|_, y| 95.0 + y / 24.0, |_, _| false));
        for _ in 0..3 {
            assert!(read(&mut r, &wall).is_none());
        }
        assert!(searched(&r));
        assert!(read(&mut r, &head(0.0, 320.0)).is_some());
    }

    #[test]
    fn a_box_goes_to_shares_of_the_frame_and_back() {
        let b = FaceBox {
            x: 160.0,
            y: 120.0,
            width: 320.0,
            height: 240.0,
        };
        let s = share_of(b, (640, 480));
        assert_eq!((s.origin.x, s.origin.y), (0.25, 0.25));
        assert_eq!((s.size.width, s.size.height), (0.5, 0.5));
        assert_eq!(face_box(s, (640, 480)), b);
        // From the lower left corner: a box at the top is high up.
        let top = share_of(FaceBox { y: 0.0, ..b }, (640, 480));
        assert_eq!((top.origin.y, top.size.height), (0.5, 0.5));
        // Past an edge, it is cut to the frame.
        let cut = share_of(FaceBox { x: 480.0, ..b }, (640, 480));
        assert_eq!((cut.origin.x, cut.size.width), (0.75, 0.25));
    }
}
