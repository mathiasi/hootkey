// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey --measure` on the Mac: when hints are really on screen (t2),
//! not only handed to the window server (t1). Spike J's method (D-031): the
//! overlay paints its marker with each show, magenta for even shows and
//! yellow for odd ones, and a ScreenCaptureKit stream per display watches
//! only the marker's square. Each complete frame in which the marker shows
//! another colour than before is reported with the time macOS put that
//! frame on screen.
//!
//! It needs Screen Recording, for this use only (M3.md, Permissions). Only
//! the square's middle pixel is read, and no pixels are kept or written
//! anywhere. The streams start and stop on a thread of their own, since
//! ScreenCaptureKit answers through completion handlers that can take
//! seconds.

#![allow(
    unsafe_code,
    reason = "ScreenCaptureKit's classes and completion handlers, Core Media's attachments, Core Video's pixel buffers and the host clock"
)]

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use hootkey_core::{Monitor, MonitorId, Timestamp};
use hootkey_overlay::mac::{MARKER, marker_rgb};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess, kCGColorSpaceSRGB,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSError, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoDisplayTime, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

/// The marker appeared on `monitor` in the colour of shows with this
/// parity, in the frame put on screen `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerSeen {
    pub monitor: MonitorId,
    /// `show % 2` of the show that painted it (see [`hootkey_overlay::Presented::show`]).
    pub parity: u64,
    pub at: Timestamp,
}

/// Whether Hootkey may record the screen.
pub fn allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

/// Asks for Screen Recording: macOS lists Hootkey under it, switched off,
/// and may show its own alert. True if it is allowed already.
pub fn ask() -> bool {
    CGRequestScreenCaptureAccess()
}

/// Each channel fully on or off, with room for the display's colour
/// profile, as Spike J read it: 0–85 is off and 170–255 on.
fn channel(v: u8) -> Option<bool> {
    match v {
        0..=85 => Some(false),
        170..=255 => Some(true),
        _ => None,
    }
}

/// Which parity of show painted this sRGB colour, if it is a marker colour
/// at all.
pub fn parity_of(rgb: [u8; 3]) -> Option<u64> {
    let seen = rgb.map(channel);
    [0, 1].into_iter().find(|&show| {
        let want = marker_rgb(show).map(|c| c >= 0.5);
        seen.iter().zip(want).all(|(s, w)| *s == Some(w))
    })
}

/// The host clock's ticks as [`Timestamp`]s. Both run on the same counter
/// (`Instant` reads `CLOCK_UPTIME_RAW`, which is `mach_absolute_time` in
/// nanoseconds), so one pair read together places every tick.
#[derive(Clone, Copy, Debug)]
struct Clock {
    ticks: i64,
    at: Timestamp,
    per_second: i64,
}

impl Clock {
    #[allow(
        deprecated,
        reason = "libc points to the mach2 crate, not worth it for two calls"
    )]
    fn now() -> Self {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `info` outlives the call.
        unsafe { libc::mach_timebase_info(&raw mut info) };
        let per_second = 1_000_000_000 * i64::from(info.denom) / i64::from(info.numer.max(1));
        let at = Timestamp::now();
        // SAFETY: takes no arguments and only reads a counter.
        let ticks = unsafe { libc::mach_absolute_time() };
        Self {
            ticks: i64::try_from(ticks).unwrap_or(i64::MAX),
            at,
            per_second,
        }
    }

    fn at(&self, ticks: i64) -> Timestamp {
        Timestamp::from_counter(ticks, self.ticks, self.at, self.per_second)
    }
}

struct Ivars {
    monitor: MonitorId,
    clock: Clock,
    seen: Sender<MarkerSeen>,
    /// What the marker showed in the newest complete frame.
    last: Mutex<Option<u64>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Output doesn't
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Output;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method has the protocol's signature.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Screen {
                self.frame(sample);
            }
        }
    }
);

impl Output {
    fn new(ivars: Ivars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        // SAFETY: NSObject's init takes nothing.
        unsafe { msg_send![super(this), init] }
    }

    fn frame(&self, sample: &CMSampleBuffer) {
        let ivars = self.ivars();
        let Some((ticks, rgb)) = read(sample) else {
            return;
        };
        let now = parity_of(rgb);
        let mut last = ivars.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(parity) = now
            && *last != now
        {
            let _ = ivars.seen.send(MarkerSeen {
                monitor: ivars.monitor,
                parity,
                at: ivars.clock.at(ticks),
            });
        }
        *last = now;
    }
}

/// The middle pixel of a complete frame, as sRGB, and the host time its
/// frame was put on screen.
fn read(sample: &CMSampleBuffer) -> Option<(i64, [u8; 3])> {
    // SAFETY: asks for what is there, without creating it.
    let attachments = unsafe { sample.sample_attachments_array(false) }?;
    // SAFETY: documented as an array of dictionaries with string keys.
    let attachments =
        unsafe { &*(&raw const *attachments).cast::<CFArray<CFDictionary<CFString, CFType>>>() };
    let info = attachments.get(0)?;
    let number = |key: &NSString| {
        // SAFETY: NSString and CFString are toll-free bridged.
        let key = unsafe { &*(&raw const *key).cast::<CFString>() };
        info.get(key)?.downcast_ref::<CFNumber>()?.as_i64()
    };
    // SAFETY: constants of the framework's.
    let (status, time) = unsafe { (SCStreamFrameInfoStatus, SCStreamFrameInfoDisplayTime) };
    if number(status)? != SCFrameStatus::Complete.0 as i64 {
        return None;
    }
    let ticks = number(time)?;
    // SAFETY: the sample is alive.
    let image = unsafe { sample.image_buffer() }?;
    // SAFETY: locked for reading, and unlocked below with the same flags.
    if unsafe { CVPixelBufferLockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    let (w, h) = (
        CVPixelBufferGetWidth(&image),
        CVPixelBufferGetHeight(&image),
    );
    let row = CVPixelBufferGetBytesPerRow(&image);
    let base = CVPixelBufferGetBaseAddress(&image).cast::<u8>();
    let pixel = (!base.is_null() && w > 0 && h > 0).then(|| {
        let offset = h / 2 * row + w / 2 * 4;
        // SAFETY: the pixel is inside the locked buffer, 4 bytes as BGRA.
        unsafe {
            [
                *base.add(offset + 2),
                *base.add(offset + 1),
                *base.add(offset),
            ]
        }
    });
    // SAFETY: locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(&image, CVPixelBufferLockFlags::ReadOnly) };
    Some((ticks, pixel?))
}

/// Lets a framework object cross a channel from its completion handler.
struct Sent<T>(T);

// SAFETY: the content is only used by the thread that waits for it.
unsafe impl<T> Send for Sent<T> {}

/// How long a completion handler may take.
const ANSWER: Duration = Duration::from_secs(10);

fn shareable() -> Result<Retained<SCShareableContent>, String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: both are null or valid for the length of the call.
            let result = unsafe {
                Retained::retain(content).ok_or_else(|| {
                    error.as_ref().map_or("no content".into(), |e| {
                        e.localizedDescription().to_string()
                    })
                })
            };
            let _ = sender.send(Sent(result));
        },
    );
    // SAFETY: the handler only uses what it is passed.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, true, &handler,
        );
    }
    let Sent(result) = receiver
        .recv_timeout(ANSWER)
        .map_err(|_| "no answer about what can be captured")?;
    result
}

fn wait(
    what: &str,
    start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: null, or valid for the length of the call.
        let error = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        let _ = sender.send(error);
    });
    start(&handler);
    match receiver.recv_timeout(ANSWER) {
        Ok(None) => Ok(()),
        Ok(Some(e)) => Err(format!("{what}: {e}")),
        Err(_) => Err(format!("{what}: no answer")),
    }
}

/// The streams, one per display, and what they report to.
struct Streams {
    streams: Vec<Retained<SCStream>>,
    /// Kept alive: a stream doesn't keep its output.
    _outputs: Vec<Retained<Output>>,
    _queue: DispatchRetained<DispatchQueue>,
}

impl Streams {
    /// Watches the marker on each of `monitors`. Ids are display ids.
    fn start(monitors: &[Monitor], seen: &Sender<MarkerSeen>) -> Result<Self, String> {
        let content = shareable()?;
        // SAFETY: a plain getter on content that is kept alive here.
        let available = unsafe { content.displays() };
        let queue = DispatchQueue::new("hootkey-measure", None);
        let clock = Clock::now();
        let mut out = Self {
            streams: Vec::new(),
            _outputs: Vec::new(),
            _queue: queue.clone(),
        };
        let (x, y, side) = MARKER;
        for m in monitors {
            let display = available
                .iter()
                // SAFETY: a plain getter.
                .find(|d| unsafe { d.displayID() } == m.id.0)
                .ok_or(format!("display {} can't be captured", m.id.0))?;
            let output = Output::new(Ivars {
                monitor: m.id,
                clock,
                seen: seen.clone(),
                last: Mutex::new(None),
            });
            // SAFETY: setters and initialisers with plain values; the queue
            // and the output are kept for as long as the stream.
            let stream = unsafe {
                let filter = SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &NSArray::new(),
                );
                let config = SCStreamConfiguration::new();
                config.setSourceRect(CGRect {
                    origin: CGPoint { x, y },
                    size: CGSize {
                        width: side,
                        height: side,
                    },
                });
                config.setWidth(side as usize);
                config.setHeight(side as usize);
                config.setPixelFormat(kCVPixelFormatType_32BGRA);
                config.setColorSpaceName(kCGColorSpaceSRGB);
                config.setShowsCursor(false);
                config.setQueueDepth(8);
                // At most every 1/240 s, so that no frame is held back.
                config.setMinimumFrameInterval(CMTime {
                    value: 1,
                    timescale: 240,
                    flags: CMTimeFlags::Valid,
                    epoch: 0,
                });
                let stream = SCStream::initWithFilter_configuration_delegate(
                    SCStream::alloc(),
                    &filter,
                    &config,
                    None,
                );
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        ProtocolObject::from_ref(&*output),
                        SCStreamOutputType::Screen,
                        Some(&queue),
                    )
                    .map_err(|e| e.localizedDescription().to_string())?;
                stream
            };
            wait("starting capture", |handler| {
                // SAFETY: the handler only uses what it is passed.
                unsafe { stream.startCaptureWithCompletionHandler(Some(handler)) };
            })?;
            out.streams.push(stream);
            out._outputs.push(output);
        }
        Ok(out)
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        for stream in &self.streams {
            let stopped = wait("stopping capture", |handler| {
                // SAFETY: the handler only uses what it is passed.
                unsafe { stream.stopCaptureWithCompletionHandler(Some(handler)) };
            });
            if let Err(e) = stopped {
                tracing::warn!("measuring: {e}");
            }
        }
    }
}

/// Watches the marker on every display, on a thread of its own, until it is
/// dropped. Sightings go to `seen`.
#[derive(Debug)]
pub struct Measure {
    stop: Sender<()>,
}

impl Measure {
    pub fn start(monitors: &[Monitor], seen: Sender<MarkerSeen>) -> Self {
        let (stop, stopped) = mpsc::channel();
        let monitors = monitors.to_vec();
        let spawned = thread::Builder::new()
            .name("hootkey-measure".into())
            .spawn(move || watch(&monitors, &seen, &stopped));
        if let Err(e) = spawned {
            tracing::warn!("measuring: can't start its thread: {e}");
        }
        Self { stop }
    }
}

impl Drop for Measure {
    fn drop(&mut self) {
        // The thread stops the streams; nobody waits for it.
        let _ = self.stop.send(());
    }
}

fn watch(monitors: &[Monitor], seen: &Sender<MarkerSeen>, stop: &Receiver<()>) {
    let streams = match Streams::start(monitors, seen) {
        Ok(s) => {
            tracing::info!(displays = monitors.len(), "measuring: watching the marker");
            s
        }
        Err(e) => {
            tracing::warn!("measuring: invokes are logged without t2: {e}");
            return;
        }
    };
    // Until dropped, or the app is gone.
    let _ = stop.recv();
    drop(streams);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_colours_give_their_parity() {
        assert_eq!(parity_of([255, 0, 255]), Some(0), "magenta: even shows");
        assert_eq!(parity_of([255, 255, 0]), Some(1), "yellow: odd shows");
        // A display profile moves them a little.
        assert_eq!(parity_of([236, 30, 240]), Some(0));
        assert_eq!(parity_of([250, 245, 70]), Some(1));
    }

    #[test]
    fn other_colours_have_none() {
        assert_eq!(parity_of([255, 255, 255]), None);
        assert_eq!(parity_of([0, 0, 0]), None);
        assert_eq!(parity_of([255, 0, 0]), None);
        assert_eq!(parity_of([128, 0, 255]), None, "between off and on");
    }

    #[test]
    fn host_ticks_become_timestamps() {
        let clock = Clock::now();
        let later = clock.ticks + clock.per_second / 1000;
        let at = clock.at(later);
        let ms = at.duration_since(clock.at).as_secs_f64() * 1000.0;
        assert!((ms - 1.0).abs() < 0.01, "{ms}");
        // A tick read now is close to now.
        let now = Clock::now();
        let gap = clock.at(now.ticks).0.abs_diff(now.at.0);
        assert!(gap < 1_000_000, "{gap} ns");
    }
}
