// SPDX-License-Identifier: GPL-3.0-or-later
//! `sizes`: whether the head reads the same at 640x480 and at 1280x720, with
//! someone who keeps still and looks at one place, then at another. The two
//! sizes take turns, so that a slow drift of the head falls on both.
//!
//! Our pose assumes a camera that sees 60 degrees across at any size. If the
//! camera cuts the sides off for 640x480, 1280x720 sees farther across, and
//! the same height of the picture is the same view. Then the eyes are 1.5
//! times as far apart in pixels there, and 2 times if it sees the same across.
//! So each frame's pose is solved both ways: by the width, and by the height.

use std::time::{Duration, Instant};

use hootkey_gaze::{Camera, FaceBox, FaceShape, HeadPose};
use objc2::rc::autoreleasepool;
use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
use serde_json::json;

use crate::cost::busy_hz;
use crate::live::{Source, beep};
use crate::log::r2;
use crate::points::hit;
use crate::probe::Opts;
use crate::vision::{HFOV_DEG, Reader, Way};

const PLACES: [&str; 2] = ["main display", "other display"];
const SIZES: [(u32, u32); 2] = [(640, 480), (1280, 720)];
/// Each size's turns at each place.
const TURNS: usize = 4;
/// After opening: the first frames, while the camera finds its light.
const SETTLE: Duration = Duration::from_millis(1500);
const READ: Duration = Duration::from_secs(4);

/// What is compared, in this order.
const WHAT: [&str; 9] = [
    "eyes apart, px",
    "by width: yaw",
    "by width: pitch",
    "by width: distance, mm",
    "by width: hit x, mm",
    "by width: hit y, mm",
    "by height: distance, mm",
    "by height: hit x, mm",
    "by height: hit y, mm",
];

/// A camera that sees what [`HFOV_DEG`] across a 4:3 picture shows up and
/// down, whatever the picture's width.
fn by_height(w: f64, h: f64) -> Camera {
    let f = Camera::from_hfov(h * 4.0 / 3.0, h, HFOV_DEG).fx;
    Camera {
        fx: f,
        fy: f,
        cx: w / 2.0,
        cy: h / 2.0,
    }
}

/// The median: of an even count, the mean of the two in the middle. Not
/// `live::median`, which takes the higher, as Spike O's outputs did.
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    match n {
        0 => f64::NAN,
        _ if n % 2 == 1 => v[n / 2],
        _ => f64::midpoint(v[n / 2 - 1], v[n / 2]),
    }
}

/// One turn: the median of each value over its frames.
fn turn(o: &Opts, log: &mut crate::log::Log, hz: f64) -> Result<(usize, [f64; 9]), String> {
    let mut src = Source::start(o, log)?;
    let mut reader = Reader::new(hz, Way::FOUND)?;
    let mut tall: Option<HeadPose> = None;
    let mut all: [Vec<f64>; 9] = Default::default();
    let began = Instant::now();
    while let Some(left) = (SETTLE + READ).checked_sub(began.elapsed()) {
        let Some(shot) = autoreleasepool(|_| src.next(left))? else {
            continue;
        };
        let read = reader.read(&shot.buf)?;
        let (w, h) = (
            CVPixelBufferGetWidth(&shot.buf),
            CVPixelBufferGetHeight(&shot.buf),
        );
        if o.camera != "drawn" && (w as u32, h as u32) != o.want.size {
            return Err(format!("the camera gave {w}x{h}: is another app using it?"));
        }
        let (Some(face), Some(points)) = (&read.face, &read.points) else {
            continue;
        };
        let (Some(p), Some(wide)) = (points.picked, points.pose) else {
            continue;
        };
        let [x, y, width, height] = face.at.map(|v| v as f32);
        let tall = tall
            .get_or_insert_with(|| HeadPose::new(FaceShape::GENERIC, by_height(w as f64, h as f64)))
            .solve(
                &p.landmarks(),
                FaceBox {
                    x,
                    y,
                    width,
                    height,
                },
            );
        let Some(tall) = tall else { continue };
        if began.elapsed() < SETTLE {
            continue;
        }
        let (a, b) = (wide.angles(), tall.angles());
        let (Some(m), Some(n)) = (
            hit(a.yaw, a.pitch, wide.position),
            hit(b.yaw, b.pitch, tall.position),
        ) else {
            continue;
        };
        let [l, r] = [p.points[0], p.points[3]];
        let values = [
            (r[0] - l[0]).hypot(r[1] - l[1]),
            a.yaw,
            a.pitch,
            wide.position[2],
            m[0],
            m[1],
            tall.position[2],
            n[0],
            n[1],
        ];
        for (v, all) in values.into_iter().zip(&mut all) {
            all.push(v);
        }
    }
    src.close(log)?;
    Ok((all[0].len(), all.map(median)))
}

pub fn sizes(o: &Opts) -> Result<(), String> {
    let hz = busy_hz();
    let mut log = o.log()?;
    let mut o = o.clone();
    o.want.fps = 10.0;
    let drawn = o.camera == "drawn";
    for place in PLACES {
        if !drawn {
            beep("Ping");
            std::thread::sleep(Duration::from_secs(2));
        }
        // Small, large, small, large ... small, so each large turn has a small
        // one before and after it.
        let mut read: Vec<[f64; 9]> = Vec::new();
        for i in 0..2 * TURNS + 1 {
            o.want.size = SIZES[i % 2];
            let (frames, m) = turn(&o, &mut log, hz)?;
            log.put(
                "turn",
                json!({"place": place, "size": o.want.size, "frames": frames, "median": m.map(r2)}),
            )?;
            if frames < 10 {
                return Err(format!("{place}: a face in only {frames} frames of a turn"));
            }
            read.push(m);
        }
        println!(
            "\n{place}: the median of 1280x720's {TURNS} turns, each against the small ones beside it"
        );
        println!("| | 640x480 | 1280x720 | difference (each turn) | 640x480's own change, most |");
        println!("| --- | --- | --- | --- | --- |");
        for (k, what) in WHAT.iter().enumerate() {
            let v = |i: usize| read[i][k];
            let of = |from: usize| median((from..read.len()).step_by(2).map(v).collect());
            let off: Vec<f64> = (1..read.len())
                .step_by(2)
                .map(|i| v(i) - f64::midpoint(v(i - 1), v(i + 1)))
                .collect();
            let own = (2..read.len())
                .step_by(2)
                .map(|i| (v(i) - v(i - 2)).abs())
                .fold(0.0, f64::max);
            println!(
                "| {what} | {:.1} | {:.1} | {:+.1} ({}) | {own:.1} |",
                of(0),
                of(1),
                median(off.clone()),
                off.iter()
                    .map(|d| format!("{d:+.1}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        println!(
            "eyes apart, large over small: {:.3} (1.5 if 640x480 is cut from the sides, 2 if it sees the same across)",
            median(
                (1..read.len())
                    .step_by(2)
                    .map(|i| read[i][0] / f64::midpoint(read[i - 1][0], read[i + 1][0]))
                    .collect()
            )
        );
    }
    if !drawn {
        beep("Glass");
    }
    Ok(())
}
