// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera through CoreMediaIO, one layer below AVFoundation. macOS runs
//! its hand gestures' recognition on AVFoundation's frames, in the process
//! that reads them, at 5 to 11% of a core, and no setting stopped it. An open
//! camera costs 0.2 to 0.3% here (Spike O).
//!
//! AVFoundation is asked only which cameras there are, and whether Hootkey
//! may use one. Neither turns a camera on or asks the user.
//!
//! CoreMediaIO puts each sample in a queue and calls [`altered`] on a thread
//! of its own. It lets 5 a second through ([`Cadence`]), and leaves the
//! newest in the [`Mailbox`] that the gaze thread waits on (D-071). The
//! camera itself may be faster, by our own setting or another app's: see
//! [`Sharing`].
//!
//! A sample is lent to the reader for one read and released right after. Its
//! pixels are the system's own, and nothing is copied.

#![allow(unsafe_code, reason = "CoreMediaIO's and AVFoundation's calls")]

use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull, null_mut};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureDevice, AVCaptureDeviceDiscoverySession,
    AVCaptureDevicePosition, AVCaptureDeviceTypeBuiltInWideAngleCamera,
    AVCaptureDeviceTypeContinuityCamera, AVCaptureDeviceTypeExternal, AVMediaType,
    AVMediaTypeVideo,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMSimpleQueue, CMVideoFormatDescriptionGetDimensions,
};
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::NSArray;

use super::cmio;
use crate::camera::{Camera, CameraError, CameraInfo, FPS, Mailbox, Waited, Wake};
use crate::mac_camera::{Device, Kind, Sharing, Size, pick_rate, pick_size, readable};
use crate::source::{Cadence, Timing};

fn video() -> Result<&'static AVMediaType, CameraError> {
    // SAFETY: a constant of the framework's.
    unsafe { AVMediaTypeVideo }.ok_or(CameraError::Missing("media type on this macOS"))
}

/// The cameras macOS lists, opening none.
pub fn cameras() -> Result<Vec<(Kind, CameraInfo)>, CameraError> {
    // SAFETY: constants of the framework's, all in macOS 14, our minimum.
    let types = unsafe {
        NSArray::from_slice(&[
            AVCaptureDeviceTypeBuiltInWideAngleCamera,
            AVCaptureDeviceTypeExternal,
            AVCaptureDeviceTypeContinuityCamera,
        ])
    };
    let video = video()?;
    // The gaze thread has no pool of its own.
    Ok(autoreleasepool(|_| {
        // SAFETY: device types and a media type, as the call wants.
        let devices = unsafe {
            AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(
                &types,
                Some(video),
                AVCaptureDevicePosition::Unspecified,
            )
            .devices()
        };
        devices.iter().map(listed).collect()
    }))
}

fn listed(device: Retained<AVCaptureDevice>) -> (Kind, CameraInfo) {
    // SAFETY: plain getters, and a constant.
    unsafe {
        // First: to an app without `NSCameraUseContinuityCameraDeviceType`
        // in its Info.plist, macOS gives an iPhone a built-in camera's type.
        let kind = if device.isContinuityCamera() {
            Kind::Phone
        } else if *device.deviceType() == *AVCaptureDeviceTypeBuiltInWideAngleCamera {
            Kind::BuiltIn
        } else {
            Kind::External
        };
        let info = CameraInfo {
            id: device.uniqueID().to_string(),
            name: device.localizedName().to_string(),
        };
        (kind, info)
    }
}

/// Whether the user lets Hootkey use the camera. Doesn't ask them.
fn allowed() -> Result<bool, CameraError> {
    let video = video()?;
    let status = autoreleasepool(|_| {
        // SAFETY: asks with the media type the call is for.
        unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) }
    });
    Ok(status == AVAuthorizationStatus::Authorized)
}

/// A sample from the camera, with its picture. The picture never leaves
/// memory.
pub struct Sample(CFRetained<CMSampleBuffer>);

// SAFETY: a sample isn't changed once it is delivered, and its retain count
// is atomic.
unsafe impl Send for Sample {}

impl fmt::Debug for Sample {
    /// Never what is in it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sample")
    }
}

impl Sample {
    /// One that wasn't a camera's.
    #[cfg(test)]
    pub fn of(sample: CFRetained<CMSampleBuffer>) -> Self {
        Self(sample)
    }

    pub fn picture(&self) -> Option<CFRetained<CVPixelBuffer>> {
        // SAFETY: a getter that retains the picture.
        unsafe { self.0.image_buffer() }
    }
}

/// Where CoreMediaIO's thread leaves the camera's frames: None while no
/// camera is open. One for all cameras of a gaze thread, kept for the rest
/// of the process, so a call that comes late finds nothing to do.
#[derive(Debug, Default)]
pub struct Incoming(Mutex<Option<Running>>);

#[derive(Debug)]
struct Running {
    queue: CFRetained<CMSimpleQueue>,
    mailbox: Arc<Mailbox<Sample>>,
    cadence: Cadence,
}

// SAFETY: the queue is made to be filled on one thread and emptied on
// another, and it is only emptied under the mutex.
unsafe impl Send for Running {}

impl Running {
    /// Empties the queue, and gives its newest sample.
    fn newest(&mut self) -> Option<Sample> {
        let mut newest = None;
        // SAFETY: what is in the queue are samples, each ours to release once
        // it is taken out.
        while let Some(p) = NonNull::new(unsafe { self.queue.dequeue() }.cast_mut()) {
            // SAFETY: as above.
            newest = Some(Sample(unsafe { CFRetained::from_raw(p.cast()) }));
        }
        newest
    }

    /// The newest sample goes to the mailbox, if a frame is due.
    fn take(&mut self) {
        if let Some(sample) = self.newest()
            && self.cadence.take(Instant::now())
        {
            self.mailbox.put(sample);
        }
    }
}

impl Drop for Running {
    /// The queue doesn't release what is in it.
    fn drop(&mut self) {
        self.newest();
    }
}

/// CoreMediaIO's call when the queue has a sample.
unsafe extern "C" fn altered(_stream: u32, _token: *mut c_void, incoming: *mut c_void) {
    // SAFETY: the `Incoming` that `Stream::start` gave with this function. It
    // is never freed.
    let Some(incoming) = (unsafe { incoming.cast::<Incoming>().as_ref() }) else {
        return;
    };
    // The camera is being started or stopped if it is taken: the samples wait
    // for the next call, or go with the queue.
    if let Ok(mut running) = incoming.0.try_lock()
        && let Some(running) = running.as_mut()
    {
        running.take();
    }
}

/// A format and a rate that the camera was set to.
#[derive(Debug)]
pub struct Setting {
    format: CFRetained<CMFormatDescription>,
    /// None if the camera doesn't say, and in what Hootkey made if it set
    /// no rate. Then the rate isn't compared.
    fps: Option<f64>,
}

impl PartialEq for Setting {
    fn eq(&self, other: &Self) -> bool {
        // A rate is a ratio of whole numbers: 1% is for the rounding.
        let rate = match (self.fps, other.fps) {
            (Some(a), Some(b)) => (a - b).abs() <= 0.01 * a,
            _ => true,
        };
        size(&self.format) == size(&other.format) && rate
    }
}

fn size(format: &CMFormatDescription) -> Size {
    // SAFETY: plain getters on a video format.
    let (d, pixels) = unsafe {
        (
            CMVideoFormatDescriptionGetDimensions(format),
            format.media_sub_type(),
        )
    };
    Size {
        width: d.width.unsigned_abs(),
        height: d.height.unsigned_abs(),
        pixels,
    }
}

/// A device and its stream of frames.
#[derive(Debug)]
struct Stream {
    device: u32,
    stream: u32,
    incoming: &'static Incoming,
    mailbox: Arc<Mailbox<Sample>>,
    /// The queue was taken, so it is to be given back.
    open: bool,
    /// Hootkey set the rate, or tried to, and not only the format: putting
    /// the old setting back puts its rate back too.
    rate_set: bool,
}

impl Stream {
    fn set_running(&self, to: Option<Running>) {
        *self
            .incoming
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = to;
    }
}

impl Device for Stream {
    type Setting = Setting;

    fn in_use(&self) -> bool {
        cmio::running(self.device).unwrap_or(true)
    }

    fn setting(&self) -> Option<Setting> {
        Some(Setting {
            format: cmio::format(self.stream)?,
            fps: cmio::rate(self.stream),
        })
    }

    fn readable_now(&self) -> bool {
        cmio::format(self.stream).is_some_and(|f| readable(&size(&f)))
    }

    fn made(&self) -> Option<Setting> {
        Some(Setting {
            format: cmio::format(self.stream)?,
            fps: cmio::rate(self.stream).filter(|_| self.rate_set),
        })
    }

    fn set_ours(&mut self) -> Result<(), CameraError> {
        self.rate_set = false;
        let formats = cmio::formats(self.stream);
        let sizes: Vec<Size> = formats.iter().map(|f| size(f)).collect();
        let i = pick_size(&sizes).ok_or(CameraError::Missing("format that gaze reads"))?;
        cmio::set_format(self.stream, &formats[i])?;
        // The rates are the format's. A camera that names none keeps its own.
        if let Some(fps) = pick_rate(&cmio::rates(self.stream)) {
            self.rate_set = true;
            cmio::set_rate(self.stream, fps)?;
        }
        Ok(())
    }

    fn put_back(&mut self, to: &Setting) {
        let back = cmio::set_format(self.stream, &to.format).and_then(|()| match to.fps {
            Some(fps) if self.rate_set => cmio::set_rate(self.stream, fps),
            _ => Ok(()),
        });
        if let Err(e) = back {
            tracing::warn!("gaze: the camera's old settings weren't put back: {e}");
        }
    }

    fn start(&mut self) -> Result<(), CameraError> {
        let refcon = ptr::from_ref(self.incoming).cast_mut().cast();
        // Before the call: if it fails partway, the queue is given back too.
        self.open = true;
        // SAFETY: the `Incoming` that `altered` expects, which is never
        // freed.
        let queue = unsafe { cmio::queue(self.stream, Some(altered), refcon) }?
            .ok_or(CameraError::Missing("queue of frames"))?;
        self.set_running(Some(Running {
            queue,
            mailbox: Arc::clone(&self.mailbox),
            // By the clock alone: another app may change the camera's rate.
            cadence: Cadence::new(Timing::DEFAULT.frame_gap),
        }));
        cmio::start(self.device, self.stream)
    }

    fn stop(&mut self) {
        if !std::mem::take(&mut self.open) {
            return;
        }
        if let Err(e) = cmio::stop(self.device, self.stream) {
            tracing::warn!("gaze: the camera may still be on: {e}");
        }
        // SAFETY: takes the function back, so nothing is expected of the
        // pointer. An error changes nothing: what is left finds no camera.
        let _ = unsafe { cmio::queue(self.stream, None, null_mut()) };
        self.set_running(None);
        self.mailbox.clear();
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }

    fn wait_unless_woken(&mut self, time: Duration) -> bool {
        self.mailbox.woken_within(time)
    }
}

/// A camera that gaze reads. Dropping it closes it.
#[derive(Debug)]
pub struct CmioCamera {
    sharing: Sharing<Stream>,
    mailbox: Arc<Mailbox<Sample>>,
}

impl CmioCamera {
    pub fn open(info: &CameraInfo, incoming: &'static Incoming) -> Result<Self, CameraError> {
        if !allowed()? {
            return Err(CameraError::NotAllowed);
        }
        // Listed by AVFoundation, but unknown to CoreMediaIO.
        let device = cmio::device(&info.id).ok_or(CameraError::Missing("device in CoreMediaIO"))?;
        let stream = cmio::stream(device).ok_or(CameraError::Missing("stream of frames"))?;
        let mailbox = Arc::<Mailbox<Sample>>::default();
        let stream = Stream {
            device,
            stream,
            incoming,
            mailbox: Arc::clone(&mailbox),
            open: false,
            rate_set: false,
        };
        Ok(Self {
            sharing: Sharing::open(stream, Instant::now())?,
            mailbox,
        })
    }
}

impl Camera for CmioCamera {
    type Frame<'a> = Sample;

    fn read(&mut self, timeout: Duration, f: &mut dyn FnMut(&Sample)) -> Result<bool, CameraError> {
        // The look every 5 minutes ends by then too, or when woken.
        let start = Instant::now();
        let until = start.checked_add(timeout);
        self.sharing.check(start, until)?;
        match self.mailbox.wait(timeout.saturating_sub(start.elapsed())) {
            Waited::Got(sample) => {
                f(&sample);
                Ok(true)
            }
            Waited::Woken | Waited::TimedOut => Ok(false),
        }
    }

    fn waker(&self) -> Arc<dyn Wake> {
        Arc::clone(&self.mailbox) as Arc<dyn Wake>
    }

    /// The rate these frames come at, not the camera's own: the gaze thread
    /// takes each of them.
    fn frame_rate(&self) -> Option<f64> {
        Some(f64::from(FPS))
    }
}

impl Drop for CmioCamera {
    fn drop(&mut self) {
        // The gaze thread's control may hold on to the mailbox as its waker.
        self.mailbox.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::pictures::{picture, sample};
    use crate::mac_camera::CAMERA_FPS;

    /// Whatever cameras this Mac has: listing them and reading their formats
    /// turns none on and needs no permission.
    #[test]
    fn every_camera_here_has_a_format_that_gaze_reads() {
        for (kind, info) in cameras().unwrap() {
            let Some(stream) = cmio::device(&info.id).and_then(cmio::stream) else {
                // An iPhone in its owner's pocket is listed without one.
                assert_eq!(kind, Kind::Phone, "a camera has no stream");
                continue;
            };
            let sizes: Vec<Size> = cmio::formats(stream).iter().map(|f| size(f)).collect();
            let picked = pick_size(&sizes).map(|i| sizes[i]);
            let rates = cmio::rates(stream);
            println!(
                "{kind:?}: {} formats, {picked:?}; {rates:?} fps now, of which {:?} for {CAMERA_FPS}",
                sizes.len(),
                pick_rate(&rates)
            );
            assert!(picked.is_some());
        }
    }

    #[test]
    fn a_sample_says_nothing_of_its_picture() {
        // What the mailbox prints, should a log line ever hold it.
        let m = Mailbox::<Sample>::default();
        m.put(sample(&picture(|_, _| 100.0, |_, _| false)));
        let said = format!("{m:?}");
        assert!(said.contains("item: Some(Sample)"), "{said}");
    }

    #[test]
    fn a_rate_that_hootkey_didnt_set_isnt_compared() {
        let format = || {
            let s = sample(&picture(|_, _| 100.0, |_, _| false));
            // SAFETY: a getter that retains the format.
            unsafe { s.0.format_description() }.unwrap()
        };
        let at = |fps| Setting {
            format: format(),
            fps,
        };
        assert_eq!(at(Some(10.0)), at(Some(10.04)));
        assert_ne!(at(Some(10.0)), at(Some(30.0)));
        assert_eq!(at(None), at(Some(30.0)));
        assert_eq!(at(Some(30.0)), at(None));
    }
}
