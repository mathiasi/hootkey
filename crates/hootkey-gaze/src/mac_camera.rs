// SPDX-License-Identifier: GPL-3.0-or-later
//! The choices about the Mac's camera that need no Mac to test: which camera
//! and which of its formats, and who sets it when another app uses it too
//! (M4, step 10). The system's side is in `mac/camera.rs`.
//!
//! On a Mac several apps can read one camera at once, but its size and its
//! rate are the device's. Setting them during a call froze Chrome for up to
//! 2.5 s (Spike O). So Hootkey sets the camera only when nobody else has it:
//!
//! - **Opening:** CoreMediaIO says whether any app reads the camera. If none
//!   does, Hootkey sets its own size and rate. Else it sets nothing, and
//!   takes what comes. A camera that fails to take the setting is read as
//!   it is too, if gaze reads what it has. One that offers no format gaze
//!   reads isn't opened while nobody else has it, nor one that fails to take
//!   the setting and is left on a format gaze can't read.
//! - **Reading:** a setting that Hootkey didn't make means that another app
//!   has joined. From then on Hootkey sets nothing. A rate that Hootkey
//!   didn't set, as on a camera that names none, isn't compared.
//! - **Alone again?** That an app has left can't be seen while Hootkey
//!   reads, since it counts itself too. So every [`LOOK_EVERY`] it lets go
//!   of the camera, looks, and takes it back: with its own setting if nobody
//!   has it.
//! - **Closing:** the old setting is put back, unless another app has the
//!   camera or has set it, or the system doesn't say that the camera is free
//!   within a second, or doesn't say what it is set to (unplugged).
//!
//! An app that joins with the very same size and rate isn't seen, nor one
//! with the same size on a camera whose rate Hootkey doesn't set.

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use crate::camera::{CameraError, CameraInfo, HEIGHT, WIDTH};

/// The rate the camera is set to: twice what gaze reads. At 5 fps the
/// StreamCam's frames are 283 ms old when they come, and at 10 fps 161
/// (Spike O).
pub const CAMERA_FPS: f64 = 10.0;

/// How often the camera's setting is looked at while it is Hootkey's own.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// How often Hootkey lets go of a camera that another app has set, to see
/// whether it is alone with it again. Each look is about a second without
/// gaze.
pub const LOOK_EVERY: Duration = Duration::from_secs(5 * 60);

/// After Hootkey lets go, the system says for a while that the camera is
/// still in use: 0.17 to 0.27 s in step 10's check, and up to about 0.46 s
/// in its live try, the stop included. It is asked this often: for half a
/// second when Hootkey looks whether it is alone, where a wrong "no" only
/// waits for the next look, and for a second before the old setting is put
/// back.
const ASK_EVERY: Duration = Duration::from_millis(20);
const LOOK_ASKS: u32 = 25;
const CLOSE_ASKS: u32 = 50;

/// What a camera is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    BuiltIn,
    /// An iPhone used as a webcam.
    Phone,
    External,
}

/// `camera` in the config for the Mac's own camera, whose name macOS
/// translates.
pub const BUILT_IN: &str = "built-in";

/// The camera `choice` names: the Mac's own for [`BUILT_IN`], else the one
/// whose ID is `choice`, ignoring case, else the first whose name holds it,
/// ignoring case. An iPhone is only picked by its ID or name, and by a name
/// after the others.
pub fn pick<'a>(cameras: &'a [(Kind, CameraInfo)], choice: &str) -> Option<&'a CameraInfo> {
    let want = choice.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    let first = |f: &dyn Fn(Kind, &CameraInfo) -> bool| {
        cameras.iter().find(|(k, c)| f(*k, c)).map(|(_, c)| c)
    };
    if want == BUILT_IN {
        return first(&|k, _| k == Kind::BuiltIn);
    }
    let named = |c: &CameraInfo| c.name.to_lowercase().contains(&want);
    first(&|_, c| c.id.to_lowercase() == want)
        .or_else(|| first(&|k, c| k != Kind::Phone && named(c)))
        .or_else(|| first(&|_, c| named(c)))
}

/// A size a camera offers, and its pixels' four-character code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub pixels: u32,
}

/// The uncompressed pixels that Vision reads, the spike's NV12 first.
const PIXELS: [u32; 3] = [
    u32::from_be_bytes(*b"420v"),
    u32::from_be_bytes(*b"420f"),
    u32::from_be_bytes(*b"2vuy"),
];

/// Whether Vision reads frames of this format.
pub fn readable(s: &Size) -> bool {
    PIXELS.contains(&s.pixels)
}

/// The size to set: [`WIDTH`]x[`HEIGHT`], else the smallest that covers it,
/// else the largest. Of two alike, the one whose pixels come first in
/// [`PIXELS`]. None if Vision can read none of them.
pub fn pick_size(sizes: &[Size]) -> Option<usize> {
    let key = |s: &Size| {
        let pixels = PIXELS.iter().position(|p| *p == s.pixels)?;
        let area = i64::from(s.width) * i64::from(s.height);
        let covers = s.width >= WIDTH && s.height >= HEIGHT;
        Some((!covers, if covers { area } else { -area }, pixels))
    };
    (0..sizes.len())
        .filter_map(|i| Some((key(&sizes[i])?, i)))
        .min()
        .map(|(_, i)| i)
}

/// The rate to set: the slowest of at least [`CAMERA_FPS`], else the
/// fastest. None if the camera names none.
pub fn pick_rate(rates: &[f64]) -> Option<f64> {
    let usable = || rates.iter().copied().filter(|r| r.is_finite() && *r > 0.0);
    usable()
        .filter(|r| *r >= CAMERA_FPS - 0.01)
        .min_by(f64::total_cmp)
        .or_else(|| usable().max_by(f64::total_cmp))
}

/// A camera's stream, as [`Sharing`] uses it.
pub trait Device {
    /// The size and the rate it is set to.
    type Setting: PartialEq;

    /// Whether any app reads it, this one included. True if the system
    /// doesn't say: then nothing is set.
    fn in_use(&self) -> bool;

    /// None if the system doesn't say.
    fn setting(&self) -> Option<Self::Setting>;

    /// Whether gaze reads the format it has now. False if the system
    /// doesn't say.
    fn readable_now(&self) -> bool;

    /// What [`Self::set_ours`] set, as the camera has it now, without what
    /// it left as it was: a change there isn't another app's.
    fn made(&self) -> Option<Self::Setting>;

    /// Sets the size that gaze wants, and the rate if the camera names any.
    /// Fails with [`CameraError::Missing`], having set nothing, if it offers
    /// no format gaze reads.
    fn set_ours(&mut self) -> Result<(), CameraError>;

    /// Sets it as it was before.
    fn put_back(&mut self, to: &Self::Setting);

    fn start(&mut self) -> Result<(), CameraError>;

    /// Stops it, if it runs. What it left isn't read later.
    fn stop(&mut self);

    fn wait(&mut self, time: Duration);

    /// Waits up to `time`, less if the read is woken, and leaves the wake
    /// for the read. True if it was woken.
    fn wait_unless_woken(&mut self, time: Duration) -> bool;
}

/// The camera as Hootkey set it.
#[derive(Debug)]
struct Ours<S> {
    before: Option<S>,
    /// What Hootkey set, as the camera had it once started, without a rate
    /// that Hootkey didn't set; None until then.
    set: Option<S>,
}

/// An open camera that other apps may use too. Dropping it closes it.
#[derive(Debug)]
pub struct Sharing<D: Device> {
    device: D,
    /// None while the camera is on another app's setting, or on its own
    /// when it failed to take ours.
    ours: Option<Ours<D::Setting>>,
    /// When the setting, or who has the camera, was last looked at.
    looked: Instant,
    /// False once the camera failed to take our setting: it isn't tried
    /// again, nor looked at, until the camera is opened again.
    settable: bool,
}

impl<D: Device> Sharing<D> {
    pub fn open(device: D, now: Instant) -> Result<Self, CameraError> {
        // Made first: if a step fails, it is closed as any other.
        let mut s = Self {
            device,
            ours: None,
            looked: now,
            settable: true,
        };
        s.begin(None)?;
        Ok(s)
    }

    /// Before a read, at `now`: sees whether another app has joined, or
    /// whether all others have left, unless the camera failed to take our
    /// setting. After an error the camera is closed.
    ///
    /// `until` is when the read must end. The look whether Hootkey is alone
    /// then ends at it, or when the read is woken, and takes the camera as
    /// another app's. Its stop and start aren't cut short.
    pub fn check(&mut self, now: Instant, until: Option<Instant>) -> Result<(), CameraError> {
        let since = now.saturating_duration_since(self.looked);
        if let Some(ours) = &self.ours {
            if since < CHECK_EVERY {
                return Ok(());
            }
            self.looked = now;
            if changed(&self.device, ours) {
                self.ours = None;
                tracing::info!("gaze: another app uses the camera too, so its settings are kept");
            }
        } else if self.settable && since >= LOOK_EVERY {
            self.looked = now;
            self.device.stop();
            self.begin(until)?;
            if self.ours.is_some() {
                tracing::info!("gaze: no other app uses the camera any more");
            }
        }
        Ok(())
    }

    /// Starts the stream, on our own setting if nobody else has the camera.
    fn begin(&mut self, until: Option<Instant>) -> Result<(), CameraError> {
        if self.alone(LOOK_ASKS, until) {
            // Kept before anything is set, so a step that fails leaves the
            // camera as it was.
            let before = self.device.setting();
            match self.device.set_ours() {
                Ok(()) => self.ours = Some(Ours { before, set: None }),
                // Nothing it offers is read, so neither is what it has now.
                Err(e @ CameraError::Missing(_)) => return Err(e),
                Err(e) => {
                    // Our own stream doesn't run yet: in use is another app.
                    if let Some(before) = &before
                        && self.device.setting().as_ref() != Some(before)
                        && !self.device.in_use()
                    {
                        self.device.put_back(before);
                    }
                    // Else it would be turned on at every try, for frames
                    // that give no face.
                    if !self.device.readable_now() {
                        return Err(match e {
                            CameraError::Failed {
                                step,
                                code,
                                message,
                            } => CameraError::Failed {
                                step,
                                code,
                                message: format!(
                                    "{message}, and the camera isn't on a format gaze reads"
                                ),
                            },
                            e => e,
                        });
                    }
                    tracing::warn!("gaze: the camera can't be set, so it is read as it is: {e}");
                    self.settable = false;
                }
            }
        }
        self.device.start()?;
        if let Some(ours) = &mut self.ours {
            ours.set = self.device.made();
        }
        Ok(())
    }

    /// Whether nobody has the camera, with Hootkey's own stream stopped:
    /// asked at once, and again after each of up to `asks` waits. With
    /// `until`, the answer is no once it has passed or the read is woken.
    /// Without it nothing cuts the waits short: putting the old setting back
    /// hangs on them.
    fn alone(&mut self, asks: u32, until: Option<Instant>) -> bool {
        for waits in 0..=asks {
            if waits > 0 {
                match until {
                    None => self.device.wait(ASK_EVERY),
                    Some(t) => {
                        let left = t.saturating_duration_since(Instant::now());
                        self.device.wait_unless_woken(ASK_EVERY.min(left));
                    }
                }
            }
            // Before each ask, the first too: a free camera isn't set for
            // a read that is over.
            if let Some(t) = until
                && (Instant::now() >= t || self.device.wait_unless_woken(Duration::ZERO))
            {
                return false;
            }
            if !self.device.in_use() {
                return true;
            }
        }
        false
    }
}

/// Whether the camera has a setting that isn't the one Hootkey made.
fn changed<D: Device>(device: &D, ours: &Ours<D::Setting>) -> bool {
    match (&ours.set, device.setting()) {
        (Some(set), Some(now)) => *set != now,
        _ => false,
    }
}

impl<D: Device> Drop for Sharing<D> {
    fn drop(&mut self) {
        self.device.stop();
        let Some(ours) = self.ours.take() else {
            return;
        };
        let Some(before) = &ours.before else {
            return;
        };
        // Unplugged, or the system doesn't say what it is set to: nothing can
        // be compared, and an unplugged camera can't be set.
        if self.device.setting().is_none() {
            return;
        }
        // The device, not the copy from the start: another app may have
        // joined since the last look.
        if ours.set.as_ref() == Some(before) || changed(&self.device, &ours) {
            return;
        }
        if self.alone(CLOSE_ASKS, None) {
            // Again: an app may have set it, and left, while we waited.
            if self.device.setting().is_none() || changed(&self.device, &ours) {
                return;
            }
            self.device.put_back(before);
        } else {
            tracing::info!("gaze: the camera isn't free, so its old settings weren't put back");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;

    fn cams() -> [(Kind, CameraInfo); 3] {
        let cam = |kind, id: &str, name: &str| {
            let (id, name) = (id.into(), name.into());
            (kind, CameraInfo { id, name })
        };
        [
            cam(Kind::Phone, "A1", "Some iPhone Camera"),
            cam(Kind::External, "0x14", "Logitech StreamCam"),
            cam(Kind::BuiltIn, "B2", "FaceTime HD-kamera"),
        ]
    }

    #[test]
    fn an_iphone_is_only_picked_by_its_own_name() {
        let cams = cams();
        let id = |c: &[(Kind, CameraInfo)], choice| pick(c, choice).map(|c| c.id.clone());
        assert_eq!(id(&cams, "built-in").as_deref(), Some("B2"));
        assert_eq!(id(&cams, " Built-In ").as_deref(), Some("B2"));
        assert_eq!(id(&cams[..2], "built-in"), None);
        assert_eq!(id(&cams, "streamcam").as_deref(), Some("0x14"));
        assert_eq!(id(&cams, "0X14").as_deref(), Some("0x14"));
        // "cam" is in all three names: the phone comes last.
        assert_eq!(id(&cams, "cam").as_deref(), Some("0x14"));
        assert_eq!(id(&cams, "iphone").as_deref(), Some("A1"));
        assert_eq!(id(&cams, "a1").as_deref(), Some("A1"));
        assert_eq!(id(&cams, "c920"), None);
        assert_eq!(id(&cams, " "), None);
    }

    #[test]
    fn the_size_is_640_by_480_or_the_nearest_that_vision_reads() {
        let s = |width, height, pixels: &[u8; 4]| Size {
            width,
            height,
            pixels: u32::from_be_bytes(*pixels),
        };
        let all = [
            s(1920, 1080, b"420v"),
            s(640, 480, b"dmb1"),
            s(640, 480, b"2vuy"),
            s(640, 480, b"420v"),
            s(1280, 720, b"420v"),
            s(320, 240, b"420v"),
        ];
        assert_eq!(pick_size(&all), Some(3));
        assert_eq!(pick_size(&all[..3]), Some(2));
        // Without it, the smallest that covers it, else the largest.
        assert_eq!(pick_size(&[all[0], all[1], all[4], all[5]]), Some(2));
        assert_eq!(pick_size(&[s(160, 120, b"420v"), all[5]]), Some(1));
        assert_eq!(pick_size(&all[1..2]), None, "compressed");
        assert_eq!(pick_size(&[]), None);
        assert!(readable(&all[2]) && readable(&all[3]));
        assert!(!readable(&all[1]), "compressed");
    }

    #[test]
    fn the_rate_is_10_or_the_nearest_above() {
        assert_eq!(pick_rate(&[5.0, 30.0, 10.0, 15.0]), Some(10.0));
        assert_eq!(pick_rate(&[60.0, 30.0]), Some(30.0));
        assert_eq!(pick_rate(&[5.0, 7.5]), Some(7.5));
        assert_eq!(pick_rate(&[9.999, 30.0]), Some(9.999));
        assert_eq!(pick_rate(&[f64::NAN, 0.0]), None);
        assert_eq!(pick_rate(&[]), None);
    }

    /// A setting's size: 10 is ours, and 0 the one from before.
    type Rate = u32;
    const OURS: Rate = 10;
    /// A compressed format, which gaze doesn't read.
    const MJPEG: Rate = 7;

    /// A setting: its size, and its rate, which this camera chooses itself,
    /// as one that names no rates. So a rate is compared only when both
    /// sides have one, as in `mac/camera.rs`.
    #[derive(Debug)]
    struct Seen {
        size: Rate,
        rate: Option<u32>,
    }

    impl PartialEq for Seen {
        fn eq(&self, other: &Self) -> bool {
            let rate = match (self.rate, other.rate) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
            self.size == other.size && rate
        }
    }

    /// The camera, as the system has it.
    #[derive(Default)]
    struct World {
        setting: Cell<Rate>,
        /// The rate the camera chose.
        rate: Cell<u32>,
        /// It offers no format gaze reads.
        unreadable: Cell<bool>,
        /// Another app starts on it while Hootkey sets it.
        joins_while_set: Cell<bool>,
        /// A set that fails changes nothing.
        fails_at_once: Cell<bool>,
        /// It was unplugged.
        gone: Cell<bool>,
        /// Another app sets it to this, and leaves, while Hootkey waits for
        /// it to be free.
        sets_while_waited: Cell<Option<Rate>>,
        /// How often Hootkey asked whether it is in use.
        asked: Cell<u32>,
        /// The read was woken.
        woken: Cell<bool>,
        /// Other apps that read it.
        others: Cell<u32>,
        /// Hootkey reads it.
        here: Cell<bool>,
        /// Asks for which it says that it is in use after Hootkey's stop.
        slow: Cell<u32>,
        /// What `slow` is set to by a stop: 10, 0.2 s, unless this says.
        lag: Cell<Option<u32>>,
        /// This step fails.
        fails: Cell<Option<&'static str>>,
        /// What Hootkey did.
        did: RefCell<Vec<String>>,
    }

    impl World {
        fn did(&self) -> Vec<String> {
            self.did.take()
        }

        fn step(&self, step: &'static str) -> Result<(), CameraError> {
            self.did.borrow_mut().push(step.into());
            if self.fails.get() == Some(step) {
                return Err(CameraError::Failed {
                    step,
                    code: 1,
                    message: "failed".into(),
                });
            }
            Ok(())
        }

        /// Another app joins, and sets the camera.
        fn joined(&self, sets: Option<Rate>) {
            self.others.set(self.others.get() + 1);
            if let Some(r) = sets {
                self.setting.set(r);
            }
        }
    }

    struct Fake(Rc<World>);

    impl Device for Fake {
        type Setting = Seen;

        fn in_use(&self) -> bool {
            let w = &self.0;
            w.asked.set(w.asked.get() + 1);
            if w.here.get() || w.others.get() > 0 || w.gone.get() {
                return true;
            }
            let slow = w.slow.get();
            w.slow.set(slow.saturating_sub(1));
            if slow > 0
                && let Some(r) = w.sets_while_waited.take()
            {
                w.setting.set(r);
            }
            slow > 0
        }

        fn setting(&self) -> Option<Seen> {
            (!self.0.gone.get()).then(|| Seen {
                size: self.0.setting.get(),
                rate: Some(self.0.rate.get()),
            })
        }

        fn readable_now(&self) -> bool {
            !self.0.gone.get() && self.0.setting.get() != MJPEG
        }

        /// Hootkey sets only the size.
        fn made(&self) -> Option<Seen> {
            (!self.0.gone.get()).then(|| Seen {
                size: self.0.setting.get(),
                rate: None,
            })
        }

        fn set_ours(&mut self) -> Result<(), CameraError> {
            if self.0.unreadable.get() {
                self.0.did.borrow_mut().push("look for a format".into());
                return Err(CameraError::Missing("format that gaze reads"));
            }
            if !(self.0.fails_at_once.get() && self.0.fails.get() == Some("set")) {
                self.0.setting.set(OURS);
            }
            if self.0.joins_while_set.get() {
                self.0.joined(Some(30));
            }
            self.0.step("set")
        }

        fn put_back(&mut self, to: &Seen) {
            self.0.did.borrow_mut().push(format!("back to {}", to.size));
            self.0.setting.set(to.size);
        }

        fn start(&mut self) -> Result<(), CameraError> {
            self.0.step("start")?;
            self.0.here.set(true);
            Ok(())
        }

        fn stop(&mut self) {
            if self.0.here.replace(false) {
                self.0.did.borrow_mut().push("stop".into());
                // The system needs a while to say so.
                self.0.slow.set(self.0.lag.get().unwrap_or(10));
            }
        }

        fn wait(&mut self, _: Duration) {}

        fn wait_unless_woken(&mut self, _: Duration) -> bool {
            self.0.woken.get()
        }
    }

    fn open(w: &Rc<World>, at: Instant) -> Result<Sharing<Fake>, CameraError> {
        Sharing::open(Fake(Rc::clone(w)), at)
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn alone_the_camera_is_set_and_put_back() {
        let w = Rc::<World>::default();
        let t = Instant::now();
        let mut s = open(&w, t).unwrap();
        assert_eq!(w.did(), ["set", "start"]);
        // An hour alone: nothing more is done.
        for i in 0..3600 {
            s.check(t + SECOND * i, None).unwrap();
        }
        assert!(w.did().is_empty());
        drop(s);
        assert_eq!(w.did(), ["stop", "back to 0"]);
        // A camera that was on our setting already needs nothing put back.
        w.setting.set(OURS);
        drop(open(&w, t).unwrap());
        assert_eq!(w.did(), ["set", "start", "stop"]);
    }

    #[test]
    fn a_camera_in_use_is_never_set() {
        let w = Rc::<World>::default();
        w.joined(Some(30));
        let t = Instant::now();
        let mut s = open(&w, t).unwrap();
        assert_eq!(w.did(), ["start"]);
        s.check(t + SECOND * 299, None).unwrap();
        assert!(w.did().is_empty());
        // Five minutes on, the other app is still there.
        s.check(t + SECOND * 300, None).unwrap();
        assert_eq!(w.did(), ["stop", "start"]);
        s.check(t + SECOND * 599, None).unwrap();
        assert!(w.did().is_empty());
        drop(s);
        assert_eq!(w.did(), ["stop"]);
        assert_eq!(w.setting.get(), 30);
    }

    #[test]
    fn a_look_ends_when_the_read_is_woken_or_must_end() {
        let t = Instant::now();
        let five = t + SECOND * 300;
        let far = Some(five + SECOND * 10);
        // Alone again by then, at the first ask or once its own stop
        // shows: set, if nothing cuts the look short.
        for lag in [0, 10] {
            for (woken, until, did) in [
                (false, far, vec!["stop", "set", "start"]),
                (true, far, vec!["stop", "start"]),
                (false, Some(t), vec!["stop", "start"]),
            ] {
                let w = Rc::<World>::default();
                w.joined(Some(30));
                let mut s = open(&w, t).unwrap();
                w.others.set(0);
                w.lag.set(Some(lag));
                w.did();
                w.woken.set(woken);
                s.check(five, until).unwrap();
                assert_eq!(w.did(), did, "{lag} {woken} {until:?}");
            }
        }
    }

    #[test]
    fn an_app_that_joins_keeps_its_setting() {
        let w = Rc::<World>::default();
        let t = Instant::now();
        let mut s = open(&w, t).unwrap();
        w.joined(Some(30));
        s.check(t + SECOND, None).unwrap();
        w.did();
        // It leaves, which can't be seen until the next look.
        w.others.set(0);
        s.check(t + SECOND * 300, None).unwrap();
        assert!(w.did().is_empty());
        s.check(t + SECOND * 301, None).unwrap();
        assert_eq!(w.did(), ["stop", "set", "start"]);
        // What it left is put back, as if Hootkey hadn't been there.
        drop(s);
        assert_eq!(w.did(), ["stop", "back to 30"]);
    }

    #[test]
    fn closing_leaves_the_camera_to_an_app_that_just_joined() {
        let t = Instant::now();
        // With a setting of its own, before the next look; and with ours,
        // which only shows once Hootkey has let go.
        for sets in [Some(30), None] {
            let w = Rc::<World>::default();
            let s = open(&w, t).unwrap();
            w.joined(sets);
            w.did();
            drop(s);
            assert_eq!(w.did(), ["stop"], "{sets:?}");
        }
    }

    #[test]
    fn a_step_that_fails_leaves_the_camera_as_it_was() {
        let t = Instant::now();
        let w = Rc::<World>::default();
        w.fails.set(Some("start"));
        assert!(matches!(
            open(&w, t).err(),
            Some(CameraError::Failed { step: "start", .. })
        ));
        assert_eq!(w.did(), ["set", "start", "back to 0"]);
        assert_eq!(w.setting.get(), 0);
    }

    #[test]
    fn a_camera_that_cant_be_set_is_read_as_it_is() {
        let t = Instant::now();
        let w = Rc::<World>::default();
        // It fails after it changed something, which is put back.
        w.fails.set(Some("set"));
        let mut s = open(&w, t).unwrap();
        assert_eq!(w.did(), ["set", "back to 0", "start"]);
        // Not tried again, nor looked at: nobody else has it.
        for i in 0..3600 {
            s.check(t + SECOND * i, None).unwrap();
        }
        assert!(w.did().is_empty());
        drop(s);
        assert_eq!(w.did(), ["stop"]);
        assert_eq!(w.setting.get(), 0);
    }

    #[test]
    fn a_camera_left_on_a_format_gaze_cant_read_isnt_opened() {
        let t = Instant::now();
        // Whether the failed set changed it, and so it was put back, or not.
        for (at_once, did) in [(false, vec!["set", "back to 7"]), (true, vec!["set"])] {
            let w = Rc::<World>::default();
            w.setting.set(MJPEG);
            w.fails.set(Some("set"));
            w.fails_at_once.set(at_once);
            let e = CameraError::Failed {
                step: "set",
                code: 1,
                message: "failed, and the camera isn't on a format gaze reads".into(),
            };
            assert_eq!(open(&w, t).err(), Some(e));
            assert_eq!(w.did(), did);
            assert!(!w.here.get());
        }
    }

    #[test]
    fn a_failed_setting_isnt_put_back_under_an_app_that_just_joined() {
        let t = Instant::now();
        let w = Rc::<World>::default();
        w.fails.set(Some("set"));
        w.joins_while_set.set(true);
        drop(open(&w, t).unwrap());
        assert_eq!(w.did(), ["set", "start", "stop"]);
        assert_eq!(w.setting.get(), 30);
    }

    #[test]
    fn an_app_that_set_it_while_we_waited_keeps_its_setting() {
        let t = Instant::now();
        let w = Rc::<World>::default();
        let s = open(&w, t).unwrap();
        w.did();
        w.sets_while_waited.set(Some(30));
        drop(s);
        assert_eq!(w.did(), ["stop"]);
        assert_eq!(w.setting.get(), 30);
    }

    #[test]
    fn an_unplugged_camera_isnt_waited_for() {
        let t = Instant::now();
        let w = Rc::<World>::default();
        let s = open(&w, t).unwrap();
        w.did();
        w.gone.set(true);
        w.asked.set(0);
        drop(s);
        assert_eq!(w.did(), ["stop"]);
        assert_eq!(w.asked.get(), 0);
    }

    #[test]
    fn a_camera_with_nothing_to_read_isnt_opened() {
        let t = Instant::now();
        let w = Rc::<World>::default();
        w.unreadable.set(true);
        let e = CameraError::Missing("format that gaze reads");
        assert_eq!(open(&w, t).err(), Some(e));
        assert_eq!(w.did(), ["look for a format"]);
        assert!(!w.here.get());
    }

    #[test]
    fn a_rate_that_the_camera_changes_itself_isnt_another_app() {
        // As one that names no rates may, in low light.
        let t = Instant::now();
        let w = Rc::<World>::default();
        let mut s = open(&w, t).unwrap();
        assert_eq!(w.did(), ["set", "start"]);
        w.rate.set(15);
        // Not taken for another app's setting: no look at 5 minutes.
        for i in 0..600 {
            s.check(t + SECOND * i, None).unwrap();
        }
        assert!(w.did().is_empty());
        drop(s);
        assert_eq!(w.did(), ["stop", "back to 0"]);
    }

    #[test]
    fn closing_waits_a_second_for_the_camera_to_be_free() {
        let t = Instant::now();
        // Hootkey's own stop takes this many asks to show: 50 at 20 ms, and
        // one more at the end.
        for (lag, did) in [(50, vec!["stop", "back to 0"]), (51, vec!["stop"])] {
            let w = Rc::<World>::default();
            let s = open(&w, t).unwrap();
            w.did();
            w.lag.set(Some(lag));
            drop(s);
            assert_eq!(w.did(), did, "{lag}");
        }
    }

    #[test]
    fn hootkeys_own_last_read_isnt_taken_for_another_app() {
        // Paused and resumed at once: the system still says "in use".
        let w = Rc::<World>::default();
        w.slow.set(20);
        let s = open(&w, Instant::now()).unwrap();
        assert_eq!(w.did(), ["set", "start"]);
        drop(s);
    }
}
