// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera through CoreMediaIO, one layer below AVFoundation. macOS puts
//! its video effects on AVFoundation's frames, and runs the hand gestures'
//! recognition for that in this process, at 5 to 11% of a core. On macOS 27.3
//! it ran with the gestures off in Control Center, and with both of the
//! Info.plist keys that Apple has for it set to false; and every format of
//! both cameras allows it. Frames from here haven't been through that: the
//! open camera costs 0.2 to 0.3% of a core (`idle`).

use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use objc2_core_foundation::{CFArray, CFRetained};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMSimpleQueue, CMVideoFormatDescriptionGetDimensions,
};

use crate::cam::{Access, Frame, Listed, Want, access, code};
use crate::choose::{NV12, Pace};
use crate::cmio::{get, get_in, set};
use crate::log::now_ns;
use crate::newest::Newest;

const STREAMS: u32 = u32::from_be_bytes(*b"stm#");
const INPUT: u32 = u32::from_be_bytes(*b"inpt");
const FORMAT: u32 = u32::from_be_bytes(*b"pft ");
const FORMATS: u32 = u32::from_be_bytes(*b"pfta");
const RATE: u32 = u32::from_be_bytes(*b"nfrt");
const RATES: u32 = u32::from_be_bytes(*b"nfr#");

type Altered = unsafe extern "C" fn(stream: u32, token: *mut c_void, shared: *mut c_void);

#[link(name = "CoreMediaIO", kind = "framework")]
unsafe extern "C" {
    fn CMIOStreamCopyBufferQueue(
        stream: u32,
        altered: Option<Altered>,
        shared: *mut c_void,
        queue: *mut *mut CMSimpleQueue,
    ) -> i32;
    fn CMIODeviceStartStream(device: u32, stream: u32) -> i32;
    fn CMIODeviceStopStream(device: u32, stream: u32) -> i32;
}

/// What the stream's thread and this one share.
struct Shared {
    /// The stream's queue, set before it starts and alive until it stopped.
    queue: AtomicPtr<CMSimpleQueue>,
    newest: Newest<Frame>,
    pace: Mutex<Option<Pace>>,
    came: AtomicU64,
}

impl Shared {
    /// Takes every sample in the queue, and keeps the newest that is due.
    fn drain(&self) {
        let Some(queue) = NonNull::new(self.queue.load(Ordering::Acquire)) else {
            return;
        };
        let got = now_ns();
        loop {
            // SAFETY: the queue is alive, and what's in it is a sample that
            // is ours to release once taken out.
            let sample = unsafe {
                let p = queue.as_ref().dequeue().cast_mut().cast::<CMSampleBuffer>();
                let Some(p) = NonNull::new(p) else { return };
                CFRetained::from_raw(p)
            };
            self.came.fetch_add(1, Ordering::Relaxed);
            let frame = Frame::of(sample, got);
            let mut pace = self.pace.lock().unwrap_or_else(PoisonError::into_inner);
            if pace
                .as_mut()
                .is_none_or(|p| p.take(frame.taken as f64 / 1e9))
            {
                self.newest.put(frame);
            }
        }
    }
}

unsafe extern "C" fn altered(_stream: u32, _token: *mut c_void, shared: *mut c_void) {
    // SAFETY: the `Shared` given with this function, which outlives the
    // stream's calls: they end before `stop` returns.
    if let Some(shared) = unsafe { shared.cast::<Shared>().as_ref() } {
        shared.drain();
    }
}

/// What a stream had before we set it, as far as it said. It's put back when
/// this goes: once, and also when the camera then fails to open, since the
/// settings are the device's and another app may be using it.
struct Before {
    stream: u32,
    format: Option<CFRetained<CMFormatDescription>>,
    rate: Option<f64>,
}

impl Drop for Before {
    fn drop(&mut self) {
        if let Some(f) = &self.format {
            let _ = set_format(self.stream, f);
        }
        if let Some(r) = self.rate {
            set(self.stream, RATE, &[r]);
        }
    }
}

pub struct Direct {
    /// The first field, so that it goes right after `drop` has stopped the
    /// stream. None when nothing was set.
    before: Option<Before>,
    device: u32,
    stream: u32,
    _queue: CFRetained<CMSimpleQueue>,
    shared: Box<Shared>,
    running: bool,
    /// The format and the rate it runs at.
    pub what: String,
}

fn check(status: i32, what: &str) -> Result<(), String> {
    if status == 0 {
        return Ok(());
    }
    Err(format!("{what}: CoreMediaIO's error {status}"))
}

/// A stream's current format.
fn format(stream: u32) -> Option<CFRetained<CMFormatDescription>> {
    let mut f = [null_mut::<CMFormatDescription>()];
    get(stream, FORMAT, &mut f)?;
    // SAFETY: the property's value is ours to release.
    Some(unsafe { CFRetained::from_raw(NonNull::new(f[0])?) })
}

fn set_format(stream: u32, f: &CMFormatDescription) -> Result<(), String> {
    check(set(stream, FORMAT, &[&raw const *f]), "the format")
}

fn rate(stream: u32) -> Option<f64> {
    let mut r = [0f64];
    get(stream, RATE, &mut r)?;
    Some(r[0])
}

/// How a camera runs now, whoever uses it: its format and its rate.
pub fn now(device: u32) -> (Option<String>, Option<f64>) {
    let mut streams = [0u32; 8];
    let Some(stream) = get_in(device, STREAMS, INPUT, &mut streams)
        .filter(|used| *used >= size_of::<u32>())
        .map(|_| streams[0])
    else {
        return (None, None);
    };
    let what = format(stream).map(|f| {
        // SAFETY: plain getters on a video format.
        let (d, pixels) = unsafe {
            (
                CMVideoFormatDescriptionGetDimensions(&f),
                f.media_sub_type(),
            )
        };
        format!("{}x{} {}", d.width, d.height, code(pixels))
    });
    (what, rate(stream))
}

/// The stream's NV12 format of this size.
fn wanted(stream: u32, size: (u32, u32)) -> Result<CFRetained<CMFormatDescription>, String> {
    let mut a = [null_mut::<CFArray<CMFormatDescription>>()];
    get(stream, FORMATS, &mut a).ok_or("CoreMediaIO lists no formats")?;
    // SAFETY: an array of format descriptions, ours to release.
    let all = unsafe { CFRetained::from_raw(NonNull::new(a[0]).ok_or("no formats")?) };
    all.iter()
        .find(|f| {
            // SAFETY: a plain getter on a video format.
            let d = unsafe { CMVideoFormatDescriptionGetDimensions(f) };
            // SAFETY: as above.
            let pixels = unsafe { f.media_sub_type() };
            pixels == NV12 && (d.width as u32, d.height as u32) == size
        })
        .ok_or_else(|| format!("the camera has no NV12 at {}x{}", size.0, size.1))
}

/// Sets the stream to what's wanted, and says what that is.
fn settle(stream: u32, want: Want) -> Result<(CFRetained<CMFormatDescription>, f64), String> {
    let f = wanted(stream, want.size)?;
    let mut rates = [0f64; 64];
    set_format(stream, &f)?;
    let n = get(stream, RATES, &mut rates).unwrap_or(0) / size_of::<f64>();
    // The slowest rate that is fast enough; the pace thins out the rest.
    let least = want.camera_fps.unwrap_or(0.0).max(want.fps);
    let fps = rates[..n]
        .iter()
        .copied()
        .filter(|r| *r >= least - 0.01)
        .min_by(f64::total_cmp)
        .ok_or("the camera is too slow")?;
    check(set(stream, RATE, &[fps]), "the rate")?;
    Ok((f, fps))
}

impl Direct {
    pub fn open(cam: &Listed, want: Want) -> Result<Self, String> {
        if access()? != Access::Allowed {
            return Err("the camera isn't allowed yet".into());
        }
        let device = cam.cmio().ok_or("CoreMediaIO doesn't list this camera")?;
        let mut streams = [0u32; 8];
        let used = get_in(device, STREAMS, INPUT, &mut streams).ok_or("no streams")?;
        let stream = *streams[..used / size_of::<u32>()]
            .first()
            .ok_or("the camera has no stream")?;

        if want.keep {
            let f = format(stream).ok_or("the camera has no format")?;
            let fps = rate(stream).ok_or("the camera has no rate")?;
            return Self::start(device, stream, &f, fps, want, None);
        }
        // Looked for first: a camera without it is left as it is.
        wanted(stream, want.size)?;
        let before = Before {
            stream,
            format: format(stream),
            rate: rate(stream),
        };
        let (f, fps) = settle(stream, want)?;
        Self::start(device, stream, &f, fps, want, Some(before))
    }

    /// Sets the camera to `want` while it runs, as Hootkey would once it's
    /// alone with it again.
    pub fn set(&mut self, want: Want) -> Result<(), String> {
        // Opened on another app's setting: what it left is put back on
        // close, as Hootkey would.
        if self.before.is_none() {
            self.before = Some(Before {
                stream: self.stream,
                format: format(self.stream),
                rate: rate(self.stream),
            });
        }
        let (_, fps) = settle(self.stream, want)?;
        *self
            .shared
            .pace
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Pace::new(want.fps, fps);
        Ok(())
    }

    /// Closing won't put the old settings back.
    pub fn leave(&mut self) {
        if let Some(b) = &mut self.before {
            (b.format, b.rate) = (None, None);
        }
    }

    /// Starts the stream, as `f` and `fps` say that it's set.
    fn start(
        device: u32,
        stream: u32,
        f: &CMFormatDescription,
        fps: f64,
        want: Want,
        before: Option<Before>,
    ) -> Result<Self, String> {
        let shared = Box::new(Shared {
            queue: AtomicPtr::new(null_mut()),
            newest: Newest::default(),
            pace: Mutex::new(Pace::new(want.fps, fps)),
            came: AtomicU64::new(0),
        });
        let mut q = null_mut();
        // SAFETY: `shared` is boxed, so it stays in place, and outlives the
        // calls: `stop` ends them first.
        let queue = unsafe {
            let to = (&raw const *shared).cast_mut().cast::<c_void>();
            check(
                CMIOStreamCopyBufferQueue(stream, Some(altered), to, &raw mut q),
                "the queue",
            )?;
            CFRetained::from_raw(NonNull::new(q).ok_or("no queue")?)
        };
        shared.queue.store(q, Ordering::Release);
        let mut out = Self {
            before,
            device,
            stream,
            _queue: queue,
            shared,
            running: false,
            what: String::new(),
        };
        // SAFETY: the device's own stream.
        check(
            unsafe { CMIODeviceStartStream(device, stream) },
            "the start",
        )?;
        out.running = true;
        // SAFETY: plain getters.
        let (d, pixels) = unsafe { (CMVideoFormatDescriptionGetDimensions(f), f.media_sub_type()) };
        out.what = format!(
            "{}x{} {} at {:.2} fps",
            d.width,
            d.height,
            code(pixels),
            rate(stream).unwrap_or(fps)
        );
        Ok(out)
    }

    pub fn frame(&self, timeout: Duration) -> Option<Frame> {
        self.shared.newest.take(timeout)
    }

    /// How many frames the camera sent.
    pub fn came(&self) -> u64 {
        self.shared.came.load(Ordering::Relaxed)
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        self.shared.newest.close();
        // SAFETY: stops the calls into `shared` before it goes: the stream
        // first, and then the function is taken back.
        unsafe {
            if self.running {
                CMIODeviceStopStream(self.device, self.stream);
            }
            let mut q = null_mut();
            CMIOStreamCopyBufferQueue(self.stream, None, null_mut(), &raw mut q);
            if let Some(q) = NonNull::new(q) {
                drop(CFRetained::from_raw(q));
            }
        }
        // Lets go of what came last.
        self.shared.drain();
        self.shared
            .queue
            .store(null::<CMSimpleQueue>().cast_mut(), Ordering::Release);
    }
}
