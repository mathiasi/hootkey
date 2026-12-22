// SPDX-License-Identifier: GPL-3.0-or-later
//! The gaze thread with a fake camera and fake models: a frame every
//! 10 ms, and a face whose yaw the test sets. A read can be held until the
//! test lets it go (`hang`), or wait for a frame that never comes, until a
//! wake or its timeout ends it (`stuck`), as Media Foundation's can.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::mpsc::{Receiver, channel};
use std::thread::sleep;

use hootkey_core::GlobalPoint;

use super::*;
use crate::calibration::{CalibrationPoint, HeadSample, PointKind};
use crate::camera::{Mailbox, Place, Waited, Wake, pick_camera};
use crate::detect::Detection;
use crate::face::FaceBox;
use crate::follow::{ByPoints, FaceModels, Landmarks};
use crate::frame::{Frame, PixelFormat};
use crate::pose::{Angles, Pose};
use crate::testing::landmarks;

const CAMERA: &str = r"\\?\usb#vid_046d&pid_082d#cam-1";
/// The computer's own camera, listed before [`CAMERA`] while
/// [`World::own_too`] is set.
const OWN: &str = r"\\?\usb#vid_04f2&pid_b7b4#cam-0";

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
    /// The cameras can't be listed.
    no_list: AtomicBool,
    /// [`CAMERA`] isn't listed.
    unplugged: AtomicBool,
    /// [`OWN`] is listed.
    own_too: AtomicBool,
    /// The cameras opened, by ID.
    opened: Mutex<Vec<String>>,
    /// The camera's ID, if it isn't [`CAMERA`]: it is on another USB port.
    moved_to: Mutex<Option<String>>,
    /// Times the cameras were listed.
    lists: AtomicU32,
    /// Reads fail from the next one on.
    failing: AtomicBool,
    /// Reads are held, past wakes and timeouts, until the test lets them
    /// go: the window in which the thread is busy with a frame.
    hang: AtomicBool,
    /// Reads wait for a frame that never comes: only a wake or the read's
    /// timeout ends them (D-071).
    stuck: AtomicBool,
    /// A read is waiting in `stuck`.
    waiting: AtomicBool,
    /// A read in `stuck`, once its wait has ended, waits while it is set.
    wake_gate: AtomicBool,
    /// The open camera's mailbox, for a test to put the frame asked for in.
    queue: Mutex<Option<Arc<Mailbox<()>>>>,
    /// Reads in `stuck` that a wake ended.
    woken: AtomicU32,
    /// A close is waiting on `close_gate`.
    closing: AtomicBool,
    /// Reads return at once with no frame.
    empty: AtomicBool,
    /// The models fail on every frame.
    models_fail: AtomicBool,
    /// The models panic on the next frame.
    models_panic: AtomicBool,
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
    /// The face in a frame, for either model: following a face, only the
    /// landmarks' runs.
    fn face(&self) -> Option<(Landmarks, FaceBox)> {
        if self.models_panic.load(Ordering::SeqCst) {
            panic!("the test's panic");
        }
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
    /// What a `stuck` read waits on: a wake, or the frame asked for, which
    /// a test puts in through `World::queue`.
    frames: Arc<Mailbox<()>>,
    /// A `stuck` read left its frame asked for.
    asked: bool,
}

struct FakeModels(Arc<World>);

impl Platform for FakePlatform {
    type Camera = FakeCamera;
    type Reader = ByPoints<FakeModels>;

    fn camera(&mut self, choice: &str, calibrated: Option<&str>) -> Result<CameraInfo, NoCamera> {
        self.0.lists.fetch_add(1, Ordering::SeqCst);
        if self.0.no_list.load(Ordering::SeqCst) {
            return Err(NoCamera::Unlisted(CameraError::Failed {
                step: "list",
                code: 0x8000_4005,
                message: "no list".into(),
            }));
        }
        let camera = |id: &str, name: &str| CameraInfo {
            id: id.into(),
            name: name.into(),
        };
        let mut listed = Vec::new();
        if self.0.own_too.load(Ordering::SeqCst) {
            listed.push((Place::BuiltIn, camera(OWN, "Integrated Camera")));
        }
        if !self.0.unplugged.load(Ordering::SeqCst) {
            let moved_to = lock(&self.0.moved_to).clone();
            let id = moved_to.as_deref().unwrap_or(CAMERA);
            listed.push((Place::External, camera(id, "HD Pro Webcam C920")));
        }
        pick_camera(&listed, choice, calibrated)
            .cloned()
            .map_err(NoCamera::NotThere)
    }

    fn open(&mut self, camera: &CameraInfo) -> Result<FakeCamera, CameraError> {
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
        lock(&self.0.opened).push(camera.id.clone());
        lock(&self.0.events).push((true, Instant::now()));
        self.0.opens.fetch_add(1, Ordering::SeqCst);
        self.0.open_now.store(true, Ordering::SeqCst);
        let frames = Arc::<Mailbox<()>>::default();
        *lock(&self.0.queue) = Some(Arc::clone(&frames));
        Ok(FakeCamera {
            world: Arc::clone(&self.0),
            reads: 0,
            data: vec![0; 640 * 480 * 2],
            frames,
            asked: false,
        })
    }

    fn load_reader(&mut self) -> Result<ByPoints<FakeModels>, ModelError> {
        self.0.loads.fetch_add(1, Ordering::SeqCst);
        while self.0.load_gate.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(2));
        }
        Ok(ByPoints::new(FakeModels(Arc::clone(&self.0))))
    }

    /// None for a monitor whose name says it's unknown.
    fn monitor_device(&mut self, m: &Monitor) -> Option<String> {
        (!m.name.contains("unknown")).then(|| format!("device-of-{}", m.name))
    }
}

impl Camera for FakeCamera {
    type Frame<'a> = Frame<'a>;

    fn read(
        &mut self,
        timeout: Duration,
        f: &mut dyn FnMut(&Frame<'_>),
    ) -> Result<bool, CameraError> {
        if self.world.stuck.load(Ordering::SeqCst) {
            self.asked = true;
            self.world.waiting.store(true, Ordering::SeqCst);
            let waited = self.frames.wait(timeout);
            while self.world.wake_gate.load(Ordering::SeqCst) {
                sleep(Duration::from_millis(2));
            }
            self.world.waiting.store(false, Ordering::SeqCst);
            match waited {
                Waited::Woken => {
                    self.world.woken.fetch_add(1, Ordering::SeqCst);
                    return Ok(false);
                }
                Waited::TimedOut => return Ok(false),
                // The frame asked for has come: lent below.
                Waited::Got(()) => {}
            }
        }
        // Any other read has its answer: a frame, none, or an error.
        self.asked = false;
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

    fn waker(&self) -> Arc<dyn Wake> {
        Arc::clone(&self.frames) as Arc<dyn Wake>
    }

    fn asked(&self) -> bool {
        self.asked
    }
}

impl Drop for FakeCamera {
    fn drop(&mut self) {
        while self.world.close_gate.load(Ordering::SeqCst) {
            self.world.closing.store(true, Ordering::SeqCst);
            sleep(Duration::from_millis(2));
        }
        self.world.closing.store(false, Ordering::SeqCst);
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
        face_points: FacePoints::Facemap,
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
    look_again: Duration::from_millis(20),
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
    start_with(name, timing, GazeConfig::DEFAULT_CAMERA)
}

/// [`start_timed`], with another `camera` in the config.
fn start_with(name: &str, timing: Timing, camera: &str) -> (Gaze, GazeControl, Arc<World>, File) {
    let file = File::new(name);
    file.write(&calibration(CAMERA));
    let world = Arc::new(World::default());
    *lock(&world.yaw) = Some(0.0);
    let w = Arc::clone(&world);
    let config = GazeConfig {
        camera: camera.into(),
        ..GazeConfig::new(file.0.clone())
    };
    let gaze = Gaze::spawn(move || FakePlatform(w), config, timing).unwrap();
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
    // No stall during the test, however slow it is: the camera opened again
    // would be progress too.
    let timing = Timing {
        stall: Duration::from_secs(60),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("refused-watchdog", timing);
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
    let pauses: [(&str, &dyn Fn(bool)); 6] = [
        ("hints", &|p| control.set_paused(p)),
        ("lock", &|p| control.set_locked(p)),
        ("sleep", &|p| control.set_asleep(p)),
        ("low power", &|p| control.set_power(p, false)),
        ("heat", &|p| control.set_power(false, p)),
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
    assert_eq!(world.opens.load(Ordering::SeqCst), 7);
    // Models are kept while paused.
    assert_eq!(world.loads.load(Ordering::SeqCst), 1);
}

#[test]
fn with_one_monitor_the_camera_isnt_even_looked_for() {
    let (gaze, control, world, _file) = start("one-monitor");
    control.set_on(true);
    until("tracking", || tracking(&gaze));

    // The laptop leaves the desk.
    control.set_monitors(vec![monitor(1, 0.0)]);
    assert_eq!(gaze.status(), GazeStatus::Paused, "at once");
    assert_eq!(gaze.current(), None);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    let lists = world.lists.load(Ordering::SeqCst);
    sleep(Duration::from_millis(100));
    assert_eq!(world.lists.load(Ordering::SeqCst), lists, "listed");
    assert_eq!(gaze.status(), GazeStatus::Paused);

    // Back at the desk, the calibration fits again.
    control.set_monitors(monitors());
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);

    // Started away from the desk, it never looks.
    let (gaze, control, world, _file) = start("one-monitor-at-start");
    control.set_monitors(vec![monitor(1, 0.0)]);
    control.set_on(true);
    sleep(Duration::from_millis(100));
    assert_eq!(gaze.status(), GazeStatus::Paused);
    assert_eq!(world.lists.load(Ordering::SeqCst), 0);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);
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
fn a_camera_back_on_its_usb_port_is_tracked_again() {
    // By its name: under "auto" it is lost, and looked for as any lost one.
    let (gaze, control, world, file) = start_with("moved", TIMING, "webcam");
    *lock(&world.moved_to) = Some(format!("{CAMERA}-other-port"));
    control.set_on(true);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    let lists = || world.lists.load(Ordering::SeqCst);
    let before = lists();
    until("looked again", || lists() > before + 1);
    assert_eq!(gaze.status(), GazeStatus::Uncalibrated);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0, "its light stays off");

    // Nobody tells the thread.
    *lock(&world.moved_to) = None;
    until("tracking", || tracking(&gaze));

    // Without a calibration there is no camera to wait for.
    std::fs::remove_file(&file.0).unwrap();
    control.reload_calibration();
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    let before = lists();
    sleep(TIMING.look_again * 4);
    assert_eq!(lists(), before);
}

#[test]
fn without_a_calibration_for_this_setup_the_camera_stays_closed() {
    let (gaze, control, world, file) = start("uncalibrated");
    std::fs::remove_file(&file.0).unwrap();
    control.set_on(true);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);

    // Another camera's calibration doesn't do either: "auto" waits for that
    // camera.
    file.write(&calibration("another camera"));
    control.reload_calibration();
    until("lost", || gaze.status() == GazeStatus::Lost);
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

/// Keeps the calibration file from being read until dropped, as antivirus
/// may: it is open without sharing.
#[cfg(windows)]
fn unreadable(file: &File) -> impl Sized + use<> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut open = std::fs::OpenOptions::new();
    open.read(true).share_mode(0).open(&file.0).unwrap()
}

/// Keeps the calibration file from being read until dropped: a link to
/// itself is in its place. Both come by a rename, so there is never no file.
#[cfg(unix)]
fn unreadable(file: &File) -> impl Sized + use<> {
    struct Aside(PathBuf, PathBuf);
    impl Drop for Aside {
        fn drop(&mut self) {
            std::fs::rename(&self.1, &self.0).unwrap();
        }
    }
    let (aside, link) = (
        file.0.with_extension("aside"),
        file.0.with_extension("link"),
    );
    std::fs::copy(&file.0, &aside).unwrap();
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&file.0, &link).unwrap();
    std::fs::rename(&link, &file.0).unwrap();
    Aside(file.0.clone(), aside)
}

#[test]
fn a_calibration_that_cant_be_read_just_now_is_tried_again() {
    let (gaze, control, world, file) = start("unreadable");
    let held = unreadable(&file);
    control.set_on(true);
    until("lost", || gaze.status() == GazeStatus::Lost);
    // Over several tries, the camera stays closed.
    sleep(4 * TIMING.retry_first);
    assert_eq!(gaze.status(), GazeStatus::Lost);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);
    // Nothing tells the thread that it can be read again.
    drop(held);
    until("tracking", || tracking(&gaze));
}

#[test]
fn a_calibration_that_cant_be_read_after_a_change_is_tried_again() {
    let (gaze, control, world, file) = start("unreadable-later");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    let held = unreadable(&file);
    control.reload_calibration();
    until("lost", || gaze.status() == GazeStatus::Lost);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    assert_eq!(gaze.current(), None);
    drop(held);
    until("tracking", || tracking(&gaze));
}

#[test]
fn a_calibration_that_cant_be_used_is_uncalibrated_until_a_change() {
    let (gaze, control, world, file) = start("unusable");
    // Half a file, and one that isn't text: reading either again is no help.
    for bytes in [&b"{"[..], b"\xff"] {
        std::fs::write(&file.0, bytes).unwrap();
        control.set_on(true);
        until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
        assert_eq!(world.opens.load(Ordering::SeqCst), 0);
        control.set_on(false);
    }
}

#[test]
fn a_calibration_on_other_face_points_isnt_used() {
    let (gaze, control, world, file) = start("other-points");
    file.write(&Calibration {
        face_points: FacePoints::Vision,
        ..calibration(CAMERA)
    });
    control.set_on(true);
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    assert_eq!(world.opens.load(Ordering::SeqCst), 0);
    file.write(&calibration(CAMERA));
    control.reload_calibration();
    until("tracking", || tracking(&gaze));
}

#[test]
fn the_calibration_file_is_checked_against_todays_setup() {
    fn never<T>() -> T {
        panic!("asked for nothing")
    }
    let no_camera = |_: &str| never();
    let file = File::new("check");
    let config = GazeConfig::new(file.0.clone());
    let good = calibration(CAMERA);
    let today = || Some(good.monitors.clone());
    let reads = |id: &str| Ok(CameraNow::Reads(id.to_owned()));
    assert_eq!(
        check_file::<FakePlatform>(&config, never, no_camera),
        Check::Missing
    );
    std::fs::write(&file.0, "{").unwrap();
    assert!(matches!(
        check_file::<FakePlatform>(&config, never, no_camera),
        Check::Unusable(_)
    ));
    file.write(&Calibration {
        face_points: FacePoints::Vision,
        ..good.clone()
    });
    assert_eq!(
        check_file::<FakePlatform>(&config, never, no_camera),
        Check::Unusable("the calibration was made on other points of the face".into())
    );
    file.write(&good);
    let check = |monitors: Option<Vec<CalibratedMonitor>>, camera: Result<CameraNow, &str>| {
        let camera = camera.map_err(str::to_owned);
        check_file::<FakePlatform>(
            &config,
            || monitors,
            |calibrated| {
                assert_eq!(calibrated, CAMERA, "the calibration's");
                camera
            },
        )
    };
    assert_eq!(check(today(), reads(CAMERA)), Check::Fits);
    // An unplugged camera isn't another one.
    assert_eq!(check(today(), Ok(CameraNow::Unplugged)), Check::Fits);
    assert_eq!(
        check(today(), reads("another")),
        Check::Changed(Change::Camera)
    );
    assert_eq!(
        check(today(), Ok(CameraNow::OthersOnly)),
        Check::Changed(Change::CameraGone)
    );
    let changed = Check::Changed(Change::Monitors);
    assert_eq!(check(None, reads(CAMERA)), changed, "one without an ID");
    let fewer = today().map(|m| m[1..].to_vec());
    assert_eq!(check(fewer.clone(), reads(CAMERA)), changed);
    // No list of cameras, or no camera: the monitors still count.
    assert_eq!(check(fewer.clone(), Err("no list")), changed);
    assert_eq!(check(fewer, Ok(CameraNow::OthersOnly)), changed);
    assert_eq!(
        check(today(), Err("no list")),
        Check::Unchecked("the cameras couldn't be listed: no list".into())
    );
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

/// When the models run, of frames read at these times: ms from any start.
fn runs(mut cadence: Cadence, frames: &[f64]) -> Vec<f64> {
    let t = Instant::now();
    let read = |ms: f64| t + Duration::from_secs_f64(ms / 1000.0);
    let taken = frames.iter().filter(|&&ms| cadence.take(read(ms)));
    taken.copied().collect()
}

/// 10 s of frames at `fps`, from 1 s on, each up to `jitter` ms early or
/// late. `seed` changes which.
fn ten_seconds(fps: f64, jitter: f64, seed: u32) -> Vec<f64> {
    let late = |i: u32| jitter * (f64::from(i) * 2.3 + f64::from(seed)).sin();
    (0..)
        .map(|i| (i, 1000.0 + f64::from(i) * 1000.0 / fps))
        .take_while(|(_, ms)| *ms < 10_999.0)
        .map(|(i, ms)| ms + late(i))
        .collect()
}

/// 5 runs a second within 5% over 10 s, and no gap over 300 ms, after
/// which an estimate is too old to use (`GazeEstimate::MAX_AGE`).
fn assert_5_a_second(ran: &[f64], what: &str) {
    assert!((48..=52).contains(&ran.len()), "{what}: {} runs", ran.len());
    let longest = ran.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
    assert!(longest <= 300.0, "{what}: a gap of {longest} ms");
}

const FASTER_THAN_5: [f64; 4] = [7.5, 10.0, 15.0, 30.0];
const EVERY: Duration = Duration::from_millis(200);

#[test]
fn a_camera_at_7_5_fps_runs_the_models_5_times_a_second_too() {
    // A due time halfway between two frames, every other time: one frame
    // is skipped, then two are taken.
    let ran = runs(
        Cadence::for_camera(EVERY, Some(7.5)),
        &ten_seconds(7.5, 0.0, 0),
    );
    let gaps: Vec<f64> = ran.windows(2).map(|w| (w[1] - w[0]).round()).collect();
    for pair in gaps.windows(2) {
        assert!(pair == [133.0, 267.0] || pair == [267.0, 133.0], "{gaps:?}");
    }
    for fps in FASTER_THAN_5 {
        // Even frames, then frames up to 15 ms early or late.
        for (jitter, seed) in [(0.0, 0), (15.0, 0), (15.0, 1), (15.0, 2), (15.0, 3)] {
            let frames = ten_seconds(fps, jitter, seed);
            // Also for a camera that doesn't tell its rate.
            for set in [Some(fps), None] {
                let ran = runs(Cadence::for_camera(EVERY, set), &frames);
                assert_5_a_second(&ran, &format!("{fps} fps, {jitter} ms, {seed}, {set:?}"));
            }
        }
    }
}

#[test]
fn a_camera_slower_than_it_is_set_to_runs_the_models_5_times_a_second() {
    // In dim light a camera may give fewer frames than it is set to.
    for fps in [5.0, 7.5, 10.0, 15.0] {
        for seed in 0..4 {
            let ran = runs(
                Cadence::for_camera(EVERY, Some(30.0)),
                &ten_seconds(fps, 15.0, seed),
            );
            assert_5_a_second(&ran, &format!("30 fps giving {fps}, {seed}"));
        }
    }
}

#[test]
fn a_long_gap_between_frames_is_followed_by_no_burst() {
    for fps in FASTER_THAN_5 {
        for seed in 0..4 {
            // 10 s of frames, 1.07 s without any, and 10 s more.
            let before = ten_seconds(fps, 15.0, seed);
            let resumed = before[before.len() - 1] + 1070.0;
            let after = ten_seconds(fps, 15.0, seed + 4);
            let after: Vec<f64> = after.iter().map(|ms| ms - after[0] + resumed).collect();
            let frames = [before, after.clone()].concat();
            let ran = runs(Cadence::for_camera(EVERY, Some(fps)), &frames);
            let ran: Vec<f64> = ran.into_iter().filter(|ms| *ms >= resumed).collect();
            let what = format!("{fps} fps, {seed}");
            // The first frame after it is taken, and the schedule goes on
            // from that one.
            assert_eq!(ran[0], resumed, "{what}");
            assert_5_a_second(&ran, &what);
            let first_second = ran.iter().filter(|ms| **ms < resumed + 1000.0);
            assert!(first_second.count() <= 6, "{what}: {ran:?}");
        }
    }
}

#[test]
fn a_frame_up_to_half_a_frames_time_early_is_taken() {
    // At 7.5 fps that is 67 ms, more than the quarter period.
    let early = [0.0, 140.0];
    assert_eq!(runs(Cadence::for_camera(EVERY, Some(7.5)), &early), early);
    assert_eq!(runs(Cadence::for_camera(EVERY, Some(10.0)), &early), [0.0]);
    // At 6 fps the quarter period alone gives about 4 runs a second. One
    // frame in six is skipped, so a gap of 333 ms can't be avoided.
    for seed in 0..4 {
        let ran = runs(
            Cadence::for_camera(EVERY, Some(6.0)),
            &ten_seconds(6.0, 15.0, seed),
        );
        assert!((48..=52).contains(&ran.len()), "{seed}: {} runs", ran.len());
    }
}

#[test]
fn a_late_first_frame_doesnt_keep_the_schedule_between_two_frames() {
    // At 10 fps a schedule half a frame off would have jitter pick the
    // frame before or after each due time, with gaps of 100 to 300 ms.
    for late in [30.0, 40.0, 50.0, 60.0, 70.0] {
        for seed in 0..4 {
            let mut frames = ten_seconds(10.0, 15.0, seed);
            frames[0] += late;
            let ran = runs(Cadence::for_camera(EVERY, Some(10.0)), &frames);
            let gaps: Vec<f64> = ran.windows(2).map(|w| w[1] - w[0]).collect();
            // The late frames among them move the schedule onto the frames,
            // so they are few: half of all gaps if it stayed.
            let uneven = gaps.iter().filter(|g| (**g - 200.0).abs() > 50.0);
            let uneven = uneven.count();
            assert!(
                uneven * 4 <= gaps.len(),
                "{late} ms late, {seed}: {uneven} in {gaps:.0?}"
            );
        }
    }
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

/// `camera = "auto"` (D-rfmhg), which the tests' config has by default: the
/// calibration's camera unplugged, with the computer's own there.
#[test]
fn an_unplugged_camera_isnt_replaced_by_another() {
    let (gaze, control, world, _file) = start("not-replaced");
    world.own_too.store(true, Ordering::SeqCst);
    world.unplugged.store(true, Ordering::SeqCst);
    control.set_on(true);
    until("lost", || gaze.status() == GazeStatus::Lost);
    let lists = world.lists.load(Ordering::SeqCst);
    until("looked again", || {
        world.lists.load(Ordering::SeqCst) > lists + 1
    });
    assert!(lock(&world.opened).is_empty());
    // Back: it is read, with no new calibration.
    world.unplugged.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
    assert_eq!(*lock(&world.opened), [CAMERA]);
}

#[test]
fn a_calibration_hears_why_there_is_no_camera() {
    let (_gaze, control, world, _file) = start("no-camera");
    let lost = || {
        let (tx, rx) = channel();
        control.calibrate(tx);
        rx.recv_timeout(Duration::from_secs(5)).expect("an event")
    };
    world.no_list.store(true, Ordering::SeqCst);
    assert_eq!(
        lost(),
        CalibrationEvent::Lost(
            "the cameras can't be listed: list failed with 0x80004005: no list".into()
        )
    );
    world.no_list.store(false, Ordering::SeqCst);
    world.unplugged.store(true, Ordering::SeqCst);
    // The old calibration's camera isn't waited for.
    assert_eq!(lost(), CalibrationEvent::Lost("no webcam found".into()));
    // Picked, but it doesn't open: which one it was.
    world.unplugged.store(false, Ordering::SeqCst);
    world.open_fails_once.store(true, Ordering::SeqCst);
    assert_eq!(
        lost(),
        CalibrationEvent::Lost(
            "HD Pro Webcam C920: open failed with 0x80070005: access denied".into()
        )
    );
}

#[test]
fn a_named_camera_needs_a_calibration_of_its_own() {
    let file = File::new("named");
    file.write(&calibration(OWN));
    let world = Arc::new(World::default());
    *lock(&world.yaw) = Some(0.0);
    world.own_too.store(true, Ordering::SeqCst);
    let platform = FakePlatform(Arc::clone(&world));
    let config = GazeConfig {
        camera: "webcam".into(),
        ..GazeConfig::new(file.0.clone())
    };
    let gaze = Gaze::spawn(move || platform, config, TIMING).unwrap();
    let control = gaze.control();
    control.set_monitors(monitors());
    control.set_on(true);
    // The calibration's camera is there, but the config names the other.
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    assert!(lock(&world.opened).is_empty());
    file.write(&calibration(CAMERA));
    control.reload_calibration();
    until("tracking", || tracking(&gaze));
    assert_eq!(*lock(&world.opened), [CAMERA]);
}

#[test]
fn auto_reads_the_calibrations_camera_and_calibrates_an_external_one() {
    let (gaze, control, world, file) = start("auto");
    world.own_too.store(true, Ordering::SeqCst);
    file.write(&calibration(OWN));
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    assert_eq!(*lock(&world.opened), [OWN], "not the external one");
    // A new calibration doesn't keep to the old one's.
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 2);
    assert_eq!(*lock(&world.opened), [OWN, CAMERA]);
    // Not saved: the old one's again.
    control.end_calibration();
    until("tracking", || tracking(&gaze));
    assert_eq!(*lock(&world.opened), [OWN, CAMERA, OWN]);
    // Another Hootkey's calibration, with the other camera.
    file.write(&calibration(CAMERA));
    control.reload_calibration();
    until("the other camera", || lock(&world.opened).len() == 4);
    until("tracking", || tracking(&gaze));
    assert_eq!(lock(&world.opened)[3], CAMERA);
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

/// [`TIMING`] with a stall too long for a test to wait out: only a wake
/// can end a stuck read.
const NO_STALL: Timing = Timing {
    stall: Duration::from_secs(60),
    ..TIMING
};

/// Reads get stuck; waits until one is.
fn stick(world: &World) {
    world.stuck.store(true, Ordering::SeqCst);
    until("a read waiting", || world.waiting.load(Ordering::SeqCst));
}

/// The thread set Lost for the activation now. The status shown isn't
/// asked: its watchdog goes by the time since the last frame.
fn lost_now(gaze: &Gaze) -> bool {
    let (made_for, s) = gaze.shared.worker_status();
    s == GazeStatus::Lost && made_for == gaze.shared.activation.load(Ordering::SeqCst)
}

/// The monitors, each numbered `by` higher.
fn renumbered(by: u32) -> Vec<Monitor> {
    monitors()
        .into_iter()
        .map(|m| Monitor {
            id: MonitorId(m.id.0 + by),
            ..m
        })
        .collect()
}

/// Each open was closed before the next, the last perhaps still open.
fn one_camera_at_a_time(world: &World) {
    let events = lock(&world.events);
    for (k, (open, _)) in events.iter().enumerate() {
        assert_eq!(*open, k % 2 == 0, "event {k} of {events:?}");
    }
}

#[test]
fn an_off_during_a_read_that_never_returns_closes_the_camera() {
    let (gaze, control, world, _file) = start_timed("stuck-off", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    let t = Instant::now();
    control.set_on(false);
    assert_eq!(gaze.status(), GazeStatus::Off, "at once");
    until("closed", || world.closes.load(Ordering::SeqCst) == 1);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert!(!world.open_now.load(Ordering::SeqCst));
    assert_eq!(gaze.status(), GazeStatus::Off);
    // The thread goes on: a later on opens the camera again.
    world.stuck.store(false, Ordering::SeqCst);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
    one_camera_at_a_time(&world);
}

#[test]
fn a_pause_during_a_read_that_never_returns_closes_the_camera() {
    let (gaze, control, world, _file) = start_timed("stuck-pause", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    let t = Instant::now();
    control.set_paused(true);
    assert_eq!(gaze.status(), GazeStatus::Paused, "at once");
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert_eq!(gaze.status(), GazeStatus::Paused);
    world.stuck.store(false, Ordering::SeqCst);
    control.set_paused(false);
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
    one_camera_at_a_time(&world);
}

#[test]
fn a_read_that_never_returns_is_lost_after_the_stall_and_tried_again() {
    let (gaze, control, world, _file) = start("stuck-stall");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    until("lost, as the thread wrote it", || {
        gaze.shared.worker_status().1 == GazeStatus::Lost
    });
    assert_eq!(gaze.status(), GazeStatus::Lost);
    assert_eq!(gaze.current(), None);
    // Still stuck: each try opens the camera after the back-off's wait,
    // 20 ms then 40, waits out the stall, and closes it.
    until("three tries closed", || {
        world.closes.load(Ordering::SeqCst) >= 3
    });
    {
        let events = lock(&world.events);
        for (k, wait_ms) in [(1, 20), (3, 40)] {
            let waited = events[k + 1].1.duration_since(events[k].1);
            assert!(
                waited >= Duration::from_millis(wait_ms),
                "try {k}: {waited:?}"
            );
        }
    }
    one_camera_at_a_time(&world);
    world.stuck.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
}

#[test]
fn new_monitors_during_a_read_that_never_returns_keep_the_camera() {
    let (gaze, control, world, _file) = start_timed("stuck-monitors", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    // The frame it asked for will come to the read after the wake, held
    // there.
    world.stuck.store(false, Ordering::SeqCst);
    world.hang.store(true, Ordering::SeqCst);
    let woken = world.woken.load(Ordering::SeqCst);
    control.set_monitors(renumbered(10));
    // The wait ends, the tracker is made anew, and the next read waits for
    // that frame. The camera stays open.
    until("the wait ended", || {
        world.woken.load(Ordering::SeqCst) > woken
    });
    until("the next read held", || world.held.load(Ordering::SeqCst));
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
    assert_eq!(world.closes.load(Ordering::SeqCst), 0);
    // A frame asked for before the change gives no estimate for the new
    // monitors (D-071).
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the frame asked for before the change", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    until("the read after it held", || {
        world.held.load(Ordering::SeqCst)
    });
    let tag = gaze.shared.slot.read().map(|(_, tag)| tag);
    assert_ne!(tag, Some(gaze.shared.generation()), "an estimate from it");
    assert_eq!(gaze.current(), None);
    world.hang.store(false, Ordering::SeqCst);
    until("the new number", || {
        gaze.current().is_some_and(|e| e.monitor == MonitorId(16))
    });
}

/// Runs `then` once, at the top of the first pass of the read loop where
/// `when` holds.
struct BetweenReads {
    when: Box<dyn Fn() -> bool + Send + Sync>,
    then: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    done: AtomicBool,
}

impl BetweenReads {
    fn new(
        when: impl Fn() -> bool + Send + Sync + 'static,
        then: impl FnOnce() + Send + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            when: Box::new(when),
            then: Mutex::new(Some(Box::new(then))),
            done: AtomicBool::new(false),
        })
    }

    /// Runs it at the top of each pass of `gaze`'s read loop.
    fn hook(self: &Arc<Self>, gaze: &Gaze) {
        lock(&gaze.shared.control).between_reads = Some(Arc::clone(self) as Arc<dyn Wake>);
    }
}

impl std::fmt::Debug for BetweenReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BetweenReads")
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl Wake for BetweenReads {
    fn wake(&self) {
        if !(self.when)() {
            return;
        }
        let then = lock(&self.then).take();
        if let Some(then) = then {
            then();
            self.done.store(true, Ordering::SeqCst);
        }
    }
}

#[test]
fn a_frame_asked_for_between_two_changes_gives_no_estimate() {
    let (gaze, control, world, _file) = start_timed("stuck-between", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // A change while a read is held: its wake is left for a later read.
    world.hang.store(true, Ordering::SeqCst);
    until("a read held", || world.held.load(Ordering::SeqCst));
    control.set_monitors(renumbered(10));
    // That read gives its frame. The next asks for one for the new
    // monitors, and the wake left ends it at once, with no frame. A second
    // change comes then, between that read and the thread's next look at
    // the control.
    let woken = world.woken.load(Ordering::SeqCst);
    let second = BetweenReads::new(
        {
            let world = Arc::clone(&world);
            move || world.woken.load(Ordering::SeqCst) > woken
        },
        {
            let world = Arc::clone(&world);
            move || {
                world.stuck.store(false, Ordering::SeqCst);
                control.set_monitors(renumbered(20));
            }
        },
    );
    second.hook(&gaze);
    world.stuck.store(true, Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the second change", || second.done.load(Ordering::SeqCst));
    // The frame asked for before it comes to the next read, and gives no
    // estimate (D-071).
    until("the next read held", || world.held.load(Ordering::SeqCst));
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the frame asked for before the second change", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    until("the read after it held", || {
        world.held.load(Ordering::SeqCst)
    });
    let tag = gaze.shared.slot.read().map(|(_, tag)| tag);
    assert_ne!(tag, Some(gaze.shared.generation()), "an estimate from it");
    assert_eq!(gaze.current(), None);
    world.hang.store(false, Ordering::SeqCst);
    until("the second number", || {
        gaze.current().is_some_and(|e| e.monitor == MonitorId(26))
    });
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn a_refused_frame_asked_for_before_a_change_sets_nothing() {
    let (gaze, control, world, _file) = start_timed("stuck-refused", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    // The frame asked for comes after new monitors, and fails the check.
    world.stuck.store(false, Ordering::SeqCst);
    world.hang.store(true, Ordering::SeqCst);
    world.short.store(true, Ordering::SeqCst);
    let woken = world.woken.load(Ordering::SeqCst);
    control.set_monitors(renumbered(10));
    until("the wait ended", || {
        world.woken.load(Ordering::SeqCst) > woken
    });
    until("the next read held", || world.held.load(Ordering::SeqCst));
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the refused frame", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    until("the read after it held", || {
        world.held.load(Ordering::SeqCst)
    });
    // It says nothing of the face now: no No face (D-071).
    assert_eq!(gaze.status(), GazeStatus::Tracking);
    world.short.store(false, Ordering::SeqCst);
    world.hang.store(false, Ordering::SeqCst);
    until("the new number", || {
        gaze.current().is_some_and(|e| e.monitor == MonitorId(16))
    });
}

#[test]
fn a_failed_frame_asked_for_before_an_off_and_on_doesnt_delay_the_open() {
    let timing = Timing {
        retry_first: Duration::from_secs(60),
        retry_max: Duration::from_secs(60),
        ..NO_STALL
    };
    let (gaze, control, world, _file) = start_timed("stuck-failed", timing);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    // Off and on, which the thread sees together: the read stays after
    // the wake has ended its wait.
    world.wake_gate.store(true, Ordering::SeqCst);
    control.set_on(false);
    control.set_on(true);
    // The frame asked for before the off fails; the next open waits.
    world.stuck.store(false, Ordering::SeqCst);
    world.failing.store(true, Ordering::SeqCst);
    world.open_gate.store(true, Ordering::SeqCst);
    world.wake_gate.store(false, Ordering::SeqCst);
    // The failure was the old activation's: the camera opens again at
    // once, not after the minute's back-off, and this one isn't Lost
    // (D-071).
    until("the next open", || world.opening.load(Ordering::SeqCst));
    assert_eq!(world.closes.load(Ordering::SeqCst), 1);
    assert!(!lost_now(&gaze));
    world.failing.store(false, Ordering::SeqCst);
    world.open_gate.store(false, Ordering::SeqCst);
    until("tracking again", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
}

#[test]
fn a_frame_asked_for_after_an_empty_answer_and_a_change_gives_an_estimate() {
    let (gaze, control, world, _file) = start_timed("empty-then-change", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // A read answered with no frame: the frame it asked for won't come.
    world.hang.store(true, Ordering::SeqCst);
    until("a read held", || world.held.load(Ordering::SeqCst));
    world.empty.store(true, Ordering::SeqCst);
    // New monitors between that read and the next, which asks afresh.
    let change = BetweenReads::new(|| true, {
        let world = Arc::clone(&world);
        move || {
            world.empty.store(false, Ordering::SeqCst);
            control.set_monitors(renumbered(10));
        }
    });
    change.hook(&gaze);
    *lock(&world.passes) = 1;
    until("the change", || change.done.load(Ordering::SeqCst));
    until("the next read held", || world.held.load(Ordering::SeqCst));
    // Its frame was asked for after the change: an estimate for the new
    // monitors at once (D-071).
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) = 1;
    until("the frame asked for after the change", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    until("the read after it held", || {
        world.held.load(Ordering::SeqCst)
    });
    let now = gaze.shared.generation();
    let read = gaze.shared.slot.read();
    assert!(
        read.as_ref()
            .is_some_and(|(e, tag)| *tag == now && e.monitor == MonitorId(16)),
        "{read:?}"
    );
    world.hang.store(false, Ordering::SeqCst);
}

#[test]
fn a_timeout_on_a_frame_asked_for_before_an_off_and_on_doesnt_delay_the_open() {
    // A second's stall, so the off and on come well before it.
    let timing = Timing {
        stall: Duration::from_secs(1),
        retry_first: Duration::from_secs(60),
        retry_max: Duration::from_secs(60),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("stuck-timeout", timing);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    // Off and on, which the thread sees together, before the stall: the
    // next read's time runs out on the frame asked for before them.
    world.wake_gate.store(true, Ordering::SeqCst);
    control.set_on(false);
    control.set_on(true);
    world.open_gate.store(true, Ordering::SeqCst);
    world.wake_gate.store(false, Ordering::SeqCst);
    // The stall was the old activation's: the camera opens again at once,
    // not after the minute's back-off, and this one isn't Lost (D-071).
    until("the next open", || world.opening.load(Ordering::SeqCst));
    assert_eq!(world.closes.load(Ordering::SeqCst), 1);
    assert!(!lost_now(&gaze));
    world.stuck.store(false, Ordering::SeqCst);
    world.open_gate.store(false, Ordering::SeqCst);
    until("tracking again", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
}

#[test]
fn a_frame_come_by_the_stall_counts_when_new_monitors_end_the_read() {
    // A second's stall, so the wake comes well before it.
    let timing = Timing {
        stall: Duration::from_secs(1),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("stuck-come", timing);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    // New monitors end the wait, and the frame asked for comes just after.
    // The thread looks only once the stall's time is up.
    world.wake_gate.store(true, Ordering::SeqCst);
    control.set_monitors(renumbered(10));
    let queue = lock(&world.queue).clone().expect("an open camera");
    queue.put(());
    sleep(timing.stall);
    let delivered = world.delivered.load(Ordering::SeqCst);
    let progress = gaze.shared.progress.load(Ordering::SeqCst);
    world.wake_gate.store(false, Ordering::SeqCst);
    // The read the change ended makes no stall: the next takes the frame,
    // which keeps the camera open but gives no estimate for the new
    // monitors (D-071). The watchdog shows Lost until the thread counts
    // the frame as its progress, after the camera has lent it.
    until("the frame that came, counted", || {
        world.delivered.load(Ordering::SeqCst) > delivered
            && gaze.shared.progress.load(Ordering::SeqCst) > progress
    });
    assert_eq!(world.closes.load(Ordering::SeqCst), 0);
    assert_ne!(gaze.status(), GazeStatus::Lost);
    // Frames come again, also to a read already waiting.
    world.stuck.store(false, Ordering::SeqCst);
    queue.put(());
    until("the new number", || {
        gaze.current().is_some_and(|e| e.monitor == MonitorId(16))
    });
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn a_frame_come_by_the_stall_counts_when_a_left_wake_ends_the_read() {
    let timing = Timing {
        stall: Duration::from_secs(1),
        ..TIMING
    };
    let (gaze, control, world, _file) = start_timed("left-wake-come", timing);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    // Between two reads: new monitors, whose wake is left for the next
    // read, and the frame that read will ask for, come already. The thread
    // goes on only once the stall's time is up.
    let change = BetweenReads::new(|| true, {
        let world = Arc::clone(&world);
        move || {
            world.stuck.store(true, Ordering::SeqCst);
            control.set_monitors(renumbered(10));
            let queue = lock(&world.queue).clone().expect("an open camera");
            queue.put(());
            sleep(timing.stall);
        }
    });
    change.hook(&gaze);
    until("the change", || change.done.load(Ordering::SeqCst));
    // The read the left wake ended makes no stall: the next takes the
    // frame, asked for after the change, and the camera stays open
    // (D-071).
    until("an estimate for the new monitors", || {
        let now = gaze.shared.generation();
        gaze.shared
            .slot
            .read()
            .is_some_and(|(e, tag)| tag == now && e.monitor == MonitorId(16))
    });
    assert_eq!(world.closes.load(Ordering::SeqCst), 0);
    world.stuck.store(false, Ordering::SeqCst);
    let queue = lock(&world.queue).clone().expect("an open camera");
    queue.put(());
    until("tracking again", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn a_close_that_hangs_keeps_another_camera_from_opening() {
    let (gaze, control, world, _file) = start("stuck-close");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    world.close_gate.store(true, Ordering::SeqCst);
    stick(&world);
    control.set_on(false);
    until("closing", || world.closing.load(Ordering::SeqCst));
    assert_eq!(gaze.status(), GazeStatus::Off);
    // On again while the old camera is still held: no second one opens,
    // and the stall's watchdog says Lost.
    control.set_on(true);
    assert_eq!(gaze.status(), GazeStatus::Starting, "at once");
    until("lost", || gaze.status() == GazeStatus::Lost);
    sleep(Duration::from_millis(100));
    assert_eq!(world.opens.load(Ordering::SeqCst), 1);
    assert!(world.open_now.load(Ordering::SeqCst), "still held");
    // The close returns: the camera opens again.
    world.stuck.store(false, Ordering::SeqCst);
    world.close_gate.store(false, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
    assert_eq!(world.opens.load(Ordering::SeqCst), 2);
    one_camera_at_a_time(&world);
}

#[test]
fn dropping_the_source_during_a_read_that_never_returns_closes_the_camera() {
    let (gaze, control, world, _file) = start_timed("stuck-drop", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    stick(&world);
    let t = Instant::now();
    drop(gaze);
    // Within the join's 5 s, and well before it.
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert!(!world.open_now.load(Ordering::SeqCst));
    assert_eq!(world.closes.load(Ordering::SeqCst), 1);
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
    assert!(r.estimate().is_some(), "{r:?}");
    assert_eq!(r.why_none(), None);
    // Reads stop: the last estimate stays, too old to use.
    world.hang.store(true, Ordering::SeqCst);
    until("stale", || {
        gaze.read().why_none() == Some(crate::NoEstimate::Stale)
    });
    assert!(gaze.read().newest.any().is_some());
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
        let both = r.status == GazeStatus::Tracking && r.newest.any().is_some();
        *seen.borrow_mut() = Some(r);
        both
    });
    let r = seen.into_inner().unwrap();
    assert_eq!(r.estimate(), None);
    assert_eq!(r.why_none(), Some(crate::NoEstimate::Unsure));
    assert_eq!(r.newest.any().map(|e| e.monitor), Some(MonitorId(6)));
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
        panicked: AtomicBool::new(false),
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
        (GazeStatus::NoFace, crate::Newest::Refused(e), None)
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

/// Has the models panic on the next frame, and waits until the camera is
/// closing, which it does for as long as `close_gate` is set.
fn panic_now<'a>(gaze: &Gaze, world: &'a World) -> Gate<'a> {
    assert!(!gaze.panicked());
    world.close_gate.store(true, Ordering::SeqCst);
    let gate = Gate(&world.close_gate);
    world.models_panic.store(true, Ordering::SeqCst);
    until("closing", || world.closing.load(Ordering::SeqCst));
    // Its camera is still open, so no other thread should open it yet.
    assert!(!gaze.panicked());
    gate
}

#[test]
fn a_panic_is_told_at_once_and_leaves_nothing_to_wait_for() {
    // No stall during the test: nothing but the panic says Lost.
    let (gaze, control, world, _file) = start_timed("panic", NO_STALL);
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    let reader = gaze.reader();
    let closing = panic_now(&gaze, &world);
    assert_eq!(reader.status(), GazeStatus::Lost);
    assert_eq!(reader.read().newest, crate::Newest::None);
    // Nor does it look as if it starts, once a pause has ended.
    control.set_paused(true);
    assert_eq!(reader.status(), GazeStatus::Paused);
    control.set_paused(false);
    assert_eq!(reader.status(), GazeStatus::Lost);
    drop(closing);
    until("the thread's end", || gaze.panicked());
    // Its camera closed, so another thread can open it.
    assert!(!world.open_now.load(Ordering::SeqCst));
    assert_eq!(world.closes.load(Ordering::SeqCst), 1);
    // The join's limit is 5 s.
    let t = Instant::now();
    drop(gaze);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert_eq!(reader.status(), GazeStatus::Off);
}

/// The app starts another thread with the same settings (D-dpway).
#[test]
fn the_thread_after_a_panic_keeps_to_the_calibrations_camera() {
    let (gaze, control, world, file) = start("panic-again");
    // "auto" would take the external one for a new calibration.
    world.own_too.store(true, Ordering::SeqCst);
    file.write(&calibration(OWN));
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    drop(panic_now(&gaze, &world));
    until("the thread's end", || gaze.panicked());
    world.models_panic.store(false, Ordering::SeqCst);
    let again = || {
        let platform = FakePlatform(Arc::clone(&world));
        let gaze = Gaze::spawn(move || platform, GazeConfig::new(file.0.clone()), TIMING).unwrap();
        gaze.control().set_monitors(monitors());
        gaze.control().set_on(true);
        gaze
    };
    let gaze = again();
    until("tracking", || tracking(&gaze));
    assert_eq!(*lock(&world.opened), [OWN, OWN]);
    drop(gaze);
    // Unplugged meanwhile: it is waited for, and the other one isn't read.
    world.own_too.store(false, Ordering::SeqCst);
    let gaze = again();
    until("lost", || gaze.status() == GazeStatus::Lost);
    world.own_too.store(true, Ordering::SeqCst);
    until("tracking", || tracking(&gaze));
    assert_eq!(*lock(&world.opened), [OWN, OWN, OWN]);
}

#[test]
fn a_panic_before_the_camera_is_looked_for_is_told_too() {
    let make = || -> FakePlatform { panic!("the test's panic") };
    let config = GazeConfig::new(PathBuf::from("none.json"));
    let gaze = Gaze::spawn(make, config, TIMING).unwrap();
    until("the thread's end", || gaze.panicked());
    gaze.control().set_on(true);
    assert_eq!(gaze.status(), GazeStatus::Lost);
    let t = Instant::now();
    drop(gaze);
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}

#[test]
fn only_a_panic_ends_the_thread_before_its_source_is_dropped() {
    let (gaze, control, world, _file) = start("no-panic");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    control.set_paused(true);
    until("closed", || world.closes.load(Ordering::SeqCst) == 1);
    // Before the pause ends: the other way round, the gaze thread may run in
    // between, find the camera and open it, and then it is never lost.
    world.unplugged.store(true, Ordering::SeqCst);
    control.set_paused(false);
    until("lost", || gaze.status() == GazeStatus::Lost);
    control.set_on(false);
    sleep(Duration::from_millis(50));
    assert!(!gaze.panicked());
}

#[test]
fn a_calibration_hears_of_a_panic_before_the_camera_closes() {
    let (gaze, control, world, _file) = start("calibrate-panic");
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 1);
    let closing = panic_now(&gaze, &world);
    let lost = CalibrationEvent::Lost("part of Hootkey stopped working".to_owned());
    assert_eq!(rx.try_iter().last(), Some(lost.clone()));
    // One started during the close hears of it too.
    let (tx, rx) = channel();
    control.calibrate(tx);
    drop(closing);
    until("the thread's end", || gaze.panicked());
    assert_eq!(rx.try_iter().last(), Some(lost));
}

/// Clears a gate of the fake camera's when dropped. Made after the
/// [`Gaze`], it drops first, so an assertion that fails with the gate set
/// doesn't leave the thread held in it while the test unwinds.
struct Gate<'a>(&'a AtomicBool);

impl Drop for Gate<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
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

/// The fake platform, with a reader that says its points are Vision's.
struct VisionPlatform(FakePlatform);

struct AsVision(ByPoints<FakeModels>);

impl HeadReader<FakeCamera> for AsVision {
    const FACE_POINTS: FacePoints = FacePoints::Vision;

    fn usable(&self, frame: &Frame<'_>) -> bool {
        HeadReader::<FakeCamera>::usable(&self.0, frame)
    }

    fn read(&mut self, frame: &Frame<'_>) -> Result<Option<Pose>, ModelError> {
        HeadReader::<FakeCamera>::read(&mut self.0, frame)
    }

    fn searched(&self) -> bool {
        HeadReader::<FakeCamera>::searched(&self.0)
    }

    fn reset(&mut self) {
        HeadReader::<FakeCamera>::reset(&mut self.0);
    }
}

impl Platform for VisionPlatform {
    type Camera = FakeCamera;
    type Reader = AsVision;

    fn camera(&mut self, choice: &str, calibrated: Option<&str>) -> Result<CameraInfo, NoCamera> {
        self.0.camera(choice, calibrated)
    }

    fn open(&mut self, camera: &CameraInfo) -> Result<FakeCamera, CameraError> {
        self.0.open(camera)
    }

    fn load_reader(&mut self) -> Result<AsVision, ModelError> {
        self.0.load_reader().map(AsVision)
    }

    fn monitor_device(&mut self, m: &Monitor) -> Option<String> {
        self.0.monitor_device(m)
    }
}

/// [`start`] on [`VisionPlatform`], with a calibration on Vision's points.
fn start_vision(name: &str) -> (Gaze, GazeControl, File) {
    let file = File::new(name);
    file.write(&on_vision());
    let world = Arc::new(World::default());
    *lock(&world.yaw) = Some(0.0);
    let platform = move || VisionPlatform(FakePlatform(world));
    let gaze = Gaze::spawn(platform, GazeConfig::new(file.0.clone()), TIMING).unwrap();
    let control = gaze.control();
    control.set_monitors(monitors());
    (gaze, control, file)
}

fn on_vision() -> Calibration {
    Calibration {
        face_points: FacePoints::Vision,
        ..calibration(CAMERA)
    }
}

#[test]
fn a_reader_on_visions_points_takes_a_calibration_on_them() {
    let (gaze, control, file) = start_vision("vision-tracks");
    control.set_on(true);
    until("tracking", || tracking(&gaze));
    file.write(&calibration(CAMERA));
    control.reload_calibration();
    until("uncalibrated", || gaze.status() == GazeStatus::Uncalibrated);
    // The file's check too.
    let config = GazeConfig::new(file.0.clone());
    let check = || {
        let today = || Some(calibration(CAMERA).monitors);
        check_file::<VisionPlatform>(&config, today, |_| Ok(CameraNow::Reads(CAMERA.into())))
    };
    assert_eq!(
        check(),
        Check::Unusable("the calibration was made on other points of the face".into())
    );
    file.write(&on_vision());
    assert_eq!(check(), Check::Fits);
}

#[test]
fn calibrating_says_whose_points_the_reader_has() {
    let (_gaze, control, _file) = start_vision("vision-points");
    let (tx, rx) = channel();
    control.calibrate(tx);
    let got = events(&rx, 1);
    assert!(
        matches!(
            got[0],
            CalibrationEvent::Opened {
                face_points: FacePoints::Vision,
                ..
            }
        ),
        "{got:?}"
    );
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
            name: "HD Pro Webcam C920".into(),
            face_points: FacePoints::Facemap,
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
    // Paused before it is switched on: the other way round, the gaze thread
    // may run in between and open the camera, once more than counted below.
    control.set_paused(true);
    control.set_input_idle(Duration::from_secs(600));
    control.set_on(true);
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 2);
    // Each resume opens the camera again, and its frames come from that
    // open: the first event after the resume says so, as nothing read
    // before the pause is left.
    let resumed = |opens: u32| {
        let got = events(&rx, 2);
        assert!(matches!(got[0], CalibrationEvent::Opened { .. }), "{got:?}");
        assert_eq!(world.opens.load(Ordering::SeqCst), opens);
    };
    control.set_locked(true);
    assert_eq!(gaze.status(), GazeStatus::Paused);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    while rx.try_recv().is_ok() {}
    control.set_locked(false);
    resumed(2);
    control.set_asleep(true);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    while rx.try_recv().is_ok() {}
    control.set_asleep(false);
    resumed(3);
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
    let _gate = Gate(&world.hang);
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
fn a_paused_calibration_gets_no_frame_from_a_read_under_way() {
    let (_gaze, control, world, _file) = start("calibrate-paused-frame");
    let _gate = Gate(&world.hang);
    let (tx, rx) = channel();
    control.calibrate(tx);
    events(&rx, 1);
    // A read is under way when the lock pauses the calibration.
    world.hang.store(true, Ordering::SeqCst);
    until("held", || world.held.load(Ordering::SeqCst));
    control.set_locked(true);
    while rx.try_recv().is_ok() {}
    let delivered = world.delivered.load(Ordering::SeqCst);
    *lock(&world.passes) += 1;
    until("the held frame", || {
        world.delivered.load(Ordering::SeqCst) > delivered
    });
    world.hang.store(false, Ordering::SeqCst);
    until("closed", || !world.open_now.load(Ordering::SeqCst));
    // Its frame went nowhere, though the calibration goes on.
    let left: Vec<_> = rx.try_iter().collect();
    assert!(
        !left
            .iter()
            .any(|e| matches!(e, CalibrationEvent::Frame { .. })),
        "{left:?}"
    );
    control.set_locked(false);
    events(&rx, 2);
    control.end_calibration();
}

#[test]
fn a_calibration_hears_of_a_lost_camera_before_it_closes() {
    let (_gaze, control, world, _file) = start("calibrate-lost-early");
    let _gate = Gate(&world.close_gate);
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
    assert_eq!(why, "HD Pro Webcam C920: another app is using the camera");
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
        one_monitor: true,
        paused: true,
        locked: true,
        asleep: true,
        low_power: true,
        hot: true,
        idle: true,
        ..base
    };
    assert_eq!(want(&all), Want::Paused(Pause::OneMonitor));
    assert_eq!(
        want(&Inputs {
            one_monitor: false,
            ..all
        }),
        Want::Paused(Pause::Hints)
    );
    assert_eq!(want(&Inputs { on: false, ..all }), Want::Off);
    assert_eq!(
        want(&Inputs { idle: true, ..base }),
        Want::Paused(Pause::Idle)
    );
    assert_eq!(
        want(&Inputs {
            low_power: true,
            ..base
        }),
        Want::Paused(Pause::LowPower)
    );
    assert_eq!(
        want(&Inputs { hot: true, ..base }),
        Want::Paused(Pause::Hot)
    );
    // Calibrating goes through off, the hints' pause, Low Power Mode, heat and
    // idle; not the lock or sleep.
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
    for &s in STATUSES {
        assert_eq!(status_of(status_code(s)), Some(s));
        assert!(!status_name(s).is_empty());
    }
    let codes = (0..=u8::MAX).filter(|&c| status_of(c).is_some());
    assert_eq!(codes.count(), STATUSES.len(), "no other number is one's");
}
