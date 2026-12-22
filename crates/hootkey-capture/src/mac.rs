// SPDX-License-Identifier: GPL-3.0-or-later
//! ScreenCaptureKit (D-050): a stream per display, at the display's points.
//!
//! - **Points, not pixels:** an image has one pixel per point, scaled by the
//!   window server, so frames, dirty rects and reads are all in points. A
//!   [`Monitor`]'s own size is in backing pixels.
//! - **The newest complete frame is held** until the next one comes, and
//!   readers copy from it. The rules for that, for closing and parking, and
//!   for opening again are in `held.rs`, apart from ScreenCaptureKit.
//! - **Dirty rects** are grown by a point: they miss a pixel at their edges,
//!   where the window server's scaling spreads a change.
//! - **Our own windows are in the images,** as on Windows, so the reader has
//!   to know when they may show our hints. A filter that leaves them out
//!   makes the hints later on the screen.
//! - **Closed or parked,** the stream stops and is kept: its first image
//!   comes 62–75 ms after it opens again, against 91–98 for a new one. While
//!   it runs, macOS shows its recording indicator.
//! - **Display sleep ends a stream** for good, so a new one is made, from
//!   `SCShareableContent` fetched again. A lock doesn't pause it: the app
//!   has to close it.
//! - **Screen Recording** is needed. Without it a stream stays off until it's
//!   next opened. In a running app, macOS's own answer stays what it was at
//!   the app's start, so [`allowed`] goes by the newest real try: a stream's
//!   or [`look`]'s (D-uvtkr). Nothing here makes macOS ask for it except
//!   [`ask`], and [`look`] if it comes before that.

#![allow(
    unsafe_code,
    reason = "ScreenCaptureKit's classes and completion handlers, Core Media's attachments, Core Video's pixel buffers and the host clock"
)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use hootkey_core::{Monitor, MonitorId, Rect, Timestamp, space};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, Type};
use objc2_core_graphics::{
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
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent,
    SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamErrorCode, SCStreamErrorDomain,
    SCStreamFrameInfoDirtyRects, SCStreamFrameInfoDisplayTime, SCStreamFrameInfoStatus,
    SCStreamOutput, SCStreamOutputType,
};

use crate::held::{End, HeldStream, Image, Inbox, Rows, Run, Source};
use crate::rects::grown;
use crate::{CaptureError, MonitorStream, Refusal, ScreenCapture, Switch};

/// Frames a second, at most.
const FPS: i32 = 60;
/// Frames ScreenCaptureKit may have out at once. Holding one lost none at 3
/// (Spike L).
const QUEUE_DEPTH: isize = 3;
/// How many points a dirty rect grows on each side.
const GROW: u32 = 1;
/// How long macOS may take to say what can be captured. It took about 43 ms
/// in Spike L, but its answers can take seconds.
const ANSWER: Duration = Duration::from_secs(5);
/// How long a stream may take to stop, which took about 9 ms. After that it
/// isn't kept.
const STOPPED: Duration = Duration::from_secs(2);
/// A wait for macOS looks this often whether its thread should stop.
const SLICE: Duration = Duration::from_millis(50);

/// What macOS said when something was really tried, since this app started.
static TRIED: Tried = Tried(Mutex::new(None));
/// The [`look`] that waits for its answer.
static LOOKING: Looking = Looking(Mutex::new(None));

/// The newest real answer about Screen Recording, and when it was asked for.
///
/// Newest by the question, not by the answer: macOS's answers can take
/// seconds, and a late one to an older question says nothing about a switch
/// or a stream since.
struct Tried(Mutex<Option<(Instant, bool)>>);

impl Tried {
    fn newest(&self) -> MutexGuard<'_, Option<(Instant, bool)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The answer to what was asked at `asked`.
    fn note(&self, asked: Instant, yes: bool) {
        let mut newest = self.newest();
        if newest.is_none_or(|(at, _)| at <= asked) {
            *newest = Some((asked, yes));
        }
    }

    /// The newest answer, or `at_start`'s if nothing was tried.
    fn or(&self, at_start: impl FnOnce() -> bool) -> bool {
        let newest = *self.newest();
        newest.map_or_else(at_start, |(_, yes)| yes)
    }
}

/// Lets one look ask at a time, known by when it asked. One without an
/// answer for [`ANSWER`] is given up on: macOS may keep its handler and never
/// call it, and then no look would ask again until a restart.
struct Looking(Mutex<Option<Instant>>);

impl Looking {
    fn asked(&self) -> MutexGuard<'_, Option<Instant>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a look may ask at `now`. If so, it's the one that waits.
    fn begin(&self, now: Instant) -> bool {
        let mut asked = self.asked();
        if asked.is_some_and(|at| now.duration_since(at) < ANSWER) {
            return false;
        }
        *asked = Some(now);
        true
    }

    /// The look that asked at `at` is over. One that was given up on leaves
    /// the one after it waiting.
    fn end(&self, at: Instant) {
        let mut asked = self.asked();
        if *asked == Some(at) {
            *asked = None;
        }
    }
}

/// Whether this app may record the screen, as far as it knows: by the newest
/// real try, or else by what macOS said when the app started.
pub fn allowed() -> bool {
    TRIED.or(|| CGPreflightScreenCaptureAccess())
}

/// Asks macOS what can be captured, so that [`allowed`] knows about a change
/// in System Settings. It doesn't wait for the answer, and does nothing while
/// an earlier one is still to come, unless that is overdue.
///
/// Only for an app that macOS lists under Screen Recording, as it does after
/// [`ask`] or a refused stream: then it answers without a question, also when
/// the answer is no. An app that isn't listed makes it ask the user.
pub fn look() {
    /// Goes with the handler, whether or not that was ever called.
    struct Waiting(Instant);
    impl Drop for Waiting {
        fn drop(&mut self) {
            LOOKING.end(self.0);
        }
    }
    let now = Instant::now();
    if !LOOKING.begin(now) {
        return;
    }
    let waiting = Waiting(now);
    ask_for_content(move |_| {
        let _ = &waiting;
    });
}

/// Asks for Screen Recording: macOS lists the app under it, switched off,
/// and may show its own alert. True if it is allowed already.
pub fn ask() -> bool {
    CGRequestScreenCaptureAccess()
}

/// The displays given, each with a stream of its own.
#[derive(Clone, Debug)]
pub struct MacCapture {
    monitors: Vec<Monitor>,
}

impl MacCapture {
    /// `monitors`' ids are display ids, as the overlay's `monitors` gives
    /// them. After the displays change it takes a new one of these: a
    /// stream whose display went, or has another size, doesn't open.
    pub fn new(monitors: Vec<Monitor>) -> Self {
        Self { monitors }
    }
}

impl ScreenCapture for MacCapture {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError> {
        Ok(self.monitors.clone())
    }

    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError> {
        let m = self
            .monitors
            .iter()
            .find(|m| m.id == monitor)
            .ok_or(CaptureError::UnknownMonitor(monitor))?;
        let (inbox, switch) = (Arc::new(Inbox::default()), Switch::new());
        let source = DisplaySource {
            display: monitor.0,
            size: size_in_points(m),
            clock: Clock::now(),
            inbox: inbox.clone(),
            switch: switch.clone(),
            stream: None,
        };
        Ok(Box::new(HeldStream::new(monitor, source, inbox, switch)))
    }
}

/// The size of a monitor's images.
fn size_in_points(m: &Monitor) -> (u32, u32) {
    let points = |px: u32| (f64::from(px) / m.px_per_global).round() as u32;
    (points(m.size_px.0), points(m.size_px.1))
}

/// What can be captured, on its way from the framework's thread that answers
/// to the one that asked. The bindings don't mark `SCShareableContent` as
/// `Send`, so this does, for that class alone.
#[derive(Debug)]
pub struct SentContent(pub Retained<SCShareableContent>);

// SAFETY: Apple doesn't mark the class Sendable, so this rests on what its
// header and documentation show:
// - Using it on another thread: it's made for the one answer, by a framework
//   that picks the thread it answers on, so it isn't tied to a thread. The
//   `async` form of the same call returns it to whichever thread awaits it.
// - Using it on two threads at once, as a clone of the `Retained` allows: it
//   can only be read. Its properties are read-only and atomic, and so are
//   those of the displays, windows and apps it lists.
// - Dropping it on another thread: retain and release are thread-safe for
//   every NSObject, and so is freeing one that isn't tied to a thread.
unsafe impl Send for SentContent {}

/// A channel for what a completion handler is told. The handler runs on one
/// of the framework's threads, and `RcBlock` doesn't check that what it holds
/// may be there, so this checks what is sent:
///
/// ```
/// use hootkey_capture::mac::{SentContent, handler_channel};
/// use objc2::rc::Retained;
/// use objc2_screen_capture_kit::SCShareableContent;
///
/// fn answer(content: Retained<SCShareableContent>) {
///     let (sender, receiver) = handler_channel();
///     let _ = sender.send(SentContent(content));
/// }
/// ```
///
/// ```compile_fail,E0277
/// use hootkey_capture::mac::{SentContent, handler_channel};
/// use objc2::rc::Retained;
/// use objc2_screen_capture_kit::SCShareableContent;
///
/// fn answer(content: Retained<SCShareableContent>) {
///     let (sender, receiver) = handler_channel();
///     let _ = sender.send(content);
/// }
/// ```
pub fn handler_channel<T: Send>() -> (mpsc::Sender<T>, mpsc::Receiver<T>) {
    mpsc::channel()
}

/// What an error of ScreenCaptureKit's means for the stream.
fn end_of(e: &NSError) -> End {
    let domain = e.domain();
    let why = format!("{} ({domain} {})", e.localizedDescription(), e.code());
    // SAFETY: a constant of the framework's.
    let ours = unsafe { SCStreamErrorDomain };
    let code = (*domain == *ours).then(|| SCStreamErrorCode(e.code()));
    match code {
        Some(SCStreamErrorCode::UserDeclined) => End::Refused(Refusal::NotAllowed, why),
        Some(SCStreamErrorCode::UserStopped) => End::Refused(Refusal::Stopped, why),
        _ => End::Failed(why),
    }
}

/// [`end_of`], for the answer to what was asked at `asked`: a missing
/// permission is news for [`allowed`].
fn ended(e: &NSError, asked: Instant) -> End {
    let end = end_of(e);
    if matches!(end, End::Refused(Refusal::NotAllowed, _)) {
        TRIED.note(asked, false);
    }
    end
}

/// Asks what can be captured now, and passes the answer on from one of the
/// framework's threads. Either way it's news for [`allowed`].
fn ask_for_content(answered: impl Fn(Result<Retained<SCShareableContent>, End>) + Send + 'static) {
    let asked = Instant::now();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: both are null or valid for the length of the call.
            let result = unsafe {
                Retained::retain(content).ok_or_else(|| {
                    let none = End::Failed("no content to capture".into());
                    error.as_ref().map_or(none, |e| ended(e, asked))
                })
            };
            if result.is_ok() {
                TRIED.note(asked, true);
            }
            answered(result);
        },
    );
    // SAFETY: the handler only uses what it is passed.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, true, &handler,
        );
    }
    // The framework's copy of the handler is then the only one, so if it
    // goes without an answer, so does what `answered` holds.
}

/// What can be captured now. An app that macOS doesn't list under Screen
/// Recording makes it ask the user, so this is only called when [`allowed`].
fn content(switch: &Switch) -> Result<Retained<SCShareableContent>, End> {
    let (sender, receiver) = handler_channel();
    ask_for_content(move |result| {
        let _ = sender.send(result.map(SentContent));
    });
    let asked = Instant::now();
    loop {
        match receiver.recv_timeout(SLICE) {
            Ok(result) => return result.map(|SentContent(content)| content),
            Err(RecvTimeoutError::Timeout) if !switch.is_stopped() && asked.elapsed() < ANSWER => {}
            Err(_) => return Err(End::Failed("no answer about what can be captured".into())),
        }
    }
}

/// The whole of `display`, with every window on it, ours too.
fn filter(display: &SCDisplay) -> Retained<SCContentFilter> {
    // SAFETY: an initialiser with objects that outlive the call.
    unsafe {
        SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            &NSArray::new(),
        )
    }
}

fn configuration((w, h): (u32, u32)) -> Retained<SCStreamConfiguration> {
    // SAFETY: setters with plain values and a constant of the framework's.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(w as usize);
        config.setHeight(h as usize);
        config.setCaptureResolution(SCCaptureResolutionType::Nominal);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setShowsCursor(false);
        config.setQueueDepth(QUEUE_DEPTH);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: FPS,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });
        config
    }
}

/// One display's [`Source`].
struct DisplaySource {
    display: u32,
    /// In points: the images' size.
    size: (u32, u32),
    clock: Clock,
    inbox: Arc<Inbox<Surface>>,
    switch: Switch,
    /// Running, or stopped and kept.
    stream: Option<Arc<Stream>>,
}

impl DisplaySource {
    fn make(&self) -> Result<Stream, End> {
        let asked = Instant::now();
        let content = content(&self.switch)?;
        // SAFETY: plain getters on content kept alive here.
        let display = unsafe {
            let displays = content.displays();
            displays.iter().find(|d| d.displayID() == self.display)
        };
        let display = display.ok_or(End::Failed("the display can't be captured".into()))?;
        // SAFETY: a plain getter.
        let size = unsafe { display.frame() }.size;
        let size = (size.width.round() as u32, size.height.round() as u32);
        if size != self.size {
            return Err(End::Failed(format!(
                "the display is {}×{} points now, not {}×{}",
                size.0, size.1, self.size.0, self.size.1
            )));
        }
        tracing::debug!(
            monitor = self.display,
            width = size.0,
            height = size.1,
            content_ms = asked.elapsed().as_secs_f64() * 1e3,
            "a new capture stream"
        );
        Stream::new(self, &filter(&display))
    }
}

impl Source for DisplaySource {
    type Image = Surface;

    fn start(&mut self, run: Run) -> Result<(), End> {
        if !allowed() {
            return Err(End::Refused(
                Refusal::NotAllowed,
                "no Screen Recording permission".into(),
            ));
        }
        autoreleasepool(|_| {
            let stream = match self.stream.take() {
                Some(kept) => kept,
                None => Arc::new(self.make()?),
            };
            stream.start(run, self.inbox.clone());
            self.stream = Some(stream);
            Ok(())
        })
    }

    fn stop(&mut self) {
        autoreleasepool(|_| {
            self.stream = self.stream.take().filter(Stream::stop);
        });
    }

    fn forget(&mut self) {
        if let Some(stream) = self.stream.take() {
            autoreleasepool(|_| {
                stream.ask_to_stop(|_| {});
            });
        }
    }
}

/// An `SCStream` with its output, delegate and queue, which it doesn't keep
/// by itself.
struct Stream {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    _delegate: Retained<Delegate>,
    queue: DispatchRetained<DispatchQueue>,
    run: Arc<AtomicU64>,
}

// SAFETY: SCStream's methods may be called from any thread, and the output
// and delegate are only called by the framework. Their state is atomics and
// the inbox, which are `Sync`.
unsafe impl Send for Stream {}
// SAFETY: as above.
unsafe impl Sync for Stream {}

impl Stream {
    fn new(of: &DisplaySource, filter: &SCContentFilter) -> Result<Self, End> {
        let run = Arc::new(AtomicU64::new(0));
        let ivars = || Ivars {
            run: run.clone(),
            inbox: of.inbox.clone(),
            clock: of.clock,
            size: of.size,
        };
        let (output, delegate) = (Output::new(ivars()), Delegate::new(ivars()));
        let queue = DispatchQueue::new(&format!("hootkey-capture-{}", of.display), None);
        let config = configuration(of.size);
        // SAFETY: an initialiser with objects that outlive the call. The
        // output, the delegate and the queue are kept as long as the stream.
        let stream = unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                filter,
                &config,
                Some(ProtocolObject::from_ref(&*delegate)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|e| ended(&e, Instant::now()))?;
            stream
        };
        Ok(Self {
            stream,
            _output: output,
            _delegate: delegate,
            queue,
            run,
        })
    }

    /// Asks the stream to start as `run`, without waiting for it.
    fn start(&self, run: Run, inbox: Arc<Inbox<Surface>>) {
        self.run.store(run.0, Ordering::Release);
        let asked = Instant::now();
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: null, or valid for the length of the call.
            if let Some(e) = unsafe { error.as_ref() } {
                inbox.end(run, ended(e, asked));
            }
        });
        // SAFETY: the handler only uses what it is passed.
        unsafe {
            self.stream
                .startCaptureWithCompletionHandler(Some(&handler))
        };
    }

    /// Asks the stream to stop. It's alive until macOS has answered, which
    /// `answered` is told: the error's code, or `None` if it stopped.
    fn ask_to_stop(self: &Arc<Self>, answered: impl Fn(Option<isize>) + Send + 'static) {
        let alive = self.clone();
        let handler = RcBlock::new(move |error: *mut NSError| {
            let _alive = &alive;
            // SAFETY: null, or valid for the length of the call.
            answered(unsafe { error.as_ref() }.map(NSError::code));
        });
        // SAFETY: the handler only uses what it is passed and holds.
        unsafe { self.stream.stopCaptureWithCompletionHandler(Some(&handler)) };
    }

    /// Stops the stream and waits until nothing more comes from it. False if
    /// macOS didn't stop it in time.
    fn stop(self: &Arc<Self>) -> bool {
        let (sender, receiver) = handler_channel();
        self.ask_to_stop(move |error| {
            let _ = sender.send(error);
        });
        let not_running = SCStreamErrorCode::AttemptToStopStreamState.0;
        match receiver.recv_timeout(STOPPED) {
            Ok(error) if error.is_none_or(|e| e == not_running) => {
                // Frames queued before it stopped are handled by now.
                self.queue.exec_sync(|| {});
                true
            }
            answer => {
                tracing::warn!(?answer, "a capture stream didn't stop; letting it go");
                false
            }
        }
    }
}

/// What a stream's output and delegate know of it.
struct Ivars {
    /// The stream's [`Run`] now.
    run: Arc<AtomicU64>,
    inbox: Arc<Inbox<Surface>>,
    clock: Clock,
    size: (u32, u32),
}

impl Ivars {
    fn run(&self) -> Run {
        Run(self.run.load(Ordering::Acquire))
    }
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
            let ivars = self.ivars();
            if kind == SCStreamOutputType::Screen
                && let Some(info) = Info::of(sample, ivars.size)
                && let Some(image) = Surface::of(sample)
            {
                let at = info
                    .ticks
                    .map_or_else(Timestamp::now, |t| ivars.clock.at(t));
                ivars.inbox.frame(ivars.run(), image, at, info.dirty);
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
}

define_class!(
    // SAFETY: as for Output.
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Delegate;

    // SAFETY: the protocol has no requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the method has the protocol's signature.
    unsafe impl SCStreamDelegate for Delegate {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _: &SCStream, error: &NSError) {
            let ivars = self.ivars();
            // It ran until now.
            ivars.inbox.end(ivars.run(), ended(error, Instant::now()));
        }
    }
);

impl Delegate {
    fn new(ivars: Ivars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        // SAFETY: NSObject's init takes nothing.
        unsafe { msg_send![super(this), init] }
    }
}

type Attachments = CFDictionary<CFString, CFType>;

/// What a complete frame says about itself.
struct Info {
    /// When it was put on screen, in the host clock's ticks.
    ticks: Option<i64>,
    /// Grown by [`GROW`]; `None` if it doesn't say.
    dirty: Option<Vec<Rect<space::Image>>>,
}

impl Info {
    /// `None` for a frame without a new image: idle, blank, suspended, or
    /// the stream's start or end.
    fn of(sample: &CMSampleBuffer, size: (u32, u32)) -> Option<Self> {
        // SAFETY: asks for what is there, without creating it.
        let all = unsafe { sample.sample_attachments_array(false) }?;
        // SAFETY: documented as an array of dictionaries with string keys.
        let all = unsafe { &*(&raw const *all).cast::<CFArray<Attachments>>() };
        let frame = all.get(0)?;
        let get = |key: &NSString| {
            // SAFETY: NSString and CFString are toll-free bridged.
            frame.get(unsafe { &*(&raw const *key).cast::<CFString>() })
        };
        let whole = |v: CFRetained<CFType>| v.downcast_ref::<CFNumber>()?.as_i64();
        // SAFETY: constants of the framework's.
        let (status, time, dirty) = unsafe {
            (
                SCStreamFrameInfoStatus,
                SCStreamFrameInfoDisplayTime,
                SCStreamFrameInfoDirtyRects,
            )
        };
        if whole(get(status)?)? != SCFrameStatus::Complete.0 as i64 {
            return None;
        }
        Some(Self {
            ticks: get(time).and_then(whole),
            dirty: get(dirty).and_then(|v| dirty_rects(&v, size)),
        })
    }
}

/// The dirty rects of an image of `size`, or `None` if one can't be read.
fn dirty_rects(list: &CFType, size: (u32, u32)) -> Option<Vec<Rect<space::Image>>> {
    let list = list.downcast_ref::<CFArray>()?;
    // SAFETY: an array of Core Foundation objects.
    let list = unsafe { &*(&raw const *list).cast::<CFArray<CFType>>() };
    let rects: Option<Vec<_>> = list.iter().map(|r| edges(&r)).collect();
    let rects = rects?.into_iter();
    Some(rects.filter_map(|r| grown(r, GROW, size)).collect())
}

/// The x, y, width and height of a `CGRect`'s dictionary.
fn edges(rect: &CFType) -> Option<(f64, f64, f64, f64)> {
    let rect = rect.downcast_ref::<CFDictionary>()?;
    // SAFETY: a rect's dictionary has CFString keys.
    let rect = unsafe { &*(&raw const *rect).cast::<Attachments>() };
    let get = |key: &'static str| {
        let v = rect.get(&CFString::from_static_str(key))?;
        v.downcast_ref::<CFNumber>()?.as_f64()
    };
    Some((get("X")?, get("Y")?, get("Width")?, get("Height")?))
}

/// A frame's image, kept as macOS delivered it.
struct Surface {
    sample: CFRetained<CMSampleBuffer>,
    size: (u32, u32),
}

// SAFETY: a sample buffer doesn't change once delivered, and its pixels are
// only read, under a read-only lock.
unsafe impl Send for Surface {}
// SAFETY: as above.
unsafe impl Sync for Surface {}

impl Surface {
    fn of(sample: &CMSampleBuffer) -> Option<Self> {
        // SAFETY: the sample is alive.
        let buffer = unsafe { sample.image_buffer() }?;
        let (w, h) = (
            CVPixelBufferGetWidth(&buffer),
            CVPixelBufferGetHeight(&buffer),
        );
        Some(Self {
            sample: sample.retain(),
            size: (u32::try_from(w).ok()?, u32::try_from(h).ok()?),
        })
    }
}

impl Image for Surface {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn rows(&self, read: &mut dyn FnMut(Rows<'_>)) -> bool {
        // SAFETY: the sample is alive.
        let Some(locked) = unsafe { self.sample.image_buffer() }.and_then(Locked::new) else {
            return false;
        };
        let Some(rows) = locked.rows() else {
            return false;
        };
        read(rows);
        true
    }
}

/// A pixel buffer locked for reading, until it's dropped.
struct Locked(CFRetained<CVPixelBuffer>);

impl Locked {
    fn new(buffer: CFRetained<CVPixelBuffer>) -> Option<Self> {
        // SAFETY: unlocked when this drops, with the same flags.
        let status =
            unsafe { CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags::ReadOnly) };
        (status == 0).then_some(Self(buffer))
    }

    fn rows(&self) -> Option<Rows<'_>> {
        let base = CVPixelBufferGetBaseAddress(&self.0).cast::<u8>();
        let stride = CVPixelBufferGetBytesPerRow(&self.0);
        let len = stride * CVPixelBufferGetHeight(&self.0);
        if base.is_null() {
            return None;
        }
        // SAFETY: the buffer holds `stride` bytes for each row, and stays
        // locked as long as the slice is borrowed.
        let bytes = unsafe { std::slice::from_raw_parts(base, len) };
        Some(Rows { bytes, stride })
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: locked in `new`.
        unsafe { CVPixelBufferUnlockBaseAddress(&self.0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

/// The host clock's ticks as [`Timestamp`]s. Both run on the same counter
/// (`Instant` reads `CLOCK_UPTIME_RAW`, which is `mach_absolute_time` in
/// nanoseconds), so one pair read together places every tick.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    ticks: i64,
    at: Timestamp,
    per_second: i64,
}

impl Clock {
    /// The pair, read now.
    #[allow(
        deprecated,
        reason = "libc points to the mach2 crate, not worth it for two calls"
    )]
    pub fn now() -> Self {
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

    /// When the host clock was at `ticks`.
    pub fn at(&self, ticks: i64) -> Timestamp {
        Timestamp::from_counter(ticks, self.ticks, self.at, self.per_second)
    }
}

#[cfg(test)]
mod tests {
    use std::ptr::{self, NonNull};

    use hootkey_core::GlobalPoint;
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::CVPixelBufferCreate;

    use super::*;

    fn monitor(size_px: (u32, u32), px_per_global: f64) -> Monitor {
        Monitor {
            id: MonitorId(4),
            name: "display".into(),
            size_px,
            scale: px_per_global as f32,
            origin: GlobalPoint::default(),
            px_per_global,
            primary: true,
        }
    }

    fn rect_dictionary(v: [f64; 4]) -> CFRetained<CFDictionary<CFString, CFNumber>> {
        let keys = ["X", "Y", "Width", "Height"].map(CFString::from_static_str);
        let values = v.map(CFNumber::new_f64);
        CFDictionary::from_slices(
            &keys.each_ref().map(|k| &**k),
            &values.each_ref().map(|v| &**v),
        )
    }

    fn error(domain: &NSString, code: isize) -> Retained<NSError> {
        NSError::new(code, domain)
    }

    #[test]
    fn images_have_a_pixel_per_point() {
        assert_eq!(size_in_points(&monitor((6016, 3384), 2.0)), (3008, 1692));
        assert_eq!(size_in_points(&monitor((1920, 1080), 1.0)), (1920, 1080));
    }

    #[test]
    fn only_the_monitors_given_open() {
        let capture = MacCapture::new(vec![monitor((8, 8), 1.0)]);
        assert_eq!(capture.monitors().unwrap().len(), 1);
        assert!(matches!(
            capture.open(MonitorId(5)),
            Err(CaptureError::UnknownMonitor(MonitorId(5)))
        ));
        let stream = capture.open(MonitorId(4)).unwrap();
        assert_eq!(stream.monitor(), MonitorId(4));
    }

    #[test]
    fn the_users_answers_are_told_from_failures() {
        // SAFETY: a constant of the framework's.
        let ours = unsafe { SCStreamErrorDomain };
        for (code, refusal) in [(-3801, Refusal::NotAllowed), (-3817, Refusal::Stopped)] {
            let end = end_of(&error(ours, code));
            assert!(matches!(end, End::Refused(r, _) if r == refusal), "{end:?}");
        }
        assert!(matches!(end_of(&error(ours, -3815)), End::Failed(_)));
        let other = NSString::from_str("elsewhere");
        assert!(matches!(end_of(&error(&other, -3801)), End::Failed(_)));
    }

    /// In a running app, macOS goes on giving the answer from its start.
    #[test]
    fn a_real_try_counts_for_more_than_the_answer_at_the_start() {
        let tried = Tried(Mutex::new(None));
        let start = Instant::now();
        assert!(tried.or(|| true) && !tried.or(|| false));
        tried.note(start, true);
        assert!(tried.or(|| false));
        tried.note(start + SLICE, false);
        assert!(!tried.or(|| true));
    }

    /// Else a given-up look's no, after a newer one's yes, would count as a
    /// refused stream, and its yes would hide one.
    #[test]
    fn a_late_answer_to_an_older_question_does_not_count() {
        let first = Instant::now();
        let second = first + ANSWER;
        for newer in [true, false] {
            let tried = Tried(Mutex::new(None));
            tried.note(second, newer);
            tried.note(first, !newer);
            assert_eq!(tried.or(|| !newer), newer);
        }
    }

    /// Where macOS always takes longer than a look is waited for, a newer
    /// look has asked by then.
    #[test]
    fn a_late_answer_counts_until_a_newer_question_has_one() {
        let tried = Tried(Mutex::new(None));
        let first = Instant::now();
        tried.note(first, true);
        assert!(tried.or(|| false));
        tried.note(first + ANSWER, false);
        assert!(!tried.or(|| true));
    }

    #[test]
    fn one_look_asks_at_a_time() {
        let looking = Looking(Mutex::new(None));
        let start = Instant::now();
        assert!(looking.begin(start));
        assert!(!looking.begin(start + SLICE));
        looking.end(start);
        assert!(looking.begin(start + SLICE));
    }

    #[test]
    fn a_look_that_is_never_answered_is_given_up_on() {
        let looking = Looking(Mutex::new(None));
        let first = Instant::now();
        let second = first + ANSWER;
        assert!(looking.begin(first));
        assert!(!looking.begin(second - SLICE));
        assert!(looking.begin(second));
        // The first one's answer, after all.
        looking.end(first);
        assert!(!looking.begin(second + SLICE));
        looking.end(second);
        assert!(looking.begin(second + SLICE));
    }

    #[test]
    fn dirty_rects_are_read_and_grown() {
        let rects = [[10.0, 20.0, 30.0, 40.0], [0.0, 0.0, 5.0, 5.0]].map(rect_dictionary);
        let list = CFArray::from_retained_objects(&rects);
        let list: &CFType = list.as_ref();
        assert_eq!(
            dirty_rects(list, (100, 50)),
            Some(vec![Rect::at(9, 19, 32, 31), Rect::at(0, 0, 6, 6)])
        );
    }

    #[test]
    fn a_dirty_list_that_cannot_be_read_says_nothing() {
        let numbers = CFArray::from_retained_objects(&[CFNumber::new_i32(1)]);
        assert_eq!(dirty_rects(numbers.as_ref(), (100, 50)), None);
        assert_eq!(dirty_rects(&CFNumber::new_i32(1), (100, 50)), None);
    }

    #[test]
    fn a_pixel_buffer_is_read_row_by_row() {
        let mut made = ptr::null_mut();
        // SAFETY: `made` outlives the call, which gives a buffer we own.
        let buffer = unsafe {
            CVPixelBufferCreate(
                None,
                5,
                3,
                kCVPixelFormatType_32BGRA,
                None,
                NonNull::from(&mut made),
            );
            CFRetained::from_raw(NonNull::new(made).unwrap())
        };
        let locked = Locked::new(buffer).unwrap();
        let rows = locked.rows().unwrap();
        assert!(rows.stride >= 5 * 4);
        assert_eq!(rows.bytes.len(), rows.stride * 3);
    }

    #[test]
    fn host_ticks_become_timestamps() {
        let clock = Clock::now();
        let later = clock.ticks + clock.per_second / 1000;
        let at = clock.at(later);
        let ms = at.duration_since(clock.at).as_secs_f64() * 1000.0;
        assert!((ms - 1.0).abs() < 0.01, "{ms}");
    }

    #[test]
    fn the_host_clock_and_timestamps_agree() {
        let clock = Clock::now();
        let before = Timestamp::now();
        let now = Clock::now().ticks;
        let after = Timestamp::now();
        let at = clock.at(now);
        // A tick is 42 ns on Apple silicon, and the pair is read a moment
        // apart.
        let slack = 100_000;
        assert!(at.0 + slack >= before.0 && at.0 <= after.0 + slack);
    }
}
