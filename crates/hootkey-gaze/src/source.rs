// SPDX-License-Identifier: GPL-3.0-or-later
//! The gaze thread (M4, "How it works"). It owns the camera: it reads a
//! frame at 5 fps, has the system read the head's pose in it
//! ([`HeadReader`]), picks the monitor ([`Tracker`]) and publishes the
//! estimate in a lock-free slot ([`Slot`]). Each frame is dropped when the
//! next comes.
//!
//! The camera and what reads the head come through [`Platform`], so this
//! file has no system calls and is tested everywhere with fakes. `win` and
//! `mac` give the real ones.
//!
//! - **Off,** the default: the camera is never opened, and the models are
//!   let go.
//! - **Paused** from the tray or the menu, while the hints can't run,
//!   while the session is locked or asleep, and after [`Timing::idle`]
//!   without input. The app tells [`GazeControl`]. On the Mac, while the
//!   displays are asleep, and also in Low Power Mode and while it is hot
//!   (M4's open question 11). A read waiting for a frame is ended at once,
//!   and the camera closed (D-071): within the close, after the models if
//!   they are on a frame.
//! - **Paused with one monitor** too, as when a laptop leaves the desk
//!   (M4's step 12): there is nothing to choose between, so the camera isn't
//!   even looked for. Back at the desk, the calibration fits again.
//! - **Uncalibrated:** no `gaze.json` for this camera and these monitors,
//!   or one made on the other system's points of the face. The camera isn't
//!   opened, so its light stays off, until a calibration
//!   is there ([`GazeControl::reload_calibration`]). One made with another
//!   camera is compared again every [`Timing::look_again`]: a webcam's ID can
//!   change with its USB port, and change back.
//! - **Calibrating** (M4's step 6): the camera is read without a
//!   calibration, whether gaze is on or not, and each frame's pose goes to
//!   the calibration's channel ([`GazeControl::calibrate`]). No estimate is
//!   published. The session's lock and sleep still pause it.
//! - **Lost:** no camera matches, or on Windows the calibration's isn't
//!   plugged in with `"auto"` (D-rfmhg); it can't be opened, another app is
//!   reading it (D-063), a read fails, or the models don't load. Or
//!   `gaze.json` is there and can't be read just now, as while another
//!   program holds it: the camera isn't opened for that. Tried again after
//!   [`Timing::retry_first`], doubling up to [`Timing::retry_max`]. A read
//!   that gives no frame for [`Timing::stall`] is ended, and the camera
//!   closed and tried again. A close that hangs holds the thread: no other
//!   camera is opened, and on shows Lost after the stall (D-071).
//! - **A panic** ends the thread. It reads Lost from then on, and a running
//!   calibration is told, both before the camera closes. Nothing tries again
//!   here: once the thread has ended, [`Gaze::panicked`] says so, and the app
//!   starts another.
//! - While off, paused or uncalibrated the thread waits on a condition
//!   variable with no timeout: it uses no cycles until something changes.
//!   Only for another camera's calibration it wakes to look again.
//! - **Once a minute,** while it is awake, a line in `hootkey.log`: frames
//!   read, faces found, ms per frame at p50 and p95, and the state; and
//!   one more when it goes to sleep. Counts and times only, never pixels.

#![forbid(unsafe_code)]

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use hootkey_core::{Monitor, MonitorId, Timestamp};
use thiserror::Error;

use crate::calibration::{
    CalibratedMonitor, Calibration, Change, Check, FacePoints, FileError, calibrated_monitor,
};
use crate::camera::{AUTO, Camera, CameraError, CameraInfo, CameraNow, NoCamera};
use crate::flow::{CalibrationEvent, MONITOR};
use crate::pose::Pose;
use crate::slot::Slot;
use crate::stats::{Every, Minute};
use crate::track::{Tracker, Tuning};
use crate::{GazeEstimate, GazeRead, GazeSource, GazeStatus, Newest};

/// The camera's assumed field of view across, degrees (D-066). The
/// calibration file's version changes with it (D-067). Windows reads it
/// across its 640×480 frames. The Mac reads it across a 4:3 picture as high
/// as the frame (`Camera::from_height`), so a 1280×720 frame is 75.2° across.
pub const HFOV_DEG: f64 = 60.0;

/// Why a frame couldn't be read, or what reads the head didn't load.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct ModelError(pub String);

/// What the gaze thread needs from the system.
pub trait Platform {
    type Camera: Camera;
    type Reader: HeadReader<Self::Camera>;

    /// The camera to read for `choice`, the config's `camera`, of those the
    /// system lists now. `calibrated` is the ID of the camera the
    /// calibration was made with; None while calibrating, or without one
    /// that can be used. On Windows, `"auto"` keeps to it (D-rfmhg).
    fn camera(&mut self, choice: &str, calibrated: Option<&str>) -> Result<CameraInfo, NoCamera>;

    /// Opens a camera: on Windows at the size and rate gaze reads; on the
    /// Mac as `mac_camera::Sharing` decides, which may leave the camera as
    /// another app set it.
    fn open(&mut self, camera: &CameraInfo) -> Result<Self::Camera, CameraError>;

    /// Loads what reads the head. It is kept while gaze is on, also while
    /// the camera is closed.
    fn load_reader(&mut self) -> Result<Self::Reader, ModelError>;

    /// The monitor's stable device ID (D-068), or None if it has none.
    fn monitor_device(&mut self, monitor: &Monitor) -> Option<String>;
}

/// Reads the head in a camera's frames: on Windows `ByPoints`, from a face
/// model's 68 points, and on the Mac `ByVision`, from Apple's.
pub trait HeadReader<C: Camera> {
    /// Where its points on the face come from. Only a calibration made on
    /// the same fits.
    const FACE_POINTS: FacePoints;

    /// Whether the frame is whole. One that isn't is never read.
    fn usable(&self, frame: &C::Frame<'_>) -> bool;

    /// The head's pose in `frame`, its angles and its place; None with no
    /// usable face. It may follow the face from the last frame it read.
    fn read(&mut self, frame: &C::Frame<'_>) -> Result<Option<Pose>, ModelError>;

    /// Whether the last read looked for a face in the whole frame, even if
    /// it then failed. For the log.
    fn searched(&self) -> bool;

    /// Forgets the face: the next read looks for one afresh.
    fn reset(&mut self);
}

/// The source's settings. Step 7's config fills them.
#[derive(Clone, Debug, PartialEq)]
pub struct GazeConfig {
    /// The camera: its device ID, or a part of its name, ignoring case. On
    /// Windows, `"auto"` lets Hootkey pick it (D-rfmhg); on the Mac,
    /// `"built-in"` is the Mac's own camera.
    pub camera: String,
    /// The calibration file, `gaze.json` in the app's folder.
    pub calibration: PathBuf,
    pub tuning: Tuning,
}

impl GazeConfig {
    /// Windows' default. The Mac's app gives its own.
    pub const DEFAULT_CAMERA: &'static str = AUTO;

    pub fn new(calibration: PathBuf) -> Self {
        Self {
            camera: Self::DEFAULT_CAMERA.to_owned(),
            calibration,
            tuning: Tuning::START,
        }
    }
}

/// Why a calibration of the other system's isn't used here.
const OTHER_POINTS: &str = "the calibration was made on other points of the face";

/// `P`'s calibration file against the monitors plugged in, as `monitors`
/// gives them, and the camera gaze would read today, which `camera` looks up
/// from the ID of the calibration's. Both are only asked when there is a file
/// that can be used. A list of cameras that fails is [`Check::Unchecked`],
/// not an unplugged camera.
pub(crate) fn check_file<P: Platform>(
    config: &GazeConfig,
    monitors: impl FnOnce() -> Option<Vec<CalibratedMonitor>>,
    camera: impl FnOnce(&str) -> Result<CameraNow, String>,
) -> Check {
    let calibration = match Calibration::load(&config.calibration) {
        Ok(None) => return Check::Missing,
        Ok(Some(c)) => c,
        Err(e) => return Check::Unusable(e.to_string()),
    };
    if calibration.face_points != <P::Reader as HeadReader<P::Camera>>::FACE_POINTS {
        return Check::Unusable(OTHER_POINTS.to_owned());
    }
    // A monitor without a device ID is a change, not left out: the rest
    // could match while it is one the calibration never saw.
    let Some(now) = monitors() else {
        return Check::Changed(Change::Monitors);
    };
    // Without the camera, the monitors and the file still count first.
    let without = |fits: Check| match calibration.check_setup(None, &now) {
        Check::Fits => fits,
        other => other,
    };
    match camera(&calibration.camera) {
        Ok(CameraNow::Reads(id)) => calibration.check_setup(Some(&id), &now),
        Ok(CameraNow::Unplugged) => without(Check::Fits),
        #[cfg(any(windows, test))]
        Ok(CameraNow::OthersOnly) => without(Check::Changed(Change::CameraGone)),
        Err(why) => without(Check::Unchecked(format!(
            "the cameras couldn't be listed: {why}"
        ))),
    }
}

/// When gaze pauses and tries again (D-068).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// Without input this long, gaze pauses (M4's open question 4).
    pub idle: Duration,
    /// The first wait before trying a lost camera again; each failure
    /// doubles it, up to `retry_max`.
    pub retry_first: Duration,
    pub retry_max: Duration,
    /// How often the cameras are listed again while the calibration is another
    /// camera's. None is opened for it.
    pub look_again: Duration,
    /// A camera that gives no usable frame this long is lost: the read is
    /// ended, and the camera closed and tried again.
    pub stall: Duration,
    /// The log line's period.
    pub log_every: Duration,
    /// The models run on a frame this often, for a camera faster than
    /// 5 fps: see [`Cadence`].
    pub frame_gap: Duration,
    /// How long dropping a [`Gaze`] waits for its thread to end.
    pub join: Duration,
}

impl Timing {
    pub const DEFAULT: Self = Self {
        idle: Duration::from_secs(5 * 60),
        retry_first: Duration::from_secs(2),
        retry_max: Duration::from_secs(60),
        look_again: Duration::from_secs(60),
        stall: Duration::from_secs(3),
        log_every: Duration::from_secs(60),
        frame_gap: Duration::from_millis(200),
        join: Duration::from_secs(2),
    };
}

/// Which frames the models run on: one every period, on a schedule, so a
/// 30 fps camera averages 5 a second too. The first frame within half a
/// frame's time of when one is due is taken, or within a quarter period if
/// that is longer: at 7.5 fps, 133 and 267 ms after the last by turns. A
/// camera set to no more than one frame a period isn't scheduled: each of
/// its frames is taken, whatever its jitter.
#[derive(Debug)]
pub(crate) struct Cadence {
    every: Duration,
    /// How long before it is due a frame is taken.
    early: Duration,
    due: Option<Instant>,
}

impl Cadence {
    /// For a camera whose rate isn't known: a frame up to a quarter period
    /// early is taken, as for one at 10 fps or more.
    pub(crate) fn new(every: Duration) -> Self {
        Self {
            every,
            early: every / 4,
            due: None,
        }
    }

    /// For a camera set to `fps`.
    fn for_camera(every: Duration, fps: Option<f64>) -> Self {
        let Some(fps) = fps.filter(|f| *f > 0.0) else {
            return Self::new(every);
        };
        // 1% over, for a rate Media Foundation gives as a ratio.
        if fps * every.as_secs_f64() <= 1.01 {
            return Self::new(Duration::ZERO);
        }
        // With more than half a frame's time to go, the next frame is
        // nearer. A quarter period at least, for the jitter of a camera
        // that gives fewer frames than it is set to.
        let frame = Duration::from_secs_f64(1.0 / fps);
        let scheduled = Self::new(every);
        Self {
            early: scheduled.early.max(frame / 2),
            ..scheduled
        }
    }

    /// Whether the models run on a frame read at `now`.
    pub(crate) fn take(&mut self, now: Instant) -> bool {
        if self.due.is_some_and(|due| now + self.early < due) {
            return false;
        }
        // The next is due a period after this one was. The frame after one
        // just too early is as late as that one was early, and a quarter
        // period more is for jitter. A frame that needs some of that moves
        // the schedule along: if it stayed halfway between two frames,
        // jitter would pick the one before or after each due time. A frame
        // later still starts the schedule anew from itself, so the frames
        // after it don't come in a burst.
        let late = self.early + self.every / 4;
        let next = now + self.every;
        self.due = Some(match self.due {
            Some(due) if now <= due + late => (due + self.every).max(next - self.early),
            _ => next,
        });
        true
    }
}

/// Why gaze is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pause {
    /// Only one monitor is known: gaze needs two to choose between.
    OneMonitor,
    /// From the tray or the menu, or the hints can't run.
    Hints,
    Locked,
    Asleep,
    /// Low Power Mode, on the Mac.
    LowPower,
    /// The Mac's thermal state is serious or critical.
    Hot,
    Idle,
}

impl Pause {
    fn words(self) -> String {
        match self {
            Self::OneMonitor => format!("only one {MONITOR}"),
            Self::Hints => "the hints are paused or stopped".into(),
            Self::Locked => "the session is locked".into(),
            Self::Asleep if cfg!(target_os = "macos") => "the displays are asleep".into(),
            Self::Asleep => "the computer is going to sleep".into(),
            Self::LowPower => "Low Power Mode is on".into(),
            Self::Hot => "the computer is hot".into(),
            Self::Idle => "no input for 5 minutes".into(),
        }
    }
}

/// What the app has told the source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Inputs {
    on: bool,
    /// Exactly one monitor is known. None, before the app has said, isn't
    /// one: the calibration then says that they aren't known yet.
    one_monitor: bool,
    paused: bool,
    locked: bool,
    asleep: bool,
    low_power: bool,
    hot: bool,
    idle: bool,
    calibrating: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    Off,
    Paused(Pause),
    Run,
    Calibrate,
}

fn want(i: &Inputs) -> Want {
    // The user asked to calibrate: the camera is read whether gaze is on
    // or not, through the hints' pause, Low Power Mode, heat and the idle
    // one. Not while the session is locked or the computer sleeps. The
    // apps don't start the dots with one monitor, and a calibration that
    // is running when one goes ends with the hints that it is drawn on.
    if i.calibrating {
        return if i.locked {
            Want::Paused(Pause::Locked)
        } else if i.asleep {
            Want::Paused(Pause::Asleep)
        } else {
            Want::Calibrate
        };
    }
    let pause = [
        (i.one_monitor, Pause::OneMonitor),
        (i.paused, Pause::Hints),
        (i.locked, Pause::Locked),
        (i.asleep, Pause::Asleep),
        (i.low_power, Pause::LowPower),
        (i.hot, Pause::Hot),
        (i.idle, Pause::Idle),
    ]
    .into_iter()
    .find_map(|(on, why)| on.then_some(why));
    match (i.on, pause) {
        (false, _) => Want::Off,
        (true, Some(why)) => Want::Paused(why),
        (true, None) => Want::Run,
    }
}

const WANT_OFF: u8 = 0;
const WANT_PAUSED: u8 = 1;
const WANT_RUN: u8 = 2;
const WANT_CALIBRATE: u8 = 3;

fn want_code(w: Want) -> u8 {
    match w {
        Want::Off => WANT_OFF,
        Want::Paused(_) => WANT_PAUSED,
        Want::Run => WANT_RUN,
        Want::Calibrate => WANT_CALIBRATE,
    }
}

/// The codes statuses cross threads as. Both ways and the test's list come
/// from this one, so that none can miss a status: one left out of it doesn't
/// build.
macro_rules! status_codes {
    ($($status:ident = $code:literal),+ $(,)?) => {
        #[cfg(test)]
        const STATUSES: &[GazeStatus] = &[$(GazeStatus::$status),+];

        fn status_code(s: GazeStatus) -> u8 {
            match s {
                $(GazeStatus::$status => $code,)+
            }
        }

        /// None for a number that is no status's code.
        fn status_of(code: u8) -> Option<GazeStatus> {
            match code {
                $($code => Some(GazeStatus::$status),)+
                _ => None,
            }
        }
    };
}

status_codes! {
    Off = 0,
    Paused = 1,
    Starting = 2,
    Uncalibrated = 3,
    NoFace = 4,
    Tracking = 5,
    Lost = 6,
}

/// The state's name in the log.
pub fn status_name(s: GazeStatus) -> &'static str {
    match s {
        GazeStatus::Off => "off",
        GazeStatus::Paused => "paused",
        GazeStatus::Starting => "starting",
        GazeStatus::Uncalibrated => "uncalibrated",
        GazeStatus::NoFace => "no face",
        GazeStatus::Tracking => "tracking",
        GazeStatus::Lost => "lost",
    }
}

/// The tracker for a calibration, if it is for this camera and these
/// monitors (`same_setup`), each with the ID it has now; else why not.
pub fn tracker_for(
    calibration: &Calibration,
    camera: &str,
    monitors: &[(MonitorId, CalibratedMonitor)],
    tuning: &Tuning,
) -> Result<Tracker, String> {
    if monitors.is_empty() {
        return Err("the monitors aren't known yet".into());
    }
    if calibration.camera != camera {
        return Err("it was made with another camera".into());
    }
    let now: Vec<CalibratedMonitor> = monitors.iter().map(|(_, m)| m.clone()).collect();
    if !calibration.same_setup(camera, &now) {
        return Err("it was made for other monitors, or they have moved".into());
    }
    let ids = calibration
        .monitors
        .iter()
        .map(|c| monitors.iter().find(|(_, m)| m == c).map(|(id, _)| *id))
        .collect::<Option<Vec<_>>>()
        .ok_or("a calibrated monitor isn't there")?;
    let classifier = calibration
        .fit()
        .map_err(|e| format!("its samples can't be fitted: {e}"))?;
    Tracker::new(classifier, ids, tuning).map_err(|e| e.to_string())
}

/// Waits after a lost camera: `first`, doubling up to `max`.
#[derive(Clone, Copy, Debug)]
pub struct Backoff {
    first: Duration,
    max: Duration,
    next: Duration,
    until: Option<Instant>,
}

impl Backoff {
    pub fn new(first: Duration, max: Duration) -> Self {
        Self {
            first,
            max,
            next: first,
            until: None,
        }
    }

    /// A try failed at `now`: the wait before the next.
    pub fn failed(&mut self, now: Instant) -> Duration {
        let wait = self.next;
        self.until = Some(now + wait);
        self.next = (wait * 2).min(self.max);
        wait
    }

    /// The camera worked, or gaze was paused: the next loss starts over.
    pub fn reset(&mut self) {
        self.next = self.first;
        self.until = None;
    }

    /// How long until the next try may be made; None if it may be now.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.until
            .map(|u| u.saturating_duration_since(now))
            .filter(|d| !d.is_zero())
    }
}

/// A calibration's channel, numbered so the thread can tell a new one
/// from the one it is sending to.
#[derive(Clone, Debug)]
struct Calibrating {
    number: u64,
    events: Sender<CalibrationEvent>,
}

#[derive(Debug, Default)]
struct Control {
    /// The open camera's [`Wake`](crate::camera::Wake), while the thread
    /// reads it: each change the thread must see ends its wait for a frame
    /// (D-071).
    waker: Option<Arc<dyn crate::camera::Wake>>,
    /// Called at the top of each pass of the read loop, before the thread
    /// looks at the control: a test makes a change there, between two
    /// reads.
    #[cfg(test)]
    between_reads: Option<Arc<dyn crate::camera::Wake>>,
    inputs: Inputs,
    monitors: Vec<Monitor>,
    calibrating: Option<Calibrating>,
    /// Calibrations started so far.
    calibrations: u64,
    stop: bool,
}

/// What the gaze thread and its handles share.
#[derive(Debug)]
struct Shared {
    control: Mutex<Control>,
    changed: Condvar,
    /// Raised, under `control`'s lock, on each change the thread must see.
    generation: AtomicU64,
    /// [`want`]'s answer, for the lock-free read.
    wanted: AtomicU8,
    /// Raised each time gaze is switched on or resumed, under `control`'s
    /// lock.
    activation: AtomicU64,
    /// When the last activation came, [`Timestamp`] nanoseconds: the
    /// watchdog's start until the thread makes progress in it.
    activated_at: AtomicU64,
    /// The thread's state, and the activation it is for: the activation
    /// shifted 8 bits up, the state's code below.
    status: AtomicU64,
    /// When the thread last read a frame or started the camera,
    /// [`Timestamp`] nanoseconds.
    progress: AtomicU64,
    /// A panic is ending the thread, or has: nothing it set holds.
    panicked: AtomicBool,
    slot: Slot,
    min_confidence: f32,
    idle_after: Duration,
    stall: Duration,
    ended: Mutex<bool>,
    ended_changed: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The control's state, as the thread reads it.
struct Snapshot {
    generation: u64,
    activation: u64,
    want: Want,
    monitors: Vec<Monitor>,
    /// The running calibration's number.
    calibrating: Option<u64>,
    stop: bool,
}

impl Shared {
    /// Applies `f`; the thread is woken if what it wants changed, or if `f`
    /// says something else it must see changed.
    /// Once the source is dropped, nothing changes it: a reader left over
    /// reads off.
    fn update(&self, f: impl FnOnce(&mut Control) -> bool) {
        let mut c = lock(&self.control);
        if c.stop {
            return;
        }
        let before = want(&c.inputs);
        let forced = f(&mut c);
        let after = want(&c.inputs);
        if forced || before != after {
            if after == Want::Run && before != Want::Run {
                self.activated_at
                    .store(Timestamp::now().0, Ordering::SeqCst);
                self.activation.fetch_add(1, Ordering::SeqCst);
            }
            self.wanted.store(want_code(after), Ordering::SeqCst);
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.changed.notify_all();
            if let Some(w) = &c.waker {
                w.wake();
            }
        }
    }

    fn snapshot(&self) -> Snapshot {
        let c = lock(&self.control);
        Snapshot {
            generation: self.generation.load(Ordering::SeqCst),
            activation: self.activation.load(Ordering::SeqCst),
            want: want(&c.inputs),
            monitors: c.monitors.clone(),
            calibrating: c.calibrating.as_ref().map(|k| k.number),
            stop: c.stop,
        }
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Sends `e` to calibration `number` if it is still the one running.
    /// Under the control's lock, so a calibration ended or replaced
    /// meanwhile gets nothing more, not even a frame read before then.
    fn tell(&self, number: u64, e: CalibrationEvent) {
        self.tell_if(number, None, e);
    }

    /// As [`Shared::tell`], for a frame asked for in `generation`: none is
    /// sent once the control has changed since, so a frame whose models
    /// were still running when the lock or sleep paused the calibration
    /// isn't sent after that returned. The next read's frame goes on, if
    /// the same calibration does.
    fn tell_frame(&self, number: u64, generation: u64, e: CalibrationEvent) {
        self.tell_if(number, Some(generation), e);
    }

    fn tell_if(&self, number: u64, generation: Option<u64>, e: CalibrationEvent) {
        let c = lock(&self.control);
        // The generation moves on only under this lock.
        if generation.is_some_and(|g| g != self.generation()) {
            return;
        }
        if let Some(k) = c.calibrating.as_ref().filter(|k| k.number == number) {
            let _ = k.events.send(e);
        }
    }

    /// Waits until the generation moves on from `seen`, or `timeout`.
    fn wait(&self, seen: u64, timeout: Option<Duration>) {
        let c = lock(&self.control);
        let same = |_: &mut Control| self.generation.load(Ordering::SeqCst) == seen;
        match timeout {
            None => drop(self.changed.wait_while(c, same)),
            Some(t) => drop(self.changed.wait_timeout_while(c, t, same)),
        }
    }

    /// Sets the thread's state, for the activation it read last.
    fn set_status(&self, s: GazeStatus, activation: u64) {
        self.status.store(
            activation << 8 | u64::from(status_code(s)),
            Ordering::SeqCst,
        );
    }

    /// The thread's state as it set it, and for which activation.
    fn worker_status(&self) -> (u64, GazeStatus) {
        let packed = self.status.load(Ordering::Acquire);
        // Only a status's code is ever stored, so there always is one.
        let s = status_of((packed & 0xff) as u8).unwrap_or(GazeStatus::Off);
        (packed >> 8, s)
    }

    /// Called as the thread's code is left, for whatever reason: after a
    /// panic, what it published last no longer holds, and a running
    /// calibration gets no more frames.
    fn left(&self) {
        if !std::thread::panicking() {
            return;
        }
        self.slot.clear();
        self.panicked.store(true, Ordering::SeqCst);
        if let Some(k) = &lock(&self.control).calibrating {
            let why = "part of Hootkey stopped working".to_owned();
            let _ = k.events.send(CalibrationEvent::Lost(why));
        }
    }

    fn progress(&self) {
        self.progress.store(Timestamp::now().0, Ordering::SeqCst);
    }

    /// The newest estimate for today's setup, fresh or not, sure or not.
    /// None unless running: off, paused or calibrating publish none.
    fn newest(&self) -> Option<GazeEstimate> {
        if self.wanted.load(Ordering::Acquire) != WANT_RUN {
            return None;
        }
        let (e, made_under) = self.slot.read()?;
        // Made before the monitors, the calibration or the switches last
        // changed: its monitor may be another one now.
        (made_under == self.generation()).then_some(e)
    }

    fn current(&self) -> Option<GazeEstimate> {
        self.read().estimate()
    }

    fn status(&self) -> GazeStatus {
        match self.wanted.load(Ordering::Acquire) {
            WANT_OFF => return GazeStatus::Off,
            WANT_PAUSED => return GazeStatus::Paused,
            _ => {}
        }
        if self.panicked.load(Ordering::Acquire) {
            return GazeStatus::Lost;
        }
        let (made_for, s) = self.worker_status();
        // Set before gaze was last switched on, as by a frame read across
        // an off and on: not this activation's state.
        let s = if made_for == self.activation.load(Ordering::Acquire) {
            s
        } else {
            GazeStatus::Starting
        };
        // Since the thread last made progress, or since gaze was last
        // switched on, whichever came later: a long pause doesn't count.
        let last = self.progress.load(Ordering::Acquire);
        let on = self.activated_at.load(Ordering::Acquire);
        let since = Timestamp::now().duration_since(Timestamp(last.max(on)));
        match s {
            GazeStatus::Starting | GazeStatus::NoFace | GazeStatus::Tracking
                if since > self.stall =>
            {
                GazeStatus::Lost
            }
            // Switched on; the thread hasn't woken yet.
            GazeStatus::Off | GazeStatus::Paused => GazeStatus::Starting,
            GazeStatus::Starting
            | GazeStatus::Uncalibrated
            | GazeStatus::NoFace
            | GazeStatus::Tracking
            | GazeStatus::Lost => s,
        }
    }

    /// The status and the estimate, as one. The thread publishes or clears
    /// the estimate, then sets the status, so the status is read before
    /// and after the estimate: if it changed between, all is read again.
    /// The estimate is used only while tracking, and not at all if the
    /// status keeps changing.
    fn read(&self) -> GazeRead {
        const TRIES: u32 = 4;
        let mut tries = 0;
        loop {
            let at = Timestamp::now();
            let status = self.status();
            let newest = self.newest();
            let after = self.status();
            tries += 1;
            let settled = status == after;
            if settled || tries == TRIES {
                let tracking = settled && after == GazeStatus::Tracking;
                let newest = match newest {
                    None => Newest::None,
                    Some(e) if tracking && e.usable(at, self.min_confidence).is_some() => {
                        Newest::Usable(e)
                    }
                    Some(e) => Newest::Refused(e),
                };
                return GazeRead {
                    at,
                    status: after,
                    newest,
                };
            }
        }
    }
}

/// Switches and pauses the source. Cheap to clone. The apps call it: from
/// the config and the tray or the menu, from the session's lock and sleep,
/// from the Mac's power signals, and with the time since the last input on
/// their one-second tick.
#[derive(Clone, Debug)]
pub struct GazeControl(Arc<Shared>);

impl GazeControl {
    /// The camera switch: off by default, and never opened while off.
    pub fn set_on(&self, on: bool) {
        self.0.update(|c| {
            c.inputs.on = on;
            false
        });
    }

    /// The hints are paused, from the tray or the menu, or can't run.
    pub fn set_paused(&self, paused: bool) {
        self.0.update(|c| {
            c.inputs.paused = paused;
            false
        });
    }

    pub fn set_locked(&self, locked: bool) {
        self.0.update(|c| {
            c.inputs.locked = locked;
            false
        });
    }

    /// True when the computer is about to sleep, false when it wakes. On the
    /// Mac, while the displays are asleep.
    pub fn set_asleep(&self, asleep: bool) {
        self.0.update(|c| {
            c.inputs.asleep = asleep;
            false
        });
    }

    /// Low Power Mode, and whether the computer is hot: the Mac pauses gaze
    /// for both, as it pauses vision's background work (M4's open question
    /// 11). Windows doesn't call it.
    pub fn set_power(&self, low_power: bool, hot: bool) {
        self.0.update(|c| {
            c.inputs.low_power = low_power;
            c.inputs.hot = hot;
            false
        });
    }

    /// The time since the last key or mouse input. Gaze pauses after
    /// [`Timing::idle`], and input resumes it. The thread wakes only when
    /// that changes, not at each call.
    pub fn set_input_idle(&self, idle: Duration) {
        let after = self.0.idle_after;
        self.0.update(|c| {
            c.inputs.idle = idle >= after;
            false
        });
    }

    /// The monitors now, as the engine has them. A calibration must be for
    /// these. With only one, gaze pauses: there is nothing to choose
    /// between.
    pub fn set_monitors(&self, monitors: Vec<Monitor>) {
        self.0.update(|c| {
            let changed = c.monitors != monitors;
            c.inputs.one_monitor = monitors.len() == 1;
            c.monitors = monitors;
            changed
        });
    }

    /// Reads the calibration file again, as after calibrating (step 6).
    pub fn reload_calibration(&self) {
        self.0.update(|_| true);
    }

    /// Reads the camera for a calibration, whether gaze is on or not, and
    /// sends `events` the camera's ID when it opens, then each frame's pose,
    /// or why the camera can't be read. No estimate is published meanwhile.
    /// A calibration already running is ended: its channel gets no more.
    pub fn calibrate(&self, events: Sender<CalibrationEvent>) {
        self.0.update(|c| {
            c.calibrations += 1;
            c.calibrating = Some(Calibrating {
                number: c.calibrations,
                events,
            });
            c.inputs.calibrating = true;
            true
        });
    }

    /// Ends the calibration: the camera is closed unless gaze is on.
    pub fn end_calibration(&self) {
        self.0.update(|c| {
            let was = c.calibrating.take().is_some();
            c.inputs.calibrating = false;
            was
        });
    }
}

/// The source: [`GazeSource`] for the engine, and [`GazeControl`] for the
/// app. Dropping it stops the thread, which closes the camera.
#[derive(Debug)]
pub struct Gaze {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    join: Duration,
}

impl Gaze {
    /// Starts the thread, off. `make` makes the platform on the thread,
    /// so that it may hold what can't leave it, such as COM.
    pub(crate) fn spawn<P, F>(make: F, config: GazeConfig, timing: Timing) -> std::io::Result<Self>
    where
        P: Platform,
        F: FnOnce() -> P + Send + 'static,
    {
        let shared = Arc::new(Shared {
            control: Mutex::new(Control::default()),
            changed: Condvar::new(),
            generation: AtomicU64::new(0),
            wanted: AtomicU8::new(WANT_OFF),
            activation: AtomicU64::new(0),
            status: AtomicU64::new(u64::from(status_code(GazeStatus::Off))),
            progress: AtomicU64::new(Timestamp::now().0),
            activated_at: AtomicU64::new(Timestamp::now().0),
            panicked: AtomicBool::new(false),
            slot: Slot::default(),
            min_confidence: config.tuning.min_confidence,
            idle_after: timing.idle,
            stall: timing.stall,
            ended: Mutex::new(false),
            ended_changed: Condvar::new(),
        });
        let on_thread = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("gaze".into())
            .spawn(move || {
                let _ending = Ending(Arc::clone(&on_thread));
                Worker::new(make(), on_thread, config, timing).run();
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
            join: timing.join,
        })
    }

    pub fn control(&self) -> GazeControl {
        GazeControl(Arc::clone(&self.shared))
    }

    /// Whether the thread has ended, which before this is dropped only a
    /// panic does. The camera is closed by then, and dropping this doesn't
    /// wait. Only another [`Gaze`] reads the camera again.
    pub fn panicked(&self) -> bool {
        self.thread.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Reads the estimate, for the engine (M4's step 7). Cheap to clone.
    /// It keeps no thread going: once this [`Gaze`] is dropped, it reads
    /// off.
    pub fn reader(&self) -> GazeReader {
        GazeReader(Arc::clone(&self.shared))
    }
}

impl GazeSource for Gaze {
    /// None while calibrating, too.
    fn current(&self) -> Option<GazeEstimate> {
        self.shared.current()
    }

    fn status(&self) -> GazeStatus {
        self.shared.status()
    }

    fn read(&self) -> GazeRead {
        self.shared.read()
    }
}

/// [`Gaze`]'s estimate, for the engine: lock-free reads, and no say over
/// the thread, which stops when its [`Gaze`] is dropped.
#[derive(Clone, Debug)]
pub struct GazeReader(Arc<Shared>);

impl GazeSource for GazeReader {
    fn current(&self) -> Option<GazeEstimate> {
        self.0.current()
    }

    fn status(&self) -> GazeStatus {
        self.0.status()
    }

    fn read(&self) -> GazeRead {
        self.0.read()
    }
}

impl Drop for Gaze {
    fn drop(&mut self) {
        // Off, so that a reader left over reads off from now.
        self.shared.update(|c| {
            c.inputs = Inputs::default();
            c.calibrating = None;
            c.stop = true;
            true
        });
        let ended = lock(&self.shared.ended);
        let (ended, _) = self
            .shared
            .ended_changed
            .wait_timeout_while(ended, self.join, |e| !*e)
            .unwrap_or_else(PoisonError::into_inner);
        if *ended {
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        } else {
            // A close that never returns would hold the app here (D-071).
            tracing::warn!(
                "the gaze thread didn't end within {} ms; left to end by itself",
                self.join.as_millis()
            );
        }
    }
}

/// Says that the thread has ended, by a panic too, which skips the rest of
/// the thread's code. Made first on the thread, so it goes last: the camera
/// has closed by then. A calibration started during that close hears of the
/// panic here.
struct Ending(Arc<Shared>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.left();
        *lock(&self.0.ended) = true;
        self.0.ended_changed.notify_all();
    }
}

/// What the frames are for.
enum Sink {
    /// The estimate, from a calibration that fits. Boxed: a tracker is
    /// ten times a calibration's channel.
    Track(Box<Tracker>),
    /// A calibration's samples, for the calibration of this number.
    Calibrate(u64),
}

enum Ended {
    /// The control changed: look again.
    Changed,
    /// No calibration fits; sleep until the control changes from this
    /// generation, or for this long.
    Uncalibrated(u64, Option<Duration>),
    Lost(String),
    /// The models failed on every frame for [`Timing::stall`]: lost, and
    /// they are loaded again on the next try.
    ModelsFailed(String),
}

/// What a try opens the camera for.
enum Purpose {
    /// The estimate, with the calibration file as it was read, or why it
    /// can't be used.
    Track(Result<Calibration, NoTracker>),
    /// The calibration of this number.
    Calibrate(u64),
}

/// Why there is no tracker.
enum NoTracker {
    /// No calibration fits, until something changes.
    Uncalibrated(String),
    /// The calibration was made with another camera, which may come back
    /// without a word.
    OtherCamera(String),
    /// The file couldn't be read this time. The next try may read it.
    Unread(String),
}

/// The camera's [`Wake`](crate::camera::Wake), in the control while the
/// thread reads it, so a change ends the read's wait at once (D-071).
/// Taken out when the read ends, before the camera closes. A panic is told
/// then too, so a calibration can't end as done while the camera closes.
struct Reading(Arc<Shared>);

impl Reading {
    fn new(shared: &Arc<Shared>, wake: Arc<dyn crate::camera::Wake>) -> Self {
        lock(&shared.control).waker = Some(wake);
        Self(Arc::clone(shared))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        lock(&self.0.control).waker = None;
        self.0.left();
    }
}

#[cfg(test)]
impl Shared {
    /// Runs a test's hook between two reads, outside the control's lock.
    fn between_reads(&self) {
        let hook = lock(&self.control).between_reads.clone();
        if let Some(hook) = hook {
            hook.wake();
        }
    }
}

/// One frame's outcome.
#[derive(Clone, Copy, Debug, Default)]
struct Outcome {
    ms: f32,
    face: bool,
    detected: bool,
    /// A model failed on it.
    model_failed: bool,
    /// It gave an estimate sure enough for the engine to use.
    sure: bool,
}

/// The thread's own state.
struct Worker<P: Platform> {
    platform: P,
    shared: Arc<Shared>,
    config: GazeConfig,
    timing: Timing,
    reader: Option<P::Reader>,
    retry: Backoff,
    minute: Minute,
    every: Every,
    /// The last state logged, and why, so each is said once.
    said: Option<(GazeStatus, String)>,
    /// The newest calibration seen: a new one tries the camera at once,
    /// whatever the back-off.
    calibration: u64,
    /// The activation of the control's state the thread read last.
    activation: u64,
    /// The activation the back-off's failures were in.
    retry_for: u64,
}

impl<P: Platform> Worker<P> {
    fn new(platform: P, shared: Arc<Shared>, config: GazeConfig, timing: Timing) -> Self {
        Self {
            platform,
            shared,
            config,
            timing,
            reader: None,
            retry: Backoff::new(timing.retry_first, timing.retry_max),
            minute: Minute::default(),
            every: Every::new(timing.log_every, Instant::now()),
            said: None,
            calibration: 0,
            activation: 0,
            retry_for: 0,
        }
    }

    fn run(mut self) {
        loop {
            let snap = self.shared.snapshot();
            self.activation = snap.activation;
            if snap.stop {
                break;
            }
            match snap.want {
                Want::Off => {
                    self.reader = None;
                    self.retry.reset();
                    self.say(GazeStatus::Off, "the camera is switched off".into());
                    self.sleep(GazeStatus::Off, snap.generation, None);
                }
                Want::Paused(why) => {
                    self.retry.reset();
                    self.say(GazeStatus::Paused, why.words());
                    self.sleep(GazeStatus::Paused, snap.generation, None);
                }
                Want::Run | Want::Calibrate => {
                    self.retry_in_this_activation();
                    let number = snap.calibrating.unwrap_or(0);
                    if snap.want == Want::Calibrate && number != self.calibration {
                        // A new calibration is a new run: it tries at once,
                        // and logs its opening and any loss afresh.
                        self.calibration = number;
                        self.retry.reset();
                        self.said = None;
                    }
                    if let Some(wait) = self.retry.remaining(Instant::now()) {
                        self.sleep(GazeStatus::Lost, snap.generation, Some(wait));
                        continue;
                    }
                    let calibrating = snap.calibrating.filter(|_| snap.want == Want::Calibrate);
                    match self.attempt(snap.generation, &snap.monitors, calibrating) {
                        Ended::Changed => {}
                        Ended::Uncalibrated(generation, wait) => {
                            self.sleep(GazeStatus::Uncalibrated, generation, wait);
                        }
                        Ended::Lost(why) | Ended::ModelsFailed(why) => {
                            self.retry_in_this_activation();
                            let wait = self.retry.failed(Instant::now());
                            self.minute.error();
                            self.set_status(GazeStatus::Lost);
                            self.say(
                                GazeStatus::Lost,
                                format!("{why}; trying again in {} s", wait.as_secs_f32()),
                            );
                        }
                    }
                }
            }
        }
        self.shared.slot.clear();
        self.set_status(GazeStatus::Off);
        self.flush(GazeStatus::Off);
    }

    fn set_status(&self, s: GazeStatus) {
        self.shared.set_status(s, self.activation);
    }

    /// Each activation starts with no back-off: failures before a pause,
    /// or before an off and on the thread didn't see, don't delay it.
    fn retry_in_this_activation(&mut self) {
        if self.retry_for != self.activation {
            self.retry.reset();
            self.retry_for = self.activation;
        }
    }

    /// Logs a change of state once, with why.
    fn say(&mut self, status: GazeStatus, why: String) {
        let new = Some((status, why));
        if self.said == new {
            return;
        }
        let Some((status, why)) = &new else {
            return;
        };
        let state = status_name(*status);
        if *status == GazeStatus::Lost {
            tracing::warn!(state, "gaze: {why}");
        } else {
            tracing::info!(state, "gaze: {why}");
        }
        self.said = new;
    }

    /// Waits for the control to change from `generation`, or `timeout`.
    /// Between two tries of a lost camera, the minute goes on. Otherwise what
    /// there is of it is logged first, as no line comes while asleep.
    fn sleep(&mut self, status: GazeStatus, generation: u64, timeout: Option<Duration>) {
        let trying = status == GazeStatus::Lost;
        self.set_status(status);
        self.shared.slot.clear();
        if trying {
            self.maybe_log(status);
        } else {
            self.flush(status);
        }
        self.shared.wait(generation, timeout);
        if !trying {
            self.every.restart(Instant::now());
        }
    }

    fn log(&mut self, status: GazeStatus) {
        let m = std::mem::take(&mut self.minute);
        let round = |v: f64| (v * 100.0).round() / 100.0;
        tracing::info!(
            read = m.read,
            frames = m.frames,
            faces = m.faces,
            detections = m.detections,
            errors = m.errors,
            ms_p50 = round(m.ms_at(50.0)),
            ms_p95 = round(m.ms_at(95.0)),
            state = status_name(status),
            "gaze in the last minute"
        );
    }

    fn maybe_log(&mut self, status: GazeStatus) {
        if self.every.due(Instant::now()) {
            self.log(status);
        }
    }

    fn flush(&mut self, status: GazeStatus) {
        if !self.minute.is_empty() {
            self.log(status);
        }
    }

    /// The calibration file, if it can be used on this system.
    fn calibration(&self) -> Result<Calibration, NoTracker> {
        let path = &self.config.calibration;
        let calibration = match Calibration::load(path) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Err(NoTracker::Uncalibrated(format!(
                    "no calibration yet ({} isn't there)",
                    path.display()
                )));
            }
            Err(e) => {
                let why = e.to_string();
                return Err(match e {
                    // Invalid data is a file that was read, and isn't text.
                    FileError::Io(e) if e.kind() != io::ErrorKind::InvalidData => {
                        NoTracker::Unread(why)
                    }
                    _ => NoTracker::Uncalibrated(why),
                });
            }
        };
        if calibration.face_points != <P::Reader as HeadReader<P::Camera>>::FACE_POINTS {
            return Err(NoTracker::Uncalibrated(OTHER_POINTS.to_owned()));
        }
        Ok(calibration)
    }

    /// The tracker for this camera and these monitors, if `calibration` fits
    /// them.
    fn tracker(
        &mut self,
        calibration: &Calibration,
        camera: &CameraInfo,
        monitors: &[Monitor],
    ) -> Result<Tracker, NoTracker> {
        // Every monitor must be known: one left out could be one the
        // calibration never saw.
        let mut now: Vec<(MonitorId, CalibratedMonitor)> = Vec::with_capacity(monitors.len());
        for m in monitors {
            let Some(device) = self.platform.monitor_device(m) else {
                return Err(NoTracker::Uncalibrated(format!(
                    "monitor {} ({}) has no device ID, so no calibration can be for it",
                    m.id.0, m.name
                )));
            };
            now.push((m.id, calibrated_monitor(device, m)));
        }
        tracker_for(calibration, &camera.id, &now, &self.config.tuning).map_err(|why| {
            let why = format!("the calibration doesn't fit: {why}");
            if calibration.camera == camera.id {
                NoTracker::Uncalibrated(why)
            } else {
                NoTracker::OtherCamera(why)
            }
        })
    }

    /// How a try ends without a tracker, for the control at `generation`.
    fn without_tracker(&mut self, why: NoTracker, generation: u64) -> Ended {
        let (why, wait) = match why {
            NoTracker::Uncalibrated(why) => (why, None),
            NoTracker::OtherCamera(why) => (why, Some(self.timing.look_again)),
            NoTracker::Unread(why) => return Ended::Lost(why),
        };
        self.say(GazeStatus::Uncalibrated, why);
        Ended::Uncalibrated(generation, wait)
    }

    /// The camera is lost before it was read: the calibration, if any, is
    /// told why.
    fn lost(&self, calibrating: Option<u64>, why: String) -> Ended {
        if let Some(n) = calibrating {
            self.shared.tell(n, CalibrationEvent::Lost(why.clone()));
        }
        Ended::Lost(why)
    }

    /// Finds the camera and, unless calibrating, a calibration for it,
    /// then reads it until the control changes or the camera is lost.
    fn attempt(
        &mut self,
        generation: u64,
        monitors: &[Monitor],
        calibrating: Option<u64>,
    ) -> Ended {
        // The file is read once, before the camera is found: which camera
        // that is can depend on it, and the tracker must be that file's.
        let purpose = match calibrating {
            Some(n) => Purpose::Calibrate(n),
            None => Purpose::Track(self.calibration()),
        };
        let calibrated = match &purpose {
            Purpose::Track(Ok(c)) => Some(c.camera.as_str()),
            Purpose::Track(Err(_)) | Purpose::Calibrate(_) => None,
        };
        let camera = match self.platform.camera(&self.config.camera, calibrated) {
            Ok(c) => c,
            Err(e) => return self.lost(calibrating, e.to_string()),
        };
        let sink = match purpose {
            Purpose::Calibrate(n) => {
                self.shared.slot.clear();
                Sink::Calibrate(n)
            }
            Purpose::Track(calibration) => {
                match calibration.and_then(|c| self.tracker(&c, &camera, monitors)) {
                    Ok(t) => Sink::Track(Box::new(t)),
                    Err(why) => return self.without_tracker(why, generation),
                }
            }
        };
        self.set_status(GazeStatus::Starting);
        self.shared.progress();
        let mut reader = match self.reader.take() {
            Some(r) => r,
            None => match self.platform.load_reader() {
                Ok(r) => r,
                Err(e) => {
                    return self.lost(calibrating, format!("the face models didn't load: {e}"));
                }
            },
        };
        // Off, a pause or new monitors while the models loaded: this try is
        // stale, and the camera isn't opened for it.
        if self.shared.generation() != generation {
            self.reader = Some(reader);
            return Ended::Changed;
        }
        // A retry after Lost logs nothing of its own: the warning that
        // follows a failed try says it, once until it changes.
        let retrying = matches!(self.said, Some((GazeStatus::Lost, _)));
        let opened = Instant::now();
        let ended = match self.platform.open(&camera) {
            Ok(mut cam) => {
                let purpose = match &sink {
                    Sink::Track(_) => "",
                    Sink::Calibrate(n) => {
                        self.shared.tell(
                            *n,
                            CalibrationEvent::Opened {
                                camera: camera.id.clone(),
                                name: camera.name.clone(),
                                face_points: <P::Reader as HeadReader<P::Camera>>::FACE_POINTS,
                            },
                        );
                        " to calibrate"
                    }
                };
                if !retrying {
                    tracing::info!(state = "starting", "gaze: opening {}{purpose}", camera.name);
                }
                let ended = self.read(&mut cam, &mut reader, &camera, generation, sink, opened);
                // The state from now, not once the camera has closed.
                match &ended {
                    Ended::Lost(why) | Ended::ModelsFailed(why) => {
                        self.set_status(GazeStatus::Lost);
                        // The calibration hears of it now too, so it can't
                        // end as done while the camera closes.
                        if let Some(n) = calibrating {
                            self.shared.tell(n, CalibrationEvent::Lost(why.clone()));
                        }
                    }
                    Ended::Uncalibrated(g, _) if *g == self.shared.generation() => {
                        self.set_status(GazeStatus::Uncalibrated);
                    }
                    _ => {}
                }
                let closing = Instant::now();
                drop(cam);
                // Still lost since the last warning, which the next one
                // follows: no line of its own.
                let still_lost = matches!(self.said, Some((GazeStatus::Lost, _)))
                    && matches!(ended, Ended::Lost(_) | Ended::ModelsFailed(_));
                if !still_lost {
                    tracing::info!(
                        close_ms = closing.elapsed().as_millis() as u64,
                        "gaze closed the camera"
                    );
                }
                ended
            }
            Err(e) => self.lost(calibrating, camera.cant(e)),
        };
        // Models that failed on every frame are loaded afresh next time.
        if !matches!(ended, Ended::ModelsFailed(_)) {
            self.reader = Some(reader);
        }
        ended
    }

    fn read(
        &mut self,
        camera: &mut P::Camera,
        reader: &mut P::Reader,
        info: &CameraInfo,
        mut generation: u64,
        mut sink: Sink,
        opened: Instant,
    ) -> Ended {
        // Nothing is followed from before the camera was closed.
        reader.reset();
        let mut cadence = Cadence::for_camera(self.timing.frame_gap, camera.frame_rate());
        let mut first = true;
        let mut model_error_said = false;
        // A retry after Lost adds no lines until the models work on a
        // frame: a try that fails again is the next warning's to say.
        let mut quiet = matches!(self.said, Some((GazeStatus::Lost, _)));
        let mut first_logged = false;
        // The first estimate the engine could use since the camera opened
        // is logged once, for the toggle check (M4's step 8).
        let mut sure_logged = false;
        let min_confidence = self.config.tuning.min_confidence;
        // When the camera last gave a frame gaze can use, and since when
        // every frame's models have failed.
        let mut last_frame = Instant::now();
        let mut failing_since: Option<Instant> = None;
        let stall = self.timing.stall;
        let _reading = Reading::new(&self.shared, camera.waker());
        // The generation and activation the frame on its way was asked for
        // in, if one is. A read that gives no frame leaves it on its way, to
        // come to a later read (D-071).
        let mut asked_in: Option<(u64, u64)> = None;
        // A change was taken on since the last read: the wake it left may
        // end the next read at once (D-071).
        let mut took_change = false;
        loop {
            #[cfg(test)]
            self.shared.between_reads();
            if self.shared.generation() != generation {
                let snap = self.shared.snapshot();
                if snap.stop {
                    return Ended::Changed;
                }
                // Off and on again within one read: the camera stays, and
                // the next frame's state is for this activation.
                self.activation = snap.activation;
                match (&mut sink, snap.want) {
                    (Sink::Track(tracker), Want::Run) => {
                        let calibration = self.calibration();
                        // Made with another camera since, as by a Hootkey in
                        // another session: that may be the one to read now.
                        if calibration.as_ref().is_ok_and(|c| c.camera != info.id) {
                            return Ended::Changed;
                        }
                        match calibration.and_then(|c| self.tracker(&c, info, &snap.monitors)) {
                            Ok(t) => **tracker = t,
                            Err(why) => return self.without_tracker(why, snap.generation),
                        }
                    }
                    // The same calibration goes on; a new one starts afresh.
                    (Sink::Calibrate(n), Want::Calibrate) if snap.calibrating == Some(*n) => {}
                    _ => return Ended::Changed,
                }
                generation = snap.generation;
                took_change = true;
                // The control may have changed again while the tracker was
                // made: look before the next read.
                continue;
            }
            let shared = &self.shared;
            let slot = &shared.slot;
            // The estimate is for the setup of this generation.
            let tag = generation;
            let mut delivered = false;
            let mut usable = false;
            let mut refused = false;
            let mut outcome: Option<Outcome> = None;
            let mut model_error: Option<ModelError> = None;
            // A read waits no longer than the stall allows (D-071).
            let timeout = stall.saturating_sub(last_frame.elapsed());
            // The frame this read gets was asked for before the control
            // last changed: it sets nothing (D-071).
            let (asked_generation, asked_activation) =
                *asked_in.get_or_insert((generation, self.activation));
            let stale = asked_generation != generation;
            let read = camera.read(timeout, &mut |frame| {
                delivered = true;
                if !reader.usable(frame) {
                    // Refused, before the schedule: no estimate from it, no
                    // sample for a calibration, and the next frame finds the
                    // face afresh.
                    refused = true;
                    // Unless it was asked for before the change: it sets
                    // nothing (D-071).
                    if stale {
                        return;
                    }
                    reader.reset();
                    slot.clear();
                    return;
                }
                usable = true;
                // Counted as read, refused or not, but no estimate or state
                // from it, as a frame read across a change gave none before.
                if stale {
                    return;
                }
                let start = Instant::now();
                if !cadence.take(start) {
                    return;
                }
                let at = Timestamp::now();
                let mut o = Outcome::default();
                let pose = reader.read(frame).unwrap_or_else(|e| {
                    o.model_failed = true;
                    model_error = Some(e);
                    None
                });
                // The search may have run before a model failed.
                o.detected = reader.searched();
                o.face = pose.is_some();
                match &mut sink {
                    Sink::Track(tracker) => {
                        let estimate = pose.and_then(|p| tracker.update_pose(at, &p));
                        o.sure = estimate.is_some_and(|e| e.confidence >= min_confidence);
                        slot.publish(estimate, tag);
                    }
                    Sink::Calibrate(n) => {
                        shared.tell_frame(
                            *n,
                            asked_generation,
                            CalibrationEvent::Frame { at, pose },
                        );
                    }
                }
                o.ms = start.elapsed().as_secs_f32() * 1000.0;
                outcome = Some(o);
            });
            if let Err(e) = read {
                // A frame asked for before an off and on, or a pause and
                // resume, failed: the failure is that activation's, and the
                // one now opens the camera again with no back-off (D-071).
                self.activation = asked_activation;
                // No estimate while the camera closes.
                self.shared.slot.clear();
                let why = match e {
                    CameraError::Busy => info.cant(e),
                    e if first => info.cant(format!("the camera gave no first frame: {e}")),
                    e => format!("the camera stopped: {e}"),
                };
                return Ended::Lost(why);
            }
            // A change ended this read's wait, or the wake one left ended it
            // at once: it had no full chance at a frame, so it makes no
            // stall, and a frame that came meanwhile is the next read's
            // (D-071).
            let cut_short = took_change || self.shared.generation() != generation;
            took_change = false;
            // The next read asks for a frame afresh, unless the one asked
            // for is still on its way.
            if !camera.asked() {
                asked_in = None;
            }
            if delivered {
                first = false;
                self.minute.frame_read();
            }
            if refused {
                // An error, counted before the stall can end the try; no
                // frame of the models'.
                self.minute.error();
                // A frame asked for before the change says nothing of the
                // face now (D-071).
                if !stale {
                    self.set_status(GazeStatus::NoFace);
                }
            }
            if usable {
                last_frame = Instant::now();
                // The watchdog's progress: a frame gaze can use, whether
                // the models ran on it or the schedule skipped it.
                self.shared.progress();
            } else if !cut_short && last_frame.elapsed() >= stall {
                // Reads that give no frame, or only frames that fail the
                // check, again and again. If the time ran out on a frame
                // asked for before an off and on, or a pause and resume, it
                // is that activation's, as a failure is (D-071).
                self.activation = asked_activation;
                self.shared.slot.clear();
                let why = format!(
                    "the camera gave no usable frame for {} s",
                    stall.as_secs_f32()
                );
                return Ended::Lost(if first { info.cant(why) } else { why });
            }
            if let Some(o) = outcome {
                // The models ran on the frame, face or not, without an
                // error: the back-off starts over, and the next Lost or
                // other state is news. A camera that opens and reads, with
                // models that fail, keeps waiting longer and logs nothing
                // new.
                if !o.model_failed {
                    self.retry.reset();
                    self.said = None;
                    quiet = false;
                }
                if !first_logged && !quiet {
                    first_logged = true;
                    tracing::info!(
                        first_frame_ms = opened.elapsed().as_millis() as u64,
                        "gaze is reading {}",
                        info.name
                    );
                }
                if o.sure && !sure_logged {
                    sure_logged = true;
                    tracing::info!(
                        first_estimate_ms = opened.elapsed().as_millis() as u64,
                        "gaze has its first estimate since opening the camera"
                    );
                }
                if let Some(e) = &model_error
                    && !model_error_said
                    && !quiet
                {
                    tracing::warn!("gaze: a face model failed on a frame: {e}");
                    model_error_said = true;
                }
                if o.model_failed {
                    self.minute.error();
                }
                self.minute.frame(o.ms, o.face, o.detected);
                if o.model_failed {
                    let since = *failing_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= stall {
                        self.shared.slot.clear();
                        let e = model_error.map(|e| e.0).unwrap_or_default();
                        return Ended::ModelsFailed(format!(
                            "the face models failed on every frame for {} s: {e}",
                            stall.as_secs_f32()
                        ));
                    }
                } else {
                    failing_since = None;
                }
                let status = if o.face {
                    GazeStatus::Tracking
                } else {
                    GazeStatus::NoFace
                };
                self.set_status(status);
                self.maybe_log(status);
            }
        }
    }
}

#[cfg(test)]
mod tests;
