// SPDX-License-Identifier: GPL-3.0-or-later
//! The gaze thread with a fake camera and fake models: a frame every
//! 10 ms, and a face whose yaw the test sets.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::mpsc::{Receiver, channel};
use std::thread::sleep;

use hootkey_core::GlobalPoint;

use super::*;
use crate::calibration::{CalibrationPoint, HeadSample, PointKind};
use crate::detect::Detection;
use crate::face::FaceBox;
use crate::follow::Landmarks;
use crate::frame::PixelFormat;
use crate::pose::{Angles, Pose};
use crate::testing::landmarks;

const CAMERA: &str = r"\\?\usb#vid_046d&pid_082d#cam-1";

/// What the fakes do, set by the test.
#[derive(Debug, Default)]
struct World {
    /// The head's yaw; None with no face in view.
    yaw: Mutex<Option<f64>>,
    opens: AtomicU32,
    closes: AtomicU32,
    open_now: AtomicBool,
    reads: AtomicU32,
    loads: AtomicU32,
    /// Another app has the camera: the first read fails.
    busy: AtomicBool,
    /// No camera is listed.
    unplugged: AtomicBool,
    /// Reads fail from the next one on.
    failing: AtomicBool,
    /// Reads don't return.
    hang: AtomicBool,
    /// Reads return at once with no frame.
    empty: AtomicBool,
    /// The models fail on every frame.
    models_fail: AtomicBool,
    /// Loading the models waits while it is set.
    load_gate: AtomicBool,
    /// Each open (true) and close (false), and when.
    events: Mutex<Vec<(bool, Instant)>>,
    /// A read is waiting in `hang`.
    held: AtomicBool,
    /// Each lets one read past `hang`.
    passes: Mutex<u32>,
    /// Frames whose callback has returned.
    delivered: AtomicU32,
    /// Closing waits while it is set.
    close_gate: AtomicBool,
    /// Frames come a byte short, so they fail the check.
    short: AtomicBool,
    /// Opening waits while it is set.
    open_gate: AtomicBool,
    /// An open is waiting on `open_gate`.
    opening: AtomicBool,
    /// The next open fails.
    open_fails_once: AtomicBool,
}

impl World {
    fn face(&self) -> Option<(Landmarks, FaceBox)> {
        let yaw = (*lock(&self.yaw))?;
        Some(landmarks(&Pose::new(
            Angles {
                yaw,
                pitch: 0.0,
                roll: 0.0,
            },
            [0.0, 0.0, 650.0],
        )))
    }
}

struct FakePlatform(Arc<World>);

struct FakeCamera {
    world: Arc<World>,
    reads: u32,
    data: Vec<u8>,
}

struct FakeModels(Arc<World>);

impl Platform for FakePlatform {
    type Camera = FakeCamera;
    type Models = FakeModels;

    fn cameras(&mut self) -> Result<Vec<CameraInfo>, CameraError> {
        if self.0.unplugged.load(Ordering::SeqCst) {
            return Ok(vec![]);
        }
        Ok(vec![CameraInfo {
            id: CAMERA.into(),
            name: "HD Pro Webcam C920".into(),
        }])
    }

    fn open(&mut self, _: &CameraInfo) -> Result<FakeCamera, CameraError> {
        while self.0.open_gate.load(Ordering::SeqCst) {
            self.0.opening.store(true, Ordering::SeqCst);
            sleep(Duration::from_millis(2));
        }
        self.0.opening.store(false, Ordering::SeqCst);
        if self.0.open_fails_once.swap(false, Ordering::SeqCst) {
            return Err(CameraError::Failed {
                step: "open",
                code: 0x8007_0005,
                message: "access denied".into(),
            });
        }
        lock(&self.0.events).push((true, Instant::now()));
        self.0.opens.fetch_add(1, Ordering::SeqCst);
        self.0.open_now.store(true, Ordering::SeqCst);
        Ok(FakeCamera {
            world: Arc::clone(&self.0),
            reads: 0,
            data: vec![0; 640 * 480 * 2],
        })
    }

    fn load_models(&mut self) -> Result<FakeModels, ModelError> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        while self.0.load_gate.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(2));
        }
        Ok(FakeModels(Arc::clone(&self.0)))
    }

    /// None for a monitor whose name says it's unknown.
    fn monitor_device(&mut self, m: &Monitor) -> Option<String> {
        (!m.name.contains("unknown")).then(|| format!("device-of-{}", m.name))
    }
}

impl Camera for FakeCamera {
    fn read(&mut self, f: &mut dyn FnMut(&Frame<'_>)) -> Result<bool, CameraError> {
        while self.world.hang.load(Ordering::SeqCst) {
            self.world.held.store(true, Ordering::SeqCst);
            {
                let mut passes = lock(&self.world.passes);
                if *passes > 0 {
                    *passes -= 1;
                    break;
                }
            }
            sleep(Duration::from_millis(2));
        }
        self.world.held.store(false, Ordering::SeqCst);
        sleep(Duration::from_millis(10));
        if self.world.empty.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if self.reads == 0 && self.world.busy.load(Ordering::SeqCst) {
            return Err(CameraError::Busy);
        }
        if self.world.failing.load(Ordering::SeqCst) {
            return Err(CameraError::Failed {
                step: "read",
                code: 0xC00D_3EA2,
                message: "unplugged".into(),
            });
        }
        self.reads += 1;
        self.world.reads.fetch_add(1, Ordering::SeqCst);
        f(&Frame {
            format: PixelFormat::Yuy2,
            width: 640,
            height: 480,
            stride: 1280,
            bottom_up: false,
            data: if self.world.short.load(Ordering::SeqCst) {
                &self.data[1..]
            } else {
                &self.data
            },
        });
        self.world.delivered.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

impl Drop for FakeCamera {
    fn drop(&mut self) {
        while self.world.close_gate.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(2));
        }
        lock(&self.world.events).push((false, Instant::now()));
        self.world.open_now.store(false, Ordering::SeqCst);
        self.world.closes.fetch_add(1, Ordering::SeqCst);
    }
}

impl FaceModels for FakeModels {
    fn detect(&mut self, _: &Frame<'_>) -> Result<Vec<Detection>, ModelError> {
        if self.0.models_fail.load(Ordering::SeqCst) {
            return Err(ModelError("the session failed".into()));
        }
        Ok(self
            .0
            .face()
            .map(|(_, face_box)| Detection {
                score: 0.9,
                face_box,
            })
            .into_iter()
            .collect())
    }

    fn landmarks(&mut self, _: &Frame<'_>, _: FaceBox) -> Result<Landmarks, ModelError> {
        // A 3DMM always gives points; on no face, ones that fail the check.
        Ok(self.0.face().map_or([[0.0; 2]; 68], |(lm, _)| lm))
    }
}

fn monitor(id: u32, x: f64) -> Monitor {
    Monitor {
        id: MonitorId(id),
        name: format!(r"\\.\DISPLAY{id}"),
        size_px: (2560, 1440),
        scale: 1.0,
        origin: GlobalPoint::new(x, 0.0),
        px_per_global: 1.0,
        primary: x == 0.0,
    }
}

/// The laptop on the left, the middle monitor, the right one.
fn monitors() -> Vec<Monitor> {
    vec![monitor(1, -2560.0), monitor(6, 0.0), monitor(5, 2560.0)]
}

/// A calibration of [`monitors`]: the head at 25°, 0° and −30°.
fn calibration(camera: &str) -> Calibration {
    let mut platform = FakePlatform(Arc::default());
    let ms = monitors();
    let calibrated = ms
        .iter()
        .map(|m| calibrated_monitor(platform.monitor_device(m).unwrap(), m))
        .collect();
    let points = [25.0, 0.0, -30.0]
        .iter()
        .enumerate()
        .map(|(i, &yaw)| CalibrationPoint {
            monitor: i,
            at: PointKind::Centre,
            frames: 20,
            samples: (0..20)
                .map(|k| {
                    let j = (f64::from(k) * 1.7).sin();
                    let pose = Pose::new(
                        Angles {
                            yaw: yaw + 2.0 * j,
                            pitch: j,
                            roll: 0.0,
                        },
                        [0.0, 0.0, 650.0],
                    );
                    HeadSample::new(200 * k, &pose)
                })
                .collect(),
        })
        .collect();
    Calibration {
        made_unix_ms: 1_797_000_000_000,
        camera: camera.into(),
        monitors: calibrated,
        points,
    }
}

/// A calibration file of the test's own, removed when it ends.
struct File(PathBuf);

impl File {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("hootkey-gaze-{}-{name}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    fn write(&self, c: &Calibration) {
        std::fs::write(&self.0, c.to_json().unwrap()).unwrap();
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const TIMING: Timing = Timing {
    idle: Duration::from_secs(300),
    retry_first: Duration::from_millis(20),
    retry_max: Duration::from_millis(80),
    stall: Duration::from_millis(300),
    log_every: Duration::from_secs(60),
    frame_gap: Duration::ZERO,
    join: Duration::from_secs(5),
};

/// A source over a fresh world, its calibration written, monitors set,
/// and the face at the middle monitor; off until the test switches it on.
fn start(name: &str) -> (Gaze, GazeControl, Arc<World>, File) {
    start_timed(name, TIMING)
}

/// [`start`], with other timing.
fn start_timed(name: &str, timing: Timing) -> (Gaze, GazeControl, Arc<World>, File) {
    let file = File::new(name);
    file.write(&calibration(CAMERA));
    let world = Arc::new(World::default());
    *lock(&world.yaw) = Some(0.0);
    let w = Arc::clone(&world);
    let gaze = Gaze::spawn(
        move || FakePlatform(w),
        GazeConfig::new(file.0.clone()),
        timing,
    )
    .unwrap();
    let control = gaze.control();
    control.set_monitors(monitors());
    (gaze, control, world, file)
}

/// Waits up to 5 s for `f`.
fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(5), "timed out: {what}");
        sleep(Duration::from_millis(2));
    }
}

fn tracking(g: &Gaze) -> bool {
    g.status() == GazeStatus::Tracking && g.current().is_some()
}

#[test]
fn off_never_opens_the_camera() {
    let (gaze, control, world, _file) = start("off");
    sleep(Duration::from_millis(100));
    assert_eq!(gaze.status(), GazeStatus::Off);
    assert_eq!(gaze.current(), None);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);
    assert_eq!(world.loads.load(Ordering::SeqCst), 0);

    control.set_on(true);
    until("tracking", || tracking(&gaze));
    let e = gaze.current().unwrap();
    assert_eq!(e.monitor, MonitorId(6));
    assert_eq!(
        e.order.as_slice(),
        [MonitorId(6), MonitorId(1), MonitorId(5)]
    );

    control.set_on(false);
    assert_eq!(gaze.status(), GazeStatus::Off, "at once");
    assert_eq!(gaze.current(), None, "at once");
    until("closed", || world.closes.load(Ordering::SeqCst) == 1);
    assert!(!world.open_now.load(Ordering::SeqCst));
}

#[test]
fn a_try_made_stale_while_the_models_load_doesnt_open_the_camera() {
    let (gaze, control, world, _file) = start("stale-try");
    world.load_gate.store(true, Ordering::SeqCst);
    control.set_on(true);
    until("loading", || world.loads.load(Ordering::SeqCst) == 1);
    control.set_on(false);
    world.load_gate.store(false, Ordering::SeqCst);
    sleep(Duration::from_millis(100));
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);
    assert_eq!(gaze.status(), GazeStatus::Off);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn a_monitor_without_a_device_id_keeps_the_camera_closed() {
    let (gaze, control, world, _file) = start("unknown-monitor");
    // The calibrated three, and one Windows can't name.
    let mut four = monitors();
    four.push(Monitor {
        name: "unknown".into(),
        ..monitor(9, 5120.0)
    });
    control.set_monitors(four);
    control.set_on(true);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);
    control.set_monitors(monitors());
    until("tracking", || tracking(&gaze));
}

#[test]
fn an_estimate_from_before_new_monitors_is_refused() {
    let (gaze, control, world, _file) = start("superseded");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // A read is held, begun for the old monitors.
    world.hang.store(true, Ordering::SeqCst);
    until("a read held", || world.held.load(Ordering::SeqCst));
    let renumbered: Vec<Monitor> = monitors()
        .into_iter()
        .map(|m| Monitor {
            id: MonitorId(m.id.0 + 10),
            ..m
        })
        .collect();
    assert!(gaze.current().is_some());
    control.set_monitors(renumbered);
    assert_eq!(gaze.current(), None, "at once");
    // Its frame comes after the change; the read after it is held.
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the old read's frame", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    let (_, tag) = gaze.shared.slot.read().expect("the old frame's estimate");
    assert_ne!(tag, gaze.shared.generation(), "tagged for the old monitors");
    assert_eq!(gaze.current(), None, "and refused");
    world.hang.store(false, Ordering::SeqCst);
    until("the new number", || {
        gaze.current().is_some_and(|e| e.monitor == MonitorId(16))
    });
}

#[test]
fn a_state_from_before_gaze_was_switched_on_again_isnt_shown() {
    let (gaze, control, world, _file) = start("reactivated");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    world.hang.store(true, Ordering::SeqCst);
    until("a read held", || world.held.load(Ordering::SeqCst));
    let (before, _) = gaze.shared.worker_status();
    // Held past the stall: the old activation's watchdog says Lost.
    until("lost", || gaze.status() == GazeStatus::Lost);
    // Off and on within the read: the thread hasn't seen either.
    control.set_on(false);
    control.set_on(true);
    assert_eq!(gaze.shared.worker_status(), (before, GazeStatus::Tracking));
    assert_eq!(gaze.status(), GazeStatus::Starting, "at once");
    // The held read's frame is written for the old activation too.
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the held read's frame", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    until("the next read held", || world.held.load(Ordering::SeqCst));
    assert_eq!(gaze.status(), GazeStatus::Starting, "after its frame");
    world.hang.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
    assert!(gaze.shared.worker_status().0 > before);
}

#[test]
fn a_new_activation_doesnt_wait_out_the_last_ones_back_off() {
    let timing = Timing {
        retry_first: Duration::from_secs(30),
        retry_max: Duration::from_secs(60),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("fresh-back-off", timing);
    world.open_gate.store(true, Ordering::SeqCst);
    control.set_on(true);
    until("opening", || world.opening.load(Ordering::SeqCst));
    // A pause and a resume during the open; then the open fails.
    world.open_fails_once.store(true, Ordering::SeqCst);
    control.set_paused(true);
    control.set_paused(false);
    world.open_gate.store(false, Ordering::SeqCst);
    // Its 30 s wait was the old activation's: this one opens at once.
    until("tracking", || tracking(&gaze));
}

#[test]
fn a_refused_frame_clears_the_estimate_between_scheduled_frames() {
    let timing = Timing {
        frame_gap: Duration::from_secs(60),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("refused-unscheduled", timing);
    control.set_on(true);
    until("an estimate", || gaze.shared.slot.read().is_some());
    // The models won't run for a minute; a refused frame comes.
    world.hang.store(true, Ordering::SeqCst);
    until("a read held", || world.held.load(Ordering::SeqCst));
    world.short.store(true, Ordering::SeqCst);
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the refused frame", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    assert_eq!(gaze.shared.slot.read(), None);
    world.short.store(false, Ordering::SeqCst);
    world.hang.store(false, Ordering::SeqCst);
}

#[test]
fn refused_frames_dont_feed_the_watchdog() {
    let (gaze, control, world, _file) = start("refused-watchdog");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    world.hang.store(true, Ordering::SeqCst);
    until("a read held", || world.held.load(Ordering::SeqCst));
    let progress = gaze.shared.progress.load(Ordering::SeqCst);
    world.short.store(true, Ordering::SeqCst);
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 3;
    until("three refused frames", || {
        world.delivered.load(Ordering::SeqCst) >= delivered + 3
    });
    assert_eq!(gaze.shared.progress.load(Ordering::SeqCst), progress);
    world.short.store(false, Ordering::SeqCst);
    world.hang.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
}

#[test]
fn frames_that_fail_the_check_are_lost_after_the_stall() {
    let (gaze, control, world, _file) = start("short-frames");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // Unplugged too, so the tries after stay Lost while the test looks.
    world.unplugged.store(true, Ordering::SeqCst);
    world.short.store(true, Ordering::SeqCst);
    until("lost, as the thread wrote it", || {
        gaze.shared.worker_status().1 == GazeStatus::Lost
    });
    until("closed", || world.closes.load(Ordering::SeqCst) >= 1);
    world.short.store(false, Ordering::SeqCst);
    world.unplugged.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
}

#[test]
fn the_state_shows_before_the_camera_has_closed() {
    let (gaze, control, world, _file) = start("state-first");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // Monitors the calibration doesn't fit, and a close that takes long.
    world.close_gate.store(true, Ordering::SeqCst);
    control.set_monitors(monitors()[..2].to_vec());
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    assert_eq!(world.closes.load(Ordering::SeqCst), 0, "still closing");
    world.close_gate.store(false, Ordering::SeqCst);
    until("closed", || world.closes.load(Ordering::SeqCst) == 1);
    // The same for a read that fails.
    control.set_monitors(monitors());
    until("tracking again", || tracking(&gaze));
    world.close_gate.store(true, Ordering::SeqCst);
    world.failing.store(true, Ordering::SeqCst);
    // The thread's own state, not `status()`'s Lost after a stall.
    until("lost, as the thread wrote it", || {
        gaze.shared.worker_status().1 == GazeStatus::Lost
    });
    assert_eq!(gaze.status(), GazeStatus::Lost);
    assert_eq!(world.closes.load(Ordering::SeqCst), 1, "still closing");
    world.failing.store(false, Ordering::SeqCst);
    world.close_gate.store(false, Ordering::SeqCst);
    until("closed", || world.closes.load(Ordering::SeqCst) == 2);
}

#[test]
fn a_camera_at_5_fps_or_less_runs_the_models_on_each_frame() {
    let t = Instant::now();
    let ms = |v: f64| t + Duration::from_secs_f64(v / 1000.0);
    let every = Duration::from_millis(200);
    // Each within 40 ms of 0, 200 and 400 ms: the schedule, anchored on
    // the first, would drop the second.
    let frames = [40.0, 160.0, 400.0];
    let kept = |mut c: Cadence| frames.iter().filter(|&&f| c.take(ms(f))).count();
    assert_eq!(kept(Cadence::new(every)), 2);
    assert_eq!(kept(Cadence::for_camera(every, Some(5.0))), 3);
    assert_eq!(kept(Cadence::for_camera(every, Some(2.5))), 3);
    // Faster, or not known: the schedule.
    assert_eq!(kept(Cadence::for_camera(every, Some(30.0))), 2);
    assert_eq!(kept(Cadence::for_camera(every, None)), 2);
    assert_eq!(kept(Cadence::for_camera(every, Some(0.0))), 2);
}

#[test]
fn reads_without_a_frame_are_lost_after_the_stall() {
    let (gaze, control, world, _file) = start("empty-reads");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // Unplugged too, so the tries after stay Lost while the test looks.
    world.unplugged.store(true, Ordering::SeqCst);
    world.empty.store(true, Ordering::SeqCst);
    until("lost", || gaze.status() == GazeStatus::Lost);
    until("closed", || world.closes.load(Ordering::SeqCst) >= 1);
    assert_eq!(gaze.current(), None);
    world.empty.store(false, Ordering::SeqCst);
    world.unplugged.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
    assert!(world.opens.load(Ordering::SeqCst) >= 2);
}

#[test]
fn models_that_fail_on_every_frame_are_lost_and_loaded_again() {
    let (gaze, control, world, _file) = start("models-fail");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    assert_eq!(world.loads.load(Ordering::SeqCst), 1);
    // Unplugged too, so the tries after stay Lost while the test looks.
    world.unplugged.store(true, Ordering::SeqCst);
    world.models_fail.store(true, Ordering::SeqCst);
    until("lost", || gaze.status() == GazeStatus::Lost);
    until("closed", || world.closes.load(Ordering::SeqCst) >= 1);
    assert_eq!(gaze.current(), None);
    world.models_fail.store(false, Ordering::SeqCst);
    world.unplugged.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
    assert!(world.loads.load(Ordering::SeqCst) >= 2, "loaded afresh");
}

#[test]
fn the_estimate_follows_the_head() {
    let (gaze, control, world, _file) = start("head");
    control.set_on(true);
    for (yaw, want) in [(24.0, 1), (-29.0, 5), (1.0, 6)] {
        *lock(&world.yaw) = Some(yaw);
        until("the monitor", || {
            gaze.current().is_some_and(|e| e.monitor == MonitorId(want))
        });
    }
    *lock(&world.yaw) = None;
    until("no face", || gaze.status() == GazeStatus::NoFace);
    assert_eq!(gaze.current(), None);
    // The camera stayed open throughout.
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn each_pause_closes_the_camera_and_stops_reading() {
    let (gaze, control, world, _file) = start("pause");
    control.set_on(true);
    let pauses: [(&str, &dyn Fn(bool)); 4] = [
        ("tray", &|p| control.set_paused(p)),
        ("lock", &|p| control.set_locked(p)),
        ("sleep", &|p| control.set_asleep(p)),
        ("idle", &|p| {
            control.set_input_idle(if p {
                Duration::from_secs(300)
            } else {
                Duration::from_secs(1)
            });
        }),
    ];
    for (name, set) in pauses {
        until("tracking", || tracking(&gaze));
        let t = Instant::now();
        set(true);
        assert_eq!(gaze.status(), GazeStatus::Paused, "{name}");
        assert_eq!(gaze.current(), None, "{name}");
        until("closed", || !world.open_now.load(Ordering::SeqCst));
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "{name}: {:?}",
            t.elapsed()
        );
        let reads = world.reads.load(Ordering::SeqCst);
        sleep(Duration::from_millis(100));
        assert_eq!(
            world.reads.load(Ordering::SeqCst),
            reads,
            "{name}: read while paused"
        );
        set(false);
    }
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 5);
    // Models are kept while paused.
    assert_eq!(world.loads.load(Ordering::SeqCst), 1);
}

#[test]
fn input_short_of_the_idle_time_keeps_it_running() {
    let (gaze, control, world, _file) = start("busy-user");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    let generation = gaze.shared.generation();
    for s in [1, 60, 299] {
        control.set_input_idle(Duration::from_secs(s));
    }
    assert_eq!(gaze.shared.generation(), generation, "no wake-up");
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn without_a_calibration_for_this_setup_the_camera_stays_closed() {
    let (gaze, control, world, file) = start("uncalibrated");
    std::fs::remove_file(&file.0).unwrap();
    control.set_on(true);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);

    // Another camera's calibration doesn't do either.
    file.write(&calibration("another camera"));
    control.reload_calibration();
    sleep(Duration::from_millis(50));
    assert_eq!(gaze.status(), GazeStatus::Uncalibrated);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);

    file.write(&calibration(CAMERA));
    control.reload_calibration();
    until("tracking", || tracking(&gaze));

    // A monitor moved: the camera closes.
    let mut moved = monitors();
    moved[0].origin.y = 200.0;
    control.set_monitors(moved);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    assert_eq!(gaze.current(), None);
    control.set_monitors(monitors());
    until("tracking", || tracking(&gaze));
}

#[test]
fn the_same_monitors_under_new_numbers_keep_the_calibration() {
    let (gaze, control, _world, _file) = start("renumbered");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // Display numbers can change; the device IDs and places don't.
    let renumbered: Vec<Monitor> = monitors()
        .into_iter()
        .map(|m| Monitor {
            id: MonitorId(m.id.0 + 10),
            ..m
        })
        .collect();
    // The fake's device ID comes from the name, as Windows' comes from the
    // monitor and its port: keep the names.
    control.set_monitors(renumbered);
    until("the new number", || {
        gaze.current().is_some_and(|e| e.monitor == MonitorId(16))
    });
}

#[test]
fn a_busy_camera_is_lost_and_tried_again_with_a_backoff() {
    let (gaze, control, world, _file) = start("busy");
    world.busy.store(true, Ordering::SeqCst);
    control.set_on(true);
    until("lost", || gaze.status() == GazeStatus::Lost);
    until("three tries closed", || {
        world.closes.load(Ordering::SeqCst) >= 3
    });
    assert_eq!(gaze.current(), None);
    let events = lock(&world.events).clone();
    let at = |open: bool| -> Vec<Instant> {
        events
            .iter()
            .filter(|(o, _)| *o == open)
            .map(|(_, t)| *t)
            .collect()
    };
    let (opens, closes) = (at(true), at(false));
    // Each try closed the camera before the next opened it, after the
    // back-off's wait: 20 ms, then 40.
    for (k, wait_ms) in [(0, 20), (1, 40)] {
        let waited = opens[k + 1].duration_since(closes[k]);
        assert!(
            waited >= Duration::from_millis(wait_ms),
            "try {k}: {waited:?}"
        );
    }
    assert!(opens.len() <= closes.len() + 1);
    world.busy.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
}

#[test]
fn a_faster_camera_runs_the_models_5_times_a_second() {
    let t = Instant::now();
    let ms = |v: f64| t + Duration::from_secs_f64(v / 1000.0);
    let kept = |c: &mut Cadence, frames: &[f64]| frames.iter().filter(|&&f| c.take(ms(f))).count();
    // 10 s at 30 fps: the first frame, then one every 200 ms, 51 in all;
    // a gap of 150 ms kept every fifth, 60.
    let thirty: Vec<f64> = (0..300).map(|i| f64::from(i) * 1000.0 / 30.0).collect();
    assert_eq!(
        kept(&mut Cadence::new(Duration::from_millis(200)), &thirty),
        51
    );
    // 10 s at 5 fps, each frame up to 40 ms early or late: all 50.
    let five: Vec<f64> = (0..50)
        .map(|i| f64::from(i) * 200.0 + 40.0 * (f64::from(i) * 2.3).sin())
        .collect();
    assert_eq!(
        kept(&mut Cadence::new(Duration::from_millis(200)), &five),
        50
    );
    // After a 1 s gap the schedule starts from the late frame: no burst.
    let mut c = Cadence::new(Duration::from_millis(200));
    assert!(c.take(ms(0.0)));
    assert!(c.take(ms(1000.0)));
    assert!(!c.take(ms(1100.0)));
    assert!(c.take(ms(1166.7)));
    // A zero period keeps them all.
    assert_eq!(kept(&mut Cadence::new(Duration::ZERO), &thirty), 300);
}

#[test]
fn an_unplugged_camera_is_lost_until_it_is_back() {
    let (gaze, control, world, _file) = start("unplugged");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    world.failing.store(true, Ordering::SeqCst);
    world.unplugged.store(true, Ordering::SeqCst);
    until("lost", || gaze.status() == GazeStatus::Lost);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    assert_eq!(gaze.current(), None);
    let opens = world.opens.load(Ordering::SeqCst);
    sleep(Duration::from_millis(150));
    assert_eq!(
        world.opens.load(Ordering::SeqCst),
        opens,
        "not listed: not opened"
    );
    world.failing.store(false, Ordering::SeqCst);
    world.unplugged.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
}

#[test]
fn a_read_that_hangs_shows_as_lost() {
    let (gaze, control, world, _file) = start("hang");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    world.hang.store(true, Ordering::SeqCst);
    until("lost", || gaze.status() == GazeStatus::Lost);
    assert_eq!(gaze.current(), None, "stale");
    world.hang.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
}

#[test]
fn a_read_keeps_an_estimate_too_old_to_use_and_says_why() {
    // A stall longer than an estimate's 300 ms, so the camera isn't lost
    // before the estimate is too old.
    let timing = Timing {
        stall: Duration::from_secs(5),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("read", timing);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    let r = gaze.read();
    assert!(r.usable && r.estimate().is_some(), "{r:?}");
    assert_eq!(r.why_none(), None);
    // Reads stop: the last estimate stays, too old to use.
    world.hang.store(true, Ordering::SeqCst);
    until("stale", || {
        gaze.read().why_none() == Some(crate::NoEstimate::Stale)
    });
    assert!(gaze.read().newest.is_some());
    assert_eq!(gaze.current(), None);
    world.hang.store(false, Ordering::SeqCst);
}

#[test]
fn a_read_keeps_an_estimate_too_unsure_to_use() {
    let file = File::new("unsure");
    file.write(&calibration(CAMERA));
    let world = Arc::new(World::default());
    *lock(&world.yaw) = Some(0.0);
    let w = Arc::clone(&world);
    let mut config = GazeConfig::new(file.0.clone());
    // A floor no estimate reaches.
    config.tuning.min_confidence = 1.5;
    let gaze = Gaze::spawn(move || FakePlatform(w), config, TIMING).unwrap();
    gaze.control().set_monitors(monitors());
    gaze.control().set_on(true);
    // The estimate goes out before the status says tracking: the read
    // checked is one that has both.
    let seen = std::cell::RefCell::new(None);
    until("an estimate while tracking", || {
        let r = gaze.read();
        let both = r.status == GazeStatus::Tracking && r.newest.is_some();
        *seen.borrow_mut() = Some(r);
        both
    });
    let r = seen.into_inner().unwrap();
    assert_eq!((r.usable, r.estimate()), (false, None));
    assert_eq!(r.why_none(), Some(crate::NoEstimate::Unsure));
    assert_eq!(r.newest.map(|e| e.monitor), Some(MonitorId(6)));
    assert_eq!(gaze.current(), None);
}

#[test]
fn a_reader_reads_as_the_source_does_and_off_once_it_is_dropped() {
    let (gaze, control, _world, _file) = start("reader");
    let reader = gaze.reader();
    assert_eq!(reader.status(), GazeStatus::Off);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    until("the reader too", || reader.current().is_some());
    assert_eq!(reader.status(), GazeStatus::Tracking);
    drop(gaze);
    assert_eq!(reader.status(), GazeStatus::Off);
    assert_eq!(reader.current(), None);
    assert_eq!(reader.read().why_none(), Some(crate::NoEstimate::Off));
    // A control left over changes nothing now.
    control.set_on(true);
    control.calibrate(channel().0);
    assert_eq!(reader.status(), GazeStatus::Off);
}

/// A source with no thread, on, for reads alone.
fn shared() -> Shared {
    Shared {
        control: Mutex::new(Control::default()),
        changed: Condvar::new(),
        generation: AtomicU64::new(0),
        wanted: AtomicU8::new(WANT_RUN),
        activation: AtomicU64::new(0),
        activated_at: AtomicU64::new(Timestamp::now().0),
        status: AtomicU64::new(u64::from(status_code(GazeStatus::Tracking))),
        progress: AtomicU64::new(Timestamp::now().0),
        slot: Slot::default(),
        min_confidence: Tuning::START.min_confidence,
        idle_after: TIMING.idle,
        stall: Duration::from_secs(60),
        ended: Mutex::new(false),
        ended_changed: Condvar::new(),
    }
}

#[test]
fn an_estimate_is_used_only_while_the_status_says_tracking() {
    let s = shared();
    let e = GazeEstimate {
        monitor: MonitorId(5),
        confidence: 0.9,
        yaw_deg: -30.0,
        pitch_deg: 0.0,
        at: Timestamp::now(),
        order: crate::MonitorOrder::new([MonitorId(5), MonitorId(6)]),
    };
    s.slot.publish(Some(e), 0);
    let r = s.read();
    assert_eq!((r.status, r.estimate()), (GazeStatus::Tracking, Some(e)));
    assert_eq!(s.current(), Some(e));
    // The thread has said no face and not yet cleared the estimate, or
    // found the face again and not yet said so.
    s.set_status(GazeStatus::NoFace, 0);
    let r = s.read();
    assert_eq!(
        (r.status, r.newest, r.estimate()),
        (GazeStatus::NoFace, Some(e), None)
    );
    assert_eq!(r.why_none(), Some(crate::NoEstimate::NoFace));
    assert_eq!(s.current(), None);
}

#[test]
fn dropping_the_source_closes_the_camera() {
    let (gaze, control, world, _file) = start("drop");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    drop(gaze);
    assert!(!world.open_now.load(Ordering::SeqCst));
    assert_eq!(world.closes.load(Ordering::SeqCst), 1);
    // The control outlives it, harmlessly.
    control.set_paused(true);
}

/// Waits up to 5 s for `n` frames on a calibration's channel, and gives
/// every event read on the way.
fn events(rx: &Receiver<CalibrationEvent>, n: usize) -> Vec<CalibrationEvent> {
    let t = Instant::now();
    let mut got = Vec::new();
    while got
        .iter()
        .filter(|e| matches!(e, CalibrationEvent::Frame { .. }))
        .count()
        < n
    {
        let left = Duration::from_secs(5).saturating_sub(t.elapsed());
        assert!(!left.is_zero(), "timed out after {got:?}");
        if let Ok(e) = rx.recv_timeout(left) {
            got.push(e);
        }
    }
    got
}

/// Waits up to 5 s for `n` frames read after `since`, and gives their
/// poses; frames read before it, and other events, are skipped.
fn poses_after(rx: &Receiver<CalibrationEvent>, since: Timestamp, n: usize) -> Vec<Option<Pose>> {
    let t = Instant::now();
    let mut got = Vec::new();
    while got.len() < n {
        let left = Duration::from_secs(5).saturating_sub(t.elapsed());
        assert!(!left.is_zero(), "timed out after {got:?}");
        if let Ok(CalibrationEvent::Frame { at, pose }) = rx.recv_timeout(left)
            && at > since
        {
            got.push(pose);
        }
    }
    got
}

#[test]
fn calibrating_reads_the_camera_without_a_calibration() {
    let (gaze, control, world, file) = start("calibrate");
    std::fs::remove_file(&file.0).unwrap();
    *lock(&world.yaw) = Some(-30.0);
    // Gaze is off; calibrating opens the camera all the same.
    let (tx, rx) = channel();
    control.calibrate(tx);
    let got = events(&rx, 3);
    assert_eq!(
        got[0],
        CalibrationEvent::Opened {
            camera: CAMERA.into(),
            name: "HD Pro Webcam C920".into()
        }
    );
    let poses: Vec<_> = got[1..]
        .iter()
        .map(|e| match e {
            CalibrationEvent::Frame { pose: Some(p), .. } => p.angles().yaw,
            e => panic!("{e:?}"),
        })
        .collect();
    assert!(poses.iter().all(|y| (y + 30.0).abs() < 0.5), "{poses:?}");
    // No estimate meanwhile, and the face shows in the status.
    assert_eq!(gaze.current(), None);
    until("tracking", || gaze.status() == GazeStatus::Tracking);
    // No face: frames read after it have no pose. A frame's time is taken
    // before its models run, so one read before the change is skipped.
    *lock(&world.yaw) = None;
    let changed = Timestamp::now();
    let got = poses_after(&rx, changed, 3);
    assert!(got.iter().all(Option::is_none), "{got:?}");
    control.end_calibration();
    assert_eq!(gaze.status(), GazeStatus::Off, "at once");
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
    // The models go with it, as when switched off.
    until("asleep", || gaze.shared.status.load(Ordering::SeqCst) == 0);
}

#[test]
fn calibrating_goes_through_the_trays_pause_but_not_the_lock() {
    let (gaze, control, world, _file) = start("calibrate-pause");
    control.set_on(true);
    control.set_paused(true);
    control.set_input_idle(Duration::from_secs(600));
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 2);
    control.set_locked(true);
    assert_eq!(gaze.status(), GazeStatus::Paused);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    control.set_locked(false);
    events(&rx, 2);
    control.set_asleep(true);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    control.set_asleep(false);
    events(&rx, 2);
    // Ended, it goes back to the tray's pause.
    control.end_calibration();
    assert_eq!(gaze.status(), GazeStatus::Paused);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
}

#[test]
fn calibrating_then_tracking_reopens_with_the_new_calibration() {
    let (gaze, control, world, file) = start("calibrate-then-track");
    std::fs::remove_file(&file.0).unwrap();
    control.set_on(true);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 2);
    // The calibration is saved, and gaze looks again.
    file.write(&calibration(CAMERA));
    control.end_calibration();
    control.reload_calibration();
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
    drop(rx);
}

#[test]
fn a_new_calibration_gets_the_frames_and_the_old_one_none() {
    let (_gaze, control, _world, _file) = start("calibrate-twice");
    let (tx1, rx1) = channel();
    control.calibrate(tx1);
    events(&rx1, 1);
    let (tx2, rx2) = channel();
    control.calibrate(tx2);
    let got = events(&rx2, 2);
    assert!(matches!(got[0], CalibrationEvent::Opened { .. }), "{got:?}");
    // The first channel's sender is gone with the thread's old sink.
    let t = Instant::now();
    while rx1.try_recv().is_ok() {
        assert!(t.elapsed() < Duration::from_secs(5));
    }
    assert!(matches!(
        rx1.recv_timeout(Duration::from_millis(100)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn a_replaced_calibration_gets_no_frame_from_a_read_under_way() {
    let (_gaze, control, world, _file) = start("calibrate-late-frame");
    let (tx1, rx1) = channel();
    control.calibrate(tx1);
    events(&rx1, 1);
    // A read is under way for the first calibration when the second starts.
    world.hang.store(true, Ordering::SeqCst);
    until("held", || world.held.load(Ordering::SeqCst));
    while rx1.try_recv().is_ok() {}
    let (tx2, rx2) = channel();
    control.calibrate(tx2);
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) += 1;
    until("the held frame", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    // Its frame went nowhere: the first channel is closed and empty.
    assert!(matches!(
        rx1.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    world.hang.store(false, Ordering::SeqCst);
    let got = events(&rx2, 2);
    assert!(matches!(got[0], CalibrationEvent::Opened { .. }), "{got:?}");
}

#[test]
fn a_calibration_hears_of_a_lost_camera_before_it_closes() {
    let (_gaze, control, world, _file) = start("calibrate-lost-early");
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 1);
    world.close_gate.store(true, Ordering::SeqCst);
    world.failing.store(true, Ordering::SeqCst);
    let t = Instant::now();
    let why = loop {
        assert!(t.elapsed() < Duration::from_secs(5));
        if let Ok(CalibrationEvent::Lost(why)) = rx.recv_timeout(Duration::from_secs(5)) {
            break why;
        }
    };
    assert!(why.starts_with("the camera stopped"), "{why}");
    // Told while the camera was still closing.
    assert!(world.open_now.load(Ordering::SeqCst));
    assert_eq!(world.closes.load(Ordering::SeqCst), 0);
    world.failing.store(false, Ordering::SeqCst);
    world.close_gate.store(false, Ordering::SeqCst);
    until("closed", || world.closes.load(Ordering::SeqCst) >= 1);
    control.end_calibration();
}

#[test]
fn a_busy_camera_tells_the_calibration_why() {
    let (_gaze, control, world, _file) = start("calibrate-busy");
    world.busy.store(true, Ordering::SeqCst);
    let (tx, rx) = channel();
    control.calibrate(tx);
    let t = Instant::now();
    let why = loop {
        assert!(t.elapsed() < Duration::from_secs(5));
        if let Ok(CalibrationEvent::Lost(why)) = rx.recv_timeout(Duration::from_secs(5)) {
            break why;
        }
    };
    assert_eq!(why, "another app is using the camera");
    world.busy.store(false, Ordering::SeqCst);
    events(&rx, 1);
}

#[test]
fn a_new_calibration_tries_a_lost_camera_at_once() {
    let file = File::new("calibrate-after-loss");
    file.write(&calibration(CAMERA));
    let world = Arc::new(World::default());
    *lock(&world.yaw) = Some(0.0);
    world.busy.store(true, Ordering::SeqCst);
    let w = Arc::clone(&world);
    let slow = Timing {
        retry_first: Duration::from_secs(4),
        ..TIMING
    };
    let gaze = Gaze::spawn(
        move || FakePlatform(w),
        GazeConfig::new(file.0.clone()),
        slow,
    )
    .unwrap();
    let control = gaze.control();
    control.set_monitors(monitors());
    control.set_on(true);
    // A try has failed and closed the camera: the thread's own Lost, not the
    // watchdog's, which can come before any try.
    until("a failed try", || {
        world.closes.load(Ordering::SeqCst) >= 1
            && gaze.shared.worker_status().1 == GazeStatus::Lost
    });
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
    // The next try is 4 s away; a calibration doesn't wait for it.
    world.busy.store(false, Ordering::SeqCst);
    let (tx, rx) = channel();
    let t = Instant::now();
    control.calibrate(tx);
    events(&rx, 1);
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "waited out the back-off: {:?}",
        t.elapsed()
    );
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
}

#[test]
fn pauses_rank_below_off() {
    let base = Inputs {
        on: true,
        ..Inputs::default()
    };
    assert_eq!(want(&base), Want::Run);
    assert_eq!(want(&Inputs::default()), Want::Off);
    let all = Inputs {
        paused: true,
        locked: true,
        asleep: true,
        idle: true,
        ..base
    };
    assert_eq!(want(&all), Want::Paused(Pause::Tray));
    assert_eq!(want(&Inputs { on: false, ..all }), Want::Off);
    assert_eq!(
        want(&Inputs { idle: true, ..base }),
        Want::Paused(Pause::Idle)
    );
    // Calibrating goes through off, the tray and idle; not the lock or
    // sleep.
    let calibrating = Inputs {
        calibrating: true,
        ..Inputs::default()
    };
    assert_eq!(want(&calibrating), Want::Calibrate);
    assert_eq!(
        want(&Inputs {
            calibrating: true,
            on: false,
            locked: false,
            asleep: false,
            ..all
        }),
        Want::Calibrate
    );
    assert_eq!(
        want(&Inputs {
            locked: true,
            ..calibrating
        }),
        Want::Paused(Pause::Locked)
    );
    assert_eq!(
        want(&Inputs {
            asleep: true,
            ..calibrating
        }),
        Want::Paused(Pause::Asleep)
    );
}

#[test]
fn the_backoff_doubles_to_its_cap_and_starts_over() {
    let t = Instant::now();
    let s = Duration::from_secs(1);
    let mut b = Backoff::new(2 * s, 60 * s);
    assert_eq!(b.remaining(t), None);
    let waits: Vec<u64> = (0..7).map(|_| b.failed(t).as_secs()).collect();
    assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60]);
    assert_eq!(b.remaining(t), Some(60 * s));
    assert_eq!(b.remaining(t + 61 * s), None);
    b.reset();
    assert_eq!(b.remaining(t), None);
    assert_eq!(b.failed(t), 2 * s);
}

#[test]
fn a_calibration_maps_its_monitors_to_todays_numbers() {
    let cal = calibration(CAMERA);
    let mut platform = FakePlatform(Arc::default());
    let now: Vec<(MonitorId, CalibratedMonitor)> = monitors()
        .iter()
        .rev()
        .map(|m| {
            (
                MonitorId(m.id.0 * 100),
                calibrated_monitor(platform.monitor_device(m).unwrap(), m),
            )
        })
        .collect();
    let mut t = tracker_for(&cal, CAMERA, &now, &Tuning::START).unwrap();
    let e = t
        .update(
            Timestamp(1),
            Angles {
                yaw: -30.0,
                pitch: 0.0,
                roll: 0.0,
            },
        )
        .unwrap();
    assert_eq!(e.monitor, MonitorId(500));
    assert!(
        tracker_for(&cal, "other", &now, &Tuning::START)
            .unwrap_err()
            .contains("another camera")
    );
    assert!(
        tracker_for(&cal, CAMERA, &now[..2], &Tuning::START)
            .unwrap_err()
            .contains("other monitors")
    );
    assert!(
        tracker_for(&cal, CAMERA, &[], &Tuning::START)
            .unwrap_err()
            .contains("aren't known")
    );
}

#[test]
fn every_status_has_a_code_and_a_name() {
    use GazeStatus::*;
    for s in [Off, Paused, Starting, Uncalibrated, NoFace, Tracking, Lost] {
        assert_eq!(status_of(status_code(s)), s);
        assert!(!status_name(s).is_empty());
    }
}
