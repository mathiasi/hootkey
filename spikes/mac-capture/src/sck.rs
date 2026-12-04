// SPDX-License-Identifier: GPL-3.0-or-later
//! ScreenCaptureKit as the spike uses it: displays, filters, streams with
//! their frames' info, and screenshots. As `crates/hootkey/src/mac/
//! measure.rs` does, but for whole displays.

use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
    Type,
};
use objc2_core_graphics::{
    CGDataProvider, CGDisplayCopyDisplayMode, CGDisplayMode, CGImage,
    CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess, kCGColorSpaceSRGB,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSError, NSString};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCRunningApplication, SCScreenshotManager,
    SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamFrameInfoContentRect, SCStreamFrameInfoContentScale, SCStreamFrameInfoDirtyRects,
    SCStreamFrameInfoDisplayTime, SCStreamFrameInfoScaleFactor, SCStreamFrameInfoScreenRect,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType, SCWindow,
};

use crate::util::now_ns;

pub fn allowed() -> bool {
    CGPreflightScreenCaptureAccess()
}

pub fn ask() -> bool {
    CGRequestScreenCaptureAccess()
}

/// A rectangle in points or pixels, top-left origin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn area(&self) -> f64 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    pub fn union(&self, o: &R) -> R {
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = (self.x + self.w).max(o.x + o.w);
        let y1 = (self.y + self.h).max(o.y + o.h);
        R::new(x0, y0, x1 - x0, y1 - y0)
    }

    pub fn scaled(&self, k: f64) -> R {
        R::new(self.x * k, self.y * k, self.w * k, self.h * k)
    }

    pub fn cg(&self) -> CGRect {
        CGRect {
            origin: CGPoint {
                x: self.x,
                y: self.y,
            },
            size: CGSize {
                width: self.w,
                height: self.h,
            },
        }
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!([self.x, self.y, self.w, self.h])
    }
}

/// A display, as ScreenCaptureKit lists it.
pub struct Display {
    pub id: u32,
    /// In global points, top-left origin.
    pub frame: R,
    /// Its backing store in pixels.
    pub px: (usize, usize),
    pub scale: f64,
    pub sc: Retained<SCDisplay>,
}

// SAFETY: SCDisplay is an immutable description, used from any thread.
unsafe impl Send for Display {}
// SAFETY: as above.
unsafe impl Sync for Display {}

impl Display {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id, "frame": self.frame.json(),
            "px": [self.px.0, self.px.1], "scale": self.scale,
        })
    }
}

/// Lets a framework object cross a channel from its completion handler.
struct Sent<T>(T);

// SAFETY: the content is only used by the thread that waits for it.
unsafe impl<T> Send for Sent<T> {}

const ANSWER: Duration = Duration::from_secs(10);

fn describe(e: &NSError) -> String {
    format!("{} ({} {})", e.localizedDescription(), e.domain(), e.code())
}

pub fn content() -> Result<Retained<SCShareableContent>, String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: both are null or valid for the length of the call.
            let result = unsafe {
                Retained::retain(content)
                    .ok_or_else(|| error.as_ref().map_or("no content".into(), describe))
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

pub fn displays(content: &SCShareableContent) -> Vec<Display> {
    // SAFETY: plain getters on content kept alive here.
    let list = unsafe { content.displays() };
    let mut out: Vec<Display> = list
        .iter()
        .map(|d| {
            // SAFETY: plain getters.
            let (id, f) = unsafe { (d.displayID(), d.frame()) };
            let frame = R::new(f.origin.x, f.origin.y, f.size.width, f.size.height);
            let mode: Option<CFRetained<CGDisplayMode>> = CGDisplayCopyDisplayMode(id);
            let pw = CGDisplayMode::pixel_width(mode.as_deref());
            let ph = CGDisplayMode::pixel_height(mode.as_deref());
            let scale = if frame.w > 0.0 {
                pw as f64 / frame.w
            } else {
                1.0
            };
            Display {
                id,
                frame,
                px: (pw, ph),
                scale,
                sc: d.clone(),
            }
        })
        .collect();
    // The main display (at 0,0) first.
    out.sort_by(|a, b| {
        (a.frame.x != 0.0 || a.frame.y != 0.0).cmp(&(b.frame.x != 0.0 || b.frame.y != 0.0))
    });
    out
}

/// This app, if ScreenCaptureKit lists it: it must have a window on screen.
pub fn own_app(content: &SCShareableContent) -> Option<Retained<SCRunningApplication>> {
    let me = std::process::id() as i32;
    // SAFETY: plain getters.
    unsafe { content.applications() }
        .iter()
        .find(|a| unsafe { a.processID() } == me)
}

/// This app's windows at normal window level that cover a whole display:
/// the spike's curtain. The overlay's panels cover them too, higher up.
pub fn curtain_windows(
    content: &SCShareableContent,
    displays: &[Display],
) -> Vec<Retained<SCWindow>> {
    let me = std::process::id() as i32;
    // SAFETY: plain getters.
    unsafe { content.windows() }
        .iter()
        .filter(|w| {
            let ours =
                unsafe { w.owningApplication() }.is_some_and(|a| unsafe { a.processID() } == me);
            let f = unsafe { w.frame() };
            let normal = unsafe { w.windowLayer() } == 0;
            ours && normal
                && displays.iter().any(|d| {
                    (f.origin.x - d.frame.x).abs() < 1.0
                        && (f.origin.y - d.frame.y).abs() < 1.0
                        && (f.size.width - d.frame.w).abs() < 1.0
                        && (f.size.height - d.frame.h).abs() < 1.0
                })
        })
        .collect()
}

pub fn filter(d: &Display, exclude: Option<&SCRunningApplication>) -> Retained<SCContentFilter> {
    filter_except(d, exclude, &[])
}

/// A display's filter, leaving out `exclude`'s windows but for `except`.
pub fn filter_except(
    d: &Display,
    exclude: Option<&SCRunningApplication>,
    except: &[Retained<SCWindow>],
) -> Retained<SCContentFilter> {
    let except: Vec<&SCWindow> = except.iter().map(|w| &**w).collect();
    // SAFETY: initialisers with objects that outlive the call.
    unsafe {
        match exclude {
            Some(app) => SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                &d.sc,
                &NSArray::from_slice(&[app]),
                &NSArray::from_slice(&except),
            ),
            None => SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &d.sc,
                &NSArray::new(),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Res {
    Points,
    Pixels,
}

impl Res {
    pub fn name(self) -> &'static str {
        match self {
            Self::Points => "points",
            Self::Pixels => "pixels",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "points" => Ok(Self::Points),
            "pixels" => Ok(Self::Pixels),
            _ => Err(format!("{s}: points or pixels")),
        }
    }

    /// Output pixels per point on `d`.
    pub fn k(self, d: &Display) -> f64 {
        match self {
            Self::Points => 1.0,
            Self::Pixels => d.scale,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub res: Res,
    /// Part of the display, in its own points; the whole display if none.
    pub source: Option<R>,
    pub depth: isize,
    /// At most this many frames a second.
    pub fps: f64,
}

impl Cfg {
    pub fn new(res: Res, depth: isize, fps: f64) -> Self {
        Self {
            res,
            source: None,
            depth,
            fps,
        }
    }

    /// The output's size in pixels.
    pub fn size(&self, d: &Display) -> (usize, usize) {
        let (w, h) = self.source.map_or((d.frame.w, d.frame.h), |s| (s.w, s.h));
        let k = self.res.k(d);
        ((w * k).round() as usize, (h * k).round() as usize)
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "res": self.res.name(), "depth": self.depth, "fps": self.fps,
            "source": self.source.map(|s| s.json()),
        })
    }
}

pub fn configuration(d: &Display, c: &Cfg) -> Retained<SCStreamConfiguration> {
    let (w, h) = c.size(d);
    // SAFETY: setters with plain values.
    unsafe {
        let config = SCStreamConfiguration::new();
        if let Some(s) = c.source {
            config.setSourceRect(s.cg());
        }
        config.setWidth(w);
        config.setHeight(h);
        config.setCaptureResolution(match c.res {
            Res::Points => SCCaptureResolutionType::Nominal,
            Res::Pixels => SCCaptureResolutionType::Best,
        });
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setShowsCursor(false);
        config.setQueueDepth(c.depth);
        config.setMinimumFrameInterval(CMTime {
            value: (1_000_000.0 / c.fps).round() as i64,
            timescale: 1_000_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });
        config
    }
}

/// What a frame says about itself.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub status: i64,
    /// Host ticks.
    pub display_time: Option<u64>,
    pub dirty: Vec<R>,
    pub content_rect: Option<R>,
    pub screen_rect: Option<R>,
    pub scale_factor: Option<f64>,
    pub content_scale: Option<f64>,
}

fn number(v: &CFType) -> Option<f64> {
    v.downcast_ref::<CFNumber>()?.as_f64()
}

/// A `CGRect`'s dictionary representation.
fn rect(v: &CFType) -> Option<R> {
    let d = v.downcast_ref::<CFDictionary>()?;
    // SAFETY: a rect's dictionary has CFString keys.
    let d = unsafe { &*(&raw const *d).cast::<CFDictionary<CFString, CFType>>() };
    let get = |k: &'static str| {
        let v = d.get(&CFString::from_static_str(k))?;
        number(&v)
    };
    Some(R::new(get("X")?, get("Y")?, get("Width")?, get("Height")?))
}

fn info(sample: &CMSampleBuffer) -> Option<Info> {
    // SAFETY: asks for what is there, without creating it.
    let attachments = unsafe { sample.sample_attachments_array(false) }?;
    // SAFETY: documented as an array of dictionaries with string keys.
    let attachments =
        unsafe { &*(&raw const *attachments).cast::<CFArray<CFDictionary<CFString, CFType>>>() };
    let d = attachments.get(0)?;
    let get = |key: &NSString| {
        // SAFETY: NSString and CFString are toll-free bridged.
        let key = unsafe { &*(&raw const *key).cast::<CFString>() };
        d.get(key)
    };
    // SAFETY: constants of the framework's.
    let keys = unsafe {
        (
            SCStreamFrameInfoStatus,
            SCStreamFrameInfoDisplayTime,
            SCStreamFrameInfoDirtyRects,
            SCStreamFrameInfoContentRect,
            SCStreamFrameInfoScreenRect,
            SCStreamFrameInfoScaleFactor,
            SCStreamFrameInfoContentScale,
        )
    };
    let status = get(keys.0)?;
    let status = number(&status)? as i64;
    let mut out = Info {
        status,
        display_time: get(keys.1)
            .and_then(|v| v.downcast_ref::<CFNumber>()?.as_i64())
            .map(|t| t as u64),
        ..Info::default()
    };
    if let Some(list) = get(keys.2)
        && let Some(list) = list.downcast_ref::<CFArray>()
    {
        // SAFETY: an array of CF objects.
        let list = unsafe { &*(&raw const *list).cast::<CFArray<CFType>>() };
        out.dirty = list.iter().filter_map(|r| rect(&r)).collect();
    }
    out.content_rect = get(keys.3).and_then(|v| rect(&v));
    out.screen_rect = get(keys.4).and_then(|v| rect(&v));
    out.scale_factor = get(keys.5).and_then(|v| number(&v));
    out.content_scale = get(keys.6).and_then(|v| number(&v));
    Some(out)
}

/// A frame as it arrives, valid for the handler's call.
pub struct Frame<'a> {
    pub got: u64,
    pub info: Info,
    pub sample: &'a CMSampleBuffer,
}

impl Frame<'_> {
    pub fn hold(&self) -> Held {
        Held(self.sample.retain(), self.got)
    }
}

/// A frame kept past its handler, and when it arrived (host ns).
pub struct Held(pub CFRetained<CMSampleBuffer>, pub u64);

// SAFETY: a sample buffer is immutable once delivered; its pixels are read
// under a read-only lock.
unsafe impl Send for Held {}
// SAFETY: as above.
unsafe impl Sync for Held {}

#[allow(non_snake_case)]
#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferGetIOSurface(buffer: *const std::ffi::c_void) -> *const std::ffi::c_void;
    fn IOSurfaceGetID(surface: *const std::ffi::c_void) -> u32;
    fn IOSurfaceGetAllocSize(surface: *const std::ffi::c_void) -> usize;
}

/// The frame's IOSurface: its ID and its size in bytes. A stream's frames
/// come from a pool of them, which is the stream's memory.
pub fn surface(sample: &CMSampleBuffer) -> Option<(u32, usize)> {
    // SAFETY: the sample is alive.
    let buf = unsafe { sample.image_buffer() }?;
    // SAFETY: a pixel buffer; the surface isn't retained and is read at once.
    unsafe {
        let s = CVPixelBufferGetIOSurface((&raw const *buf).cast());
        if s.is_null() {
            return None;
        }
        Some((IOSurfaceGetID(s), IOSurfaceGetAllocSize(s)))
    }
}

/// A frame's pixels, locked for reading.
pub struct Pixels {
    buf: CFRetained<CVPixelBuffer>,
    base: NonNull<u8>,
    pub w: usize,
    pub h: usize,
    pub stride: usize,
}

impl Pixels {
    pub fn of(sample: &CMSampleBuffer) -> Option<Self> {
        // SAFETY: the sample is alive.
        let buf = unsafe { sample.image_buffer() }?;
        // SAFETY: locked for reading, unlocked in Drop with the same flags.
        if unsafe { CVPixelBufferLockBaseAddress(&buf, CVPixelBufferLockFlags::ReadOnly) } != 0 {
            return None;
        }
        let w = CVPixelBufferGetWidth(&buf);
        let h = CVPixelBufferGetHeight(&buf);
        let stride = CVPixelBufferGetBytesPerRow(&buf);
        let Some(base) = NonNull::new(CVPixelBufferGetBaseAddress(&buf).cast::<u8>()) else {
            // SAFETY: locked above.
            unsafe { CVPixelBufferUnlockBaseAddress(&buf, CVPixelBufferLockFlags::ReadOnly) };
            return None;
        };
        Some(Self {
            buf,
            base,
            w,
            h,
            stride,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the buffer is locked and holds `stride * h` bytes.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr(), self.stride * self.h) }
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        // SAFETY: locked in `of`.
        unsafe { CVPixelBufferUnlockBaseAddress(&self.buf, CVPixelBufferLockFlags::ReadOnly) };
    }
}

pub type Handler = Box<dyn Fn(&Frame<'_>) + Send + Sync>;
pub type Events = Box<dyn Fn(&str, Option<String>) + Send + Sync>;

pub struct OutputIvars {
    handler: Handler,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Output doesn't
    // implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = OutputIvars]
    pub struct Output;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method has the protocol's signature.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            let got = now_ns();
            if let Some(info) = info(sample) {
                (self.ivars().handler)(&Frame { got, info, sample });
            }
        }
    }
);

impl Output {
    fn new(handler: Handler) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars { handler });
        // SAFETY: NSObject's init takes nothing.
        unsafe { msg_send![super(this), init] }
    }
}

pub struct DelegateIvars {
    events: Events,
}

define_class!(
    // SAFETY: as for Output.
    #[unsafe(super(NSObject))]
    #[ivars = DelegateIvars]
    pub struct Delegate;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the methods have the protocol's signatures.
    unsafe impl SCStreamDelegate for Delegate {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _: &SCStream, error: &NSError) {
            (self.ivars().events)("did_stop", Some(describe(error)));
        }

        #[unsafe(method(streamDidBecomeActive:))]
        fn active(&self, _: &SCStream) {
            (self.ivars().events)("active", None);
        }

        #[unsafe(method(streamDidBecomeInactive:))]
        fn inactive(&self, _: &SCStream) {
            (self.ivars().events)("inactive", None);
        }
    }
);

impl Delegate {
    fn new(events: Events) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateIvars { events });
        // SAFETY: NSObject's init takes nothing.
        unsafe { msg_send![super(this), init] }
    }
}

/// Calls `start` with a completion handler and waits for it: the time it
/// took, in ms.
fn wait(
    what: &str,
    start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<f64, String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: null, or valid for the length of the call.
        let error = unsafe { error.as_ref() }.map(describe);
        let _ = sender.send((now_ns(), error));
    });
    let t0 = now_ns();
    start(&handler);
    match receiver.recv_timeout(ANSWER) {
        Ok((at, None)) => Ok(at.saturating_sub(t0) as f64 / 1e6),
        Ok((_, Some(e))) => Err(format!("{what}: {e}")),
        Err(_) => Err(format!("{what}: no answer")),
    }
}

/// A stream with its output, delegate and queue.
pub struct Stream {
    pub stream: Retained<SCStream>,
    pub filter: Retained<SCContentFilter>,
    _output: Retained<Output>,
    _delegate: Retained<Delegate>,
    _queue: DispatchRetained<DispatchQueue>,
}

// SAFETY: SCStream's methods may be called from any thread; the output and
// delegate are only called by the framework.
unsafe impl Send for Stream {}
// SAFETY: as above.
unsafe impl Sync for Stream {}

impl Stream {
    pub fn new(
        d: &Display,
        filter: Retained<SCContentFilter>,
        cfg: &Cfg,
        handler: Handler,
        events: Events,
    ) -> Result<Self, String> {
        let queue = DispatchQueue::new(&format!("mac-capture-{}", d.id), None);
        let output = Output::new(handler);
        let delegate = Delegate::new(events);
        let config = configuration(d, cfg);
        // SAFETY: the filter, configuration, delegate, output and queue
        // are kept for as long as the stream.
        let stream = unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*delegate)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| describe(&e))?;
            stream
        };
        Ok(Self {
            stream,
            filter,
            _output: output,
            _delegate: delegate,
            _queue: queue,
        })
    }

    pub fn start(&self) -> Result<f64, String> {
        wait("starting capture", |h| {
            // SAFETY: the handler only uses what it is passed.
            unsafe { self.stream.startCaptureWithCompletionHandler(Some(h)) };
        })
    }

    pub fn stop(&self) -> Result<f64, String> {
        wait("stopping capture", |h| {
            // SAFETY: as above.
            unsafe { self.stream.stopCaptureWithCompletionHandler(Some(h)) };
        })
    }

    pub fn update(&self, d: &Display, cfg: &Cfg) -> Result<f64, String> {
        let config = configuration(d, cfg);
        wait("updating capture", |h| {
            // SAFETY: as above.
            unsafe {
                self.stream
                    .updateConfiguration_completionHandler(&config, Some(h))
            };
        })
    }
}

/// A screenshot's bytes in memory, and the times to its image and to its
/// bytes, in ms.
pub struct Shot {
    pub data: CFRetained<CFData>,
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub image_ms: f64,
    pub bytes_ms: f64,
}

/// `SCScreenshotManager` for `source`, in the display's own points.
pub fn screenshot(
    filter: &SCContentFilter,
    d: &Display,
    res: Res,
    source: R,
) -> Result<Shot, String> {
    let cfg = Cfg {
        res,
        source: Some(source),
        depth: 3,
        fps: 60.0,
    };
    let config = configuration(d, &cfg);
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let at = now_ns();
        // SAFETY: both are null or valid for the length of the call.
        let result = unsafe {
            match NonNull::new(image) {
                Some(i) => Ok(CFRetained::retain(i)),
                None => Err(error.as_ref().map_or("no image".into(), describe)),
            }
        };
        let _ = sender.send(Sent((at, result)));
    });
    let t0 = now_ns();
    // SAFETY: the handler only uses what it is passed.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            filter,
            &config,
            Some(&handler),
        );
    }
    let Sent((at, image)) = receiver.recv_timeout(ANSWER).map_err(|_| "no screenshot")?;
    let image = image?;
    let provider: Option<CFRetained<CGDataProvider>> = CGImage::data_provider(Some(&image));
    let data = CGDataProvider::data(provider.as_deref()).ok_or("no bytes in the screenshot")?;
    let done = now_ns();
    Ok(Shot {
        w: CGImage::width(Some(&image)),
        h: CGImage::height(Some(&image)),
        stride: CGImage::bytes_per_row(Some(&image)),
        data,
        image_ms: at.saturating_sub(t0) as f64 / 1e6,
        bytes_ms: done.saturating_sub(t0) as f64 / 1e6,
    })
}
