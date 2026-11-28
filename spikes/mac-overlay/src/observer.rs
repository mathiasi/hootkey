// SPDX-License-Identifier: GPL-3.0-or-later
//! Watches the marker on every display with ScreenCaptureKit, and records
//! each change of its colour with the frame's display time.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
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
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoDisplayTime, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

use crate::clock;
use crate::hints::{MARKER, code};
use crate::stage::Display;

pub fn allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

pub fn ask() -> bool {
    CGRequestScreenCaptureAccess()
}

/// The marker's colour code became `code` in the frame displayed at `at`.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub at: u64,
    pub code: u8,
}

/// What one display's marker has shown.
#[derive(Debug, Default)]
pub struct Record {
    pub changes: Vec<Change>,
    pub frames: usize,
}

struct Ivars {
    record: Arc<Mutex<Record>>,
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
            if kind == SCStreamOutputType::Screen
                && let Some(change) = read(sample)
                && let Ok(mut record) = self.ivars().record.lock()
            {
                record.frames += 1;
                if record.changes.last().is_none_or(|c| c.code != change.code) {
                    record.changes.push(change);
                }
            }
        }
    }
);

impl Output {
    fn new(record: Arc<Mutex<Record>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars { record });
        // SAFETY: NSObject's init takes nothing.
        unsafe { msg_send![super(this), init] }
    }
}

/// The colour at the middle of a complete frame, and when it was displayed.
fn read(sample: &CMSampleBuffer) -> Option<Change> {
    // SAFETY: asks for what is there, without creating it.
    let attachments = unsafe { sample.sample_attachments_array(false) }?;
    // SAFETY: documented as an array of dictionaries with string keys.
    let attachments =
        unsafe { &*(&raw const *attachments).cast::<CFArray<CFDictionary<CFString, CFType>>>() };
    let info = attachments.get(0)?;
    let number = |key: &objc2_foundation::NSString| {
        // SAFETY: NSString and CFString are toll-free bridged.
        let key = unsafe { &*(&raw const *key).cast::<CFString>() };
        info.get(key)?.downcast_ref::<CFNumber>()?.as_i64()
    };
    // SAFETY: constants of the framework's.
    let (status, time) = unsafe { (SCStreamFrameInfoStatus, SCStreamFrameInfoDisplayTime) };
    if number(status)? != SCFrameStatus::Complete.0 as i64 {
        return None;
    }
    let at = clock::ns(number(time)? as u64);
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
    let [r, g, b] = pixel?;
    Some(Change {
        at,
        code: code(r, g, b),
    })
}

pub struct Observer {
    streams: Vec<Retained<SCStream>>,
    /// Kept alive: a stream doesn't keep its output.
    _outputs: Vec<Retained<Output>>,
    _queue: DispatchRetained<DispatchQueue>,
    pub records: Vec<Arc<Mutex<Record>>>,
}

/// Lets a framework object cross the channel from its completion handler.
struct Sent<T>(T);

// SAFETY: the content is immutable, and only used by the thread that waits
// for it.
unsafe impl<T> Send for Sent<T> {}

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
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "no answer about what can be captured")?;
    result
}

impl Observer {
    /// Watches `MARKER` × `MARKER` points at `markers[i]` on display `i`.
    pub fn start(displays: &[Display], markers: &[(f64, f64)]) -> Result<Self, String> {
        let content = shareable()?;
        // SAFETY: plain getters on content that is kept alive here.
        let available = unsafe { content.displays() };
        let queue = DispatchQueue::new("hootkey.observer", None);
        let mut out = Self {
            streams: Vec::new(),
            _outputs: Vec::new(),
            _queue: queue.clone(),
            records: Vec::new(),
        };
        for (d, &(x, y)) in displays.iter().zip(markers) {
            // SAFETY: plain getters.
            let display = available
                .iter()
                .find(|a| unsafe { a.displayID() } == d.id)
                .ok_or(format!("{} can't be captured", d.name))?;
            let record = Arc::new(Mutex::new(Record::default()));
            let output = Output::new(record.clone());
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
                        width: MARKER,
                        height: MARKER,
                    },
                });
                config.setWidth(MARKER as usize);
                config.setHeight(MARKER as usize);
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
            out.records.push(record);
        }
        Ok(out)
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        for stream in &self.streams {
            let stopped = wait("stopping capture", |handler| {
                // SAFETY: the handler only uses what it is passed.
                unsafe { stream.stopCaptureWithCompletionHandler(Some(handler)) };
            });
            if let Err(e) = stopped {
                eprintln!("{e}");
            }
        }
    }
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
    match receiver.recv_timeout(Duration::from_secs(10)) {
        Ok(None) => Ok(()),
        Ok(Some(e)) => Err(format!("{what}: {e}")),
        Err(_) => Err(format!("{what}: no answer")),
    }
}
