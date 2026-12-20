// SPDX-License-Identifier: GPL-3.0-or-later
//! One camera through AVFoundation: the permission, what is listed, and
//! opening, reading and closing it. A frame is kept only until the next one
//! comes or the reader is done with it.

use std::ptr::NonNull;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceDiscoverySession,
    AVCaptureDeviceInput, AVCaptureDevicePosition, AVCaptureDeviceTypeBuiltInWideAngleCamera,
    AVCaptureDeviceTypeContinuityCamera, AVCaptureDeviceTypeExternal,
    AVCaptureDeviceWasDisconnectedNotification, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionDidStartRunningNotification, AVCaptureSessionDidStopRunningNotification,
    AVCaptureSessionErrorKey, AVCaptureSessionInterruptionEndedNotification,
    AVCaptureSessionRuntimeErrorNotification, AVCaptureSessionWasInterruptedNotification,
    AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType,
    AVMediaTypeVideo,
};
use objc2_core_foundation::{CFRetained, Type as _};
use objc2_core_media::{CMSampleBuffer, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferPixelFormatTypeKey,
};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSError, NSNotification, NSNotificationCenter,
    NSNotificationName, NSNumber, NSString, ns_string,
};

use crate::choose::{self, Format, Kind, NV12, Pace, Picked};
use crate::log::{ms_since, now_ns};
use crate::newest::Newest;

/// The Camera permission, as macOS answers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    NotAsked,
    Restricted,
    Denied,
    Allowed,
    Unknown,
}

impl Access {
    pub fn name(self) -> &'static str {
        match self {
            Self::NotAsked => "not asked",
            Self::Restricted => "restricted",
            Self::Denied => "denied",
            Self::Allowed => "allowed",
            Self::Unknown => "unknown",
        }
    }
}

fn video() -> Result<&'static AVMediaType, String> {
    // SAFETY: a constant of the framework's.
    unsafe { AVMediaTypeVideo }.ok_or_else(|| "this macOS has no video media type".into())
}

pub fn access() -> Result<Access, String> {
    // SAFETY: asks with the media type the call is for.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video()?) };
    Ok(match status {
        AVAuthorizationStatus::NotDetermined => Access::NotAsked,
        AVAuthorizationStatus::Restricted => Access::Restricted,
        AVAuthorizationStatus::Denied => Access::Denied,
        AVAuthorizationStatus::Authorized => Access::Allowed,
        _ => Access::Unknown,
    })
}

/// Whether the app's Info.plist says why it wants the camera. macOS ends an
/// app that asks without it, so this is looked at first.
pub fn says_why() -> bool {
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(ns_string!("NSCameraUsageDescription"))
        .is_some()
}

/// Has macOS ask the user, if it hasn't yet. The answer comes through the
/// receiver.
pub fn ask() -> Result<mpsc::Receiver<bool>, String> {
    if !says_why() {
        return Err("no NSCameraUsageDescription in Info.plist, so macOS would end the app".into());
    }
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |yes: Bool| {
        let _ = sender.send(yes.as_bool());
    });
    // SAFETY: the handler only sends on a channel, from any thread.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video()?, &handler) };
    Ok(receiver)
}

/// A camera the Mac lists.
pub struct Listed {
    pub device: Retained<AVCaptureDevice>,
    pub kind: Kind,
    pub name: String,
    pub formats: Vec<Format>,
}

impl Listed {
    /// The name, but an iPhone's holds its owner's.
    pub fn shown(&self) -> &str {
        match self.kind {
            Kind::Phone => "(an iPhone)",
            _ => &self.name,
        }
    }

    /// Which of its formats macOS may put reactions on, such as the balloons
    /// in a video call. Its gesture recognition then runs in our process.
    pub fn reactions(&self) -> Vec<bool> {
        // SAFETY: plain getters, from macOS 14.
        unsafe {
            let formats = self.device.formats();
            formats
                .iter()
                .map(|f| f.reactionEffectsSupported())
                .collect()
        }
    }

    /// CoreMediaIO's number for it.
    pub fn cmio(&self) -> Option<u32> {
        // SAFETY: a plain getter.
        crate::cmio::device(&unsafe { self.device.uniqueID() }.to_string())
    }
}

/// The cameras, without asking for the permission or turning one on.
pub fn list() -> Result<Vec<Listed>, String> {
    // SAFETY: constants of the framework's, all in macOS 14, our minimum.
    let types = unsafe {
        NSArray::from_slice(&[
            AVCaptureDeviceTypeBuiltInWideAngleCamera,
            AVCaptureDeviceTypeExternal,
            AVCaptureDeviceTypeContinuityCamera,
        ])
    };
    // SAFETY: device types and a media type, as the call wants.
    let devices = unsafe {
        AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(
            &types,
            Some(video()?),
            AVCaptureDevicePosition::Unspecified,
        )
        .devices()
    };
    Ok(devices.iter().map(listed).collect())
}

fn listed(device: Retained<AVCaptureDevice>) -> Listed {
    // SAFETY: plain getters, and constants.
    let (kind, name) = unsafe {
        let kind = if device.isContinuityCamera() {
            Kind::Phone
        } else if *device.deviceType() == *AVCaptureDeviceTypeBuiltInWideAngleCamera {
            Kind::BuiltIn
        } else {
            Kind::External
        };
        (kind, device.localizedName().to_string())
    };
    Listed {
        kind,
        name,
        formats: formats(&device),
        device,
    }
}

fn formats(device: &AVCaptureDevice) -> Vec<Format> {
    // SAFETY: plain getters on the device's own formats.
    unsafe { device.formats() }
        .iter()
        .map(|f| unsafe {
            let d = f.formatDescription();
            let size = CMVideoFormatDescriptionGetDimensions(&d);
            Format {
                width: size.width.unsigned_abs(),
                height: size.height.unsigned_abs(),
                pixels: d.media_sub_type(),
                rates: f
                    .videoSupportedFrameRateRanges()
                    .iter()
                    .map(|r| (r.minFrameRate(), r.maxFrameRate()))
                    .collect(),
            }
        })
        .collect()
}

/// A four-character code as text.
pub fn code(c: u32) -> String {
    c.to_be_bytes().iter().map(|&b| char::from(b)).collect()
}

/// What to ask a camera for.
#[derive(Clone, Copy, Debug)]
pub struct Want {
    pub size: (u32, u32),
    pub fps: f64,
    /// The camera's own rate, when it should be faster than `fps`: the frames
    /// between are dropped. Through CoreMediaIO only.
    pub camera_fps: Option<f64>,
    /// Leaves the camera's format and rate as they are, for when another app
    /// uses it. Through CoreMediaIO only.
    pub keep: bool,
    pub pixels: Pixels,
    /// Through CoreMediaIO (`direct.rs`) and not AVFoundation, for `live` and
    /// `idle`. `times` and `watch` measured AVFoundation and stay with it.
    pub direct: bool,
}

/// What the frames are asked to be made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pixels {
    /// NV12, which Vision takes.
    Nv12,
    /// Whatever the camera sends, with nothing converted.
    Native,
    /// No frames at all: the session has only the camera.
    Nothing,
}

/// A frame, held until it's dropped. Its pixels never leave memory.
pub struct Frame {
    sample: CFRetained<CMSampleBuffer>,
    /// When it was taken, by the camera's stamp, and when it got here: both
    /// in ns on the host clock.
    pub taken: u64,
    pub got: u64,
}

// SAFETY: a sample buffer doesn't change once it's delivered, and its pixels
// are only read under a read-only lock.
unsafe impl Send for Frame {}

/// What a frame turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub width: usize,
    pub height: usize,
    pub pixels: u32,
    /// No light in it at all. An app without the permission gets black
    /// frames, by Apple's header, and no error. None if it can't be read.
    pub black: Option<bool>,
}

impl Frame {
    /// A sample that got here at `got`.
    pub fn of(sample: CFRetained<CMSampleBuffer>, got: u64) -> Self {
        // SAFETY: a plain getter.
        let taken = unsafe { sample.presentation_time_stamp().seconds() };
        Self {
            sample,
            taken: (taken * 1e9) as u64,
            got,
        }
    }

    /// Its pixels, for Vision.
    pub fn buffer(&self) -> Option<CFRetained<CVPixelBuffer>> {
        // SAFETY: the sample is alive.
        unsafe { self.sample.image_buffer() }
    }

    pub fn look(&self) -> Option<Look> {
        let buf = self.buffer()?;
        let (width, height) = (CVPixelBufferGetWidth(&buf), CVPixelBufferGetHeight(&buf));
        let pixels = CVPixelBufferGetPixelFormatType(&buf);
        let mut look = Look {
            width,
            height,
            pixels,
            black: None,
        };
        let flags = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: locked for reading, and unlocked below with the same flags.
        if pixels != NV12 || unsafe { CVPixelBufferLockBaseAddress(&buf, flags) } != 0 {
            return Some(look);
        }
        let stride = CVPixelBufferGetBytesPerRowOfPlane(&buf, 0);
        let base = CVPixelBufferGetBaseAddressOfPlane(&buf, 0).cast::<u8>();
        if !base.is_null() {
            // Every 8th pixel of every 8th row. Black is 16 in this format,
            // and a covered lens has some noise above it.
            let brightest = (0..height)
                .step_by(8)
                .flat_map(|y| (0..width).step_by(8).map(move |x| y * stride + x))
                // SAFETY: within the first plane, which is locked.
                .map(|i| unsafe { *base.add(i) })
                .max();
            look.black = brightest.map(|b| b <= 20);
        }
        // SAFETY: locked above.
        unsafe { CVPixelBufferUnlockBaseAddress(&buf, flags) };
        Some(look)
    }
}

/// Frames the camera's queue handed over, let through, and reported dropped.
#[derive(Clone, Copy, Debug, Default)]
pub struct Counts {
    pub came: u64,
    pub late: u64,
    pub kept: u64,
    pub replaced: u64,
}

#[derive(Default)]
struct Queue {
    came: u64,
    late: u64,
    pace: Option<Pace>,
}

struct ReaderIvars {
    newest: Arc<Newest<Frame>>,
    queue: Arc<Mutex<Queue>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Reader doesn't
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = ReaderIvars]
    struct Reader;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Reader {}

    // SAFETY: the methods have the protocol's signatures.
    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Reader {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn came(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            let got = now_ns();
            // SAFETY: plain getters on a sample alive for this call.
            let taken = unsafe { sample.presentation_time_stamp().seconds() };
            let ivars = self.ivars();
            {
                let mut q = ivars.queue.lock().unwrap_or_else(PoisonError::into_inner);
                q.came += 1;
                if q.pace.as_mut().is_some_and(|p| !p.take(taken)) {
                    return;
                }
            }
            ivars.newest.put(Frame {
                sample: sample.retain(),
                taken: (taken * 1e9) as u64,
                got,
            });
        }

        #[unsafe(method(captureOutput:didDropSampleBuffer:fromConnection:))]
        fn dropped(&self, _: &AVCaptureOutput, _: &CMSampleBuffer, _: &AVCaptureConnection) {
            let mut q = self
                .ivars()
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            q.late += 1;
        }
    }
);

impl Reader {
    fn new(ivars: ReaderIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        // SAFETY: NSObject's init takes nothing.
        unsafe { msg_send![super(this), init] }
    }
}

fn describe(e: &NSError) -> String {
    format!("{} ({} {})", e.localizedDescription(), e.domain(), e.code())
}

/// An open camera. `close` stops it and says how long that took; a drop stops
/// it too.
pub struct Camera {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    _reader: Retained<Reader>,
    _queue: DispatchRetained<DispatchQueue>,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    newest: Arc<Newest<Frame>>,
    counted: Arc<Mutex<Queue>>,
    /// The format and rate asked for.
    pub format: Format,
    pub picked: Picked,
    /// Each step of opening, in ms.
    pub steps: Vec<(&'static str, f64)>,
}

impl Camera {
    /// Opens `cam` at what it has nearest to `want`. What the session says
    /// later, such as an error, goes to `events`.
    ///
    /// Making the input has macOS ask for the permission if it never has, so
    /// this refuses until `ask` did.
    pub fn open(cam: &Listed, want: Want, events: &Sender<String>) -> Result<Self, String> {
        if access()? == Access::NotAsked {
            return Err("the Camera permission hasn't been asked for".into());
        }
        let picked =
            choose::format(&cam.formats, want.size, want.fps).ok_or("the camera has no formats")?;
        let mut steps = Vec::new();
        let mut t = now_ns();
        let mut step = |name| {
            steps.push((name, ms_since(t)));
            t = now_ns();
        };

        let device = &cam.device;
        let newest = Arc::new(Newest::default());
        let counted = Arc::new(Mutex::new(Queue {
            pace: Pace::new(want.fps, picked.fps),
            ..Queue::default()
        }));
        let reader = Reader::new(ReaderIvars {
            newest: newest.clone(),
            queue: counted.clone(),
        });
        let queue = DispatchQueue::new("dev.hootkey.mac-headpose.camera", None);
        // SAFETY: the input, the output, its delegate and its queue are kept
        // for as long as the session; the format and the durations are the
        // device's own, set with its lock held.
        let (session, output) = unsafe {
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(device)
                .map_err(|e| format!("the input: {}", describe(&e)))?;
            step("input");
            let session = AVCaptureSession::new();
            let output = AVCaptureVideoDataOutput::new();
            output.setAlwaysDiscardsLateVideoFrames(true);
            match want.pixels {
                Pixels::Nv12 => output.setVideoSettings(Some(&nv12())),
                Pixels::Native => output.setVideoSettings(Some(&NSDictionary::new())),
                Pixels::Nothing => {}
            }
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*reader)),
                Some(&queue),
            );
            session.beginConfiguration();
            let fits = session.canAddInput(&input) && session.canAddOutput(&output);
            if fits {
                session.addInput(&input);
                if want.pixels != Pixels::Nothing {
                    session.addOutput(&output);
                }
            }
            session.commitConfiguration();
            if !fits {
                return Err("the session takes no input or output from this camera".into());
            }
            step("session");
            (session, output)
        };
        let mut camera = Self {
            observers: observe(&session, device, events),
            session,
            output,
            _reader: reader,
            _queue: queue,
            newest,
            counted,
            format: cam.formats[picked.format].clone(),
            picked,
            steps: Vec::new(),
        };
        // SAFETY: as above.
        unsafe {
            device
                .lockForConfiguration()
                .map_err(|e| format!("the camera's lock: {}", describe(&e)))?;
            set(device, picked);
            step("format");
            // The lock is held until it runs: on the Mac a session that
            // starts may otherwise pick a format of its own.
            camera.session.startRunning();
            device.unlockForConfiguration();
        }
        step("start");
        camera.steps = steps;
        if !camera.running() {
            return Err("the session didn't start".into());
        }
        Ok(camera)
    }

    /// The next frame, or None if none comes in `timeout`.
    pub fn frame(&self, timeout: Duration) -> Option<Frame> {
        self.newest.take(timeout)
    }

    /// What the session and the camera really run with, and which of macOS's
    /// video effects are on: those work on an app's frames, perhaps in it.
    pub fn really(&self, device: &AVCaptureDevice) -> serde_json::Value {
        // SAFETY: plain getters, all from macOS 14 or older.
        unsafe {
            let f = device.activeFormat();
            let d = f.formatDescription();
            let size = CMVideoFormatDescriptionGetDimensions(&d);
            serde_json::json!({
                "preset": self.session.sessionPreset().to_string(),
                "active": format!("{}x{} {}", size.width, size.height, code(d.media_sub_type())),
                "center_stage": [AVCaptureDevice::isCenterStageEnabled(), device.isCenterStageActive()],
                "portrait": [AVCaptureDevice::isPortraitEffectEnabled(), device.isPortraitEffectActive()],
                "studio_light": [AVCaptureDevice::isStudioLightEnabled(), device.isStudioLightActive()],
                "reactions": [AVCaptureDevice::reactionEffectsEnabled(), f.reactionEffectsSupported()],
                "gestures": AVCaptureDevice::reactionEffectGesturesEnabled(),
            })
        }
    }

    pub fn running(&self) -> bool {
        // SAFETY: a plain getter.
        unsafe { self.session.isRunning() }
    }

    pub fn counts(&self) -> Counts {
        let (kept, replaced) = self.newest.counts();
        let q = self.counted.lock().unwrap_or_else(PoisonError::into_inner);
        Counts {
            came: q.came,
            late: q.late,
            kept,
            replaced,
        }
    }

    /// Stops it, and gives the ms that took.
    pub fn close(mut self) -> f64 {
        self.stop()
    }

    fn stop(&mut self) -> f64 {
        let t = now_ns();
        self.newest.close();
        // SAFETY: both may be called from any thread. stopRunning returns
        // once it has stopped.
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        }
        let center = NSNotificationCenter::defaultCenter();
        for o in self.observers.drain(..) {
            let o: &AnyObject = (*o).as_ref();
            // SAFETY: an observer this made.
            unsafe { center.removeObserver(o) };
        }
        ms_since(t)
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Sets the format and the rate. A range's own durations are used at its
/// ends, where a computed one could fall just outside and raise an exception.
///
/// # Safety
///
/// The device's lock is held, and `picked` comes from its formats.
unsafe fn set(device: &AVCaptureDevice, picked: Picked) {
    // SAFETY: as the caller promises.
    unsafe {
        let Some(format) = device.formats().iter().nth(picked.format) else {
            return;
        };
        let Some(range) = format
            .videoSupportedFrameRateRanges()
            .iter()
            .nth(picked.range)
        else {
            return;
        };
        let duration = if (picked.fps - range.maxFrameRate()).abs() < 0.01 {
            range.minFrameDuration()
        } else if (picked.fps - range.minFrameRate()).abs() < 0.01 {
            range.maxFrameDuration()
        } else {
            objc2_core_media::CMTime::new((1_000_000.0 / picked.fps).round() as i64, 1_000_000)
        };
        device.setActiveFormat(&format);
        device.setActiveVideoMinFrameDuration(duration);
        device.setActiveVideoMaxFrameDuration(duration);
    }
}

/// Output settings for NV12, which is what cameras give and Vision takes.
fn nv12() -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: a constant; CFString and NSString are toll-free bridged.
    let key = unsafe { &*(&raw const *kCVPixelBufferPixelFormatTypeKey).cast::<NSString>() };
    let value = NSNumber::new_u32(NV12);
    let value: &AnyObject = value.as_ref();
    NSDictionary::from_slices(&[key], &[value])
}

/// Sends what the session and the device say to `events`.
fn observe(
    session: &AVCaptureSession,
    device: &AVCaptureDevice,
    events: &Sender<String>,
) -> Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> {
    let center = NSNotificationCenter::defaultCenter();
    let on = |name: &NSNotificationName, from: &AnyObject, what: &'static str| {
        let events = events.clone();
        let block = RcBlock::new(move |n: NonNull<NSNotification>| {
            // SAFETY: alive for the length of the call.
            let why = error_of(unsafe { n.as_ref() });
            let _ = events.send(why.map_or(what.into(), |w| format!("{what}: {w}")));
        });
        // SAFETY: the block only sends on a channel, from any thread.
        unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(name), Some(from), None, &block)
        }
    };
    // SAFETY: constants of the framework's.
    unsafe {
        vec![
            on(
                AVCaptureSessionDidStartRunningNotification,
                session,
                "the session started",
            ),
            on(
                AVCaptureSessionDidStopRunningNotification,
                session,
                "the session stopped",
            ),
            on(
                AVCaptureSessionRuntimeErrorNotification,
                session,
                "the session failed",
            ),
            on(
                AVCaptureSessionWasInterruptedNotification,
                session,
                "the session was interrupted",
            ),
            on(
                AVCaptureSessionInterruptionEndedNotification,
                session,
                "the interruption ended",
            ),
            on(
                AVCaptureDeviceWasDisconnectedNotification,
                device,
                "the camera was unplugged",
            ),
        ]
    }
}

fn error_of(n: &NSNotification) -> Option<String> {
    // SAFETY: a constant of the framework's.
    let e = n
        .userInfo()?
        .objectForKey(unsafe { AVCaptureSessionErrorKey })?;
    e.downcast_ref::<NSError>().map(describe)
}
