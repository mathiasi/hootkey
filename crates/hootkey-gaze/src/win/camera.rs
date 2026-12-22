// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera through Media Foundation (D-063), as Spike M read it: the
//! device's activation object, its media source, and a source reader with
//! converters off, so the camera's own YUY2 comes through. It opens with
//! exclusive use. Closing shuts the source and the activation object down,
//! as Microsoft's capture samples do, so another app can have the camera
//! about 0.35 s later (Spike M).
//!
//! The reader is asynchronous (D-071): a read asks for a sample, and Media
//! Foundation hands it over on one of its own threads, through a
//! [`Mailbox`]. The gaze thread waits on that with a timeout, and the
//! control's [`Wake`] ends the wait, so a pause or an off never waits on
//! the camera. A sample asked for and not yet come is kept for the next
//! read.
//!
//! A frame is lent to the caller for one read, on the gaze thread, from
//! the sample's locked buffer, and unlocked and released right after.
//! Nothing is copied out.

#![allow(
    unsafe_code,
    reason = "Media Foundation's COM calls, and the device properties' calls"
)]

use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_Interface_PropertyW, CM_LOCATE_DEVNODE_NORMAL,
    CM_Locate_DevNodeW, CONFIGRET, CR_SUCCESS,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_InLocalMachineContainer, DEVPKEY_Device_InstanceId,
    DEVPKEY_Device_PhysicalDeviceLocation, DEVPROP_TYPE_BINARY, DEVPROP_TYPE_BOOLEAN,
    DEVPROP_TYPE_STRING, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaEvent, IMFMediaSource, IMFMediaType, IMFSample,
    IMFSourceReader, IMFSourceReaderCallback, IMFSourceReaderCallback_Impl,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE,
    MF_READWRITE_DISABLE_CONVERTERS, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ASYNC_CALLBACK,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFSTARTUP_NOSOCKET, MFStartup,
    MFVideoFormat_NV12, MFVideoFormat_YUY2,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows_core::{Ref, implement};

use crate::camera::{
    Camera, CameraError, CameraInfo, Format, Mailbox, Place, Waited, Wake, pick_format,
};
use crate::frame::{Frame, PixelFormat};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn failed(step: &'static str) -> impl Fn(windows::core::Error) -> CameraError {
    move |e| CameraError::Failed {
        step,
        code: e.code().0 as u32,
        message: e.message(),
    }
}

fn read_failed(e: windows::core::Error) -> CameraError {
    // Another app is streaming from it (D-063).
    if e.code() == MF_E_HW_MFT_FAILED_START_STREAMING {
        CameraError::Busy
    } else {
        failed("read")(e)
    }
}

/// A read's outcome, as Media Foundation hands it over.
#[derive(Debug)]
struct Delivery {
    status: HRESULT,
    flags: u32,
    sample: Option<IMFSample>,
}

// SAFETY: the sample comes from one of Media Foundation's work queue
// threads, which are all in the multithreaded apartment, as the gaze
// thread is (`Com`); in the MTA a pointer is used from any of its threads
// without marshalling. Microsoft's "Media Foundation and COM" says all
// Media Foundation components must be thread-safe.
unsafe impl Send for Delivery {}

/// Media Foundation's side of a read: it leaves each outcome in the
/// camera's box, and nothing more. One that comes after the camera closed
/// is let go at once.
#[implement(IMFSourceReaderCallback)]
struct Callback(Arc<Mailbox<Delivery>>);

impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _stream: u32,
        flags: u32,
        _timestamp: i64,
        sample: Ref<IMFSample>,
    ) -> windows_core::Result<()> {
        self.0.put(Delivery {
            status,
            flags,
            sample: sample.cloned(),
        });
        Ok(())
    }

    fn OnFlush(&self, _stream: u32) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnEvent(&self, _stream: u32, _event: Ref<IMFMediaEvent>) -> windows_core::Result<()> {
        Ok(())
    }
}

/// COM on this thread, multithreaded, as Media Foundation wants, for as
/// long as it lives. Not `Send`: it is dropped on the thread that made it,
/// after every camera object.
#[derive(Debug)]
pub struct Com(PhantomData<*const ()>);

impl Com {
    pub fn init() -> Result<Self, CameraError> {
        // SAFETY: before any COM call on this thread; S_OK and S_FALSE both
        // need the CoUninitialize that Drop makes.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self(PhantomData))
        } else {
            Err(CameraError::Failed {
                step: "COM",
                code: hr.0 as u32,
                message: hr.message(),
            })
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: pairs this thread's successful CoInitializeEx.
        unsafe { CoUninitialize() };
    }
}

/// Starts Media Foundation once per process; later calls get the first
/// call's result. MFShutdown is left to the process's end.
fn startup() -> Result<(), CameraError> {
    static RESULT: OnceLock<Result<(), CameraError>> = OnceLock::new();
    RESULT
        .get_or_init(|| {
            // SAFETY: a plain call, made once.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(failed("MFStartup"))
        })
        .clone()
}

fn attributes(step: &'static str) -> Result<IMFAttributes, CameraError> {
    let mut attrs: Option<IMFAttributes> = None;
    // SAFETY: an out-pointer to an Option.
    unsafe { MFCreateAttributes(&mut attrs, 1) }.map_err(failed(step))?;
    attrs.ok_or(CameraError::Failed {
        step,
        code: 0,
        message: "no attribute store".into(),
    })
}

fn string(a: &IMFActivate, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: Media Foundation allocates the string; it is copied, then
    // freed once.
    unsafe { a.GetAllocatedString(key, &mut p, &mut len) }.ok()?;
    // SAFETY: a null-terminated string from the call above.
    let s = unsafe { p.to_string() }.ok();
    // SAFETY: as above.
    unsafe { CoTaskMemFree(Some(p.0.cast())) };
    s
}

/// Every video camera: its activation object, ID and name.
fn devices() -> Result<Vec<(IMFActivate, CameraInfo)>, CameraError> {
    startup()?;
    let attrs = attributes("list")?;
    // SAFETY: a plain call on our own attribute store.
    unsafe {
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
    }
    .map_err(failed("list"))?;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    // SAFETY: Media Foundation allocates the array of `n`; each element is
    // taken below, then the array freed.
    unsafe { MFEnumDeviceSources(&attrs, &mut list, &mut n) }.map_err(failed("list"))?;
    let mut out = Vec::new();
    if !list.is_null() {
        for i in 0..n as usize {
            // SAFETY: i < n elements, each an owned Option<IMFActivate>,
            // taken once.
            let Some(a) = (unsafe { (*list.add(i)).take() }) else {
                continue;
            };
            let id = string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
            let name = string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_default();
            if let Some(id) = id {
                out.push((a, CameraInfo { id, name }));
            }
        }
        // SAFETY: the array from MFEnumDeviceSources, its elements taken.
        unsafe { CoTaskMemFree(Some(list.cast())) };
    }
    Ok(out)
}

/// The cameras listed now, and where each sits. Opens none.
pub fn cameras() -> Result<Vec<(Place, CameraInfo)>, CameraError> {
    Ok(devices()?
        .into_iter()
        .map(|(_, info)| (place(&info.id), info))
        .collect())
}

/// Where the camera with this ID sits (D-rfmhg).
fn place(id: &str) -> Place {
    let (in_computer, pld) = place_facts(id);
    Place::of(id, in_computer, pld.as_deref())
}

/// Whether Windows counts the camera as part of the computer, and its
/// `_PLD`. None for what Windows doesn't say, and for a call that fails.
fn place_facts(id: &str) -> (Option<bool>, Option<Vec<u8>>) {
    let device = device(id);
    let read = |key, kind| device.and_then(|d| device_property(d, key, kind));
    let in_computer = read(
        &DEVPKEY_Device_InLocalMachineContainer,
        DEVPROP_TYPE_BOOLEAN,
    )
    .and_then(|v| v.first().map(|b| *b != 0));
    let pld = read(&DEVPKEY_Device_PhysicalDeviceLocation, DEVPROP_TYPE_BINARY);
    (in_computer, pld)
}

/// The device behind a camera's ID, which names one of its interfaces.
fn device(id: &str) -> Option<u32> {
    let id = HSTRING::from(id);
    let instance = property(DEVPROP_TYPE_STRING, |kind, buffer, size| {
        // SAFETY: `property` gives a buffer of `size` bytes, both valid for
        // the call, and the ID is null-terminated.
        unsafe {
            CM_Get_Device_Interface_PropertyW(
                &id,
                &DEVPKEY_Device_InstanceId,
                kind,
                Some(buffer),
                size,
                0,
            )
        }
    })?;
    let mut instance: Vec<u16> = instance
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    // It comes with its null; one more does no harm.
    instance.push(0);
    let mut device = 0;
    // SAFETY: an out-pointer to a u32, and a null-terminated string.
    let r = unsafe {
        CM_Locate_DevNodeW(
            &mut device,
            PCWSTR(instance.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    };
    (r == CR_SUCCESS).then_some(device)
}

fn device_property(device: u32, key: &DEVPROPKEY, kind: DEVPROPTYPE) -> Option<Vec<u8>> {
    property(kind, |kind, buffer, size| {
        // SAFETY: `property` gives a buffer of `size` bytes, both valid for
        // the call.
        unsafe { CM_Get_DevNode_PropertyW(device, key, kind, Some(buffer), size, 0) }
    })
}

/// The bytes `call` leaves, if it succeeds and they are of the type `want`.
/// The longest value read here is a device's instance ID, at most 200 UTF-16
/// units and a null.
fn property(
    want: DEVPROPTYPE,
    call: impl FnOnce(*mut DEVPROPTYPE, *mut u8, *mut u32) -> CONFIGRET,
) -> Option<Vec<u8>> {
    let mut kind = DEVPROPTYPE::default();
    let mut buffer = [0u8; 512];
    let mut size = buffer.len() as u32;
    let r = call(&mut kind, buffer.as_mut_ptr(), &mut size);
    if r != CR_SUCCESS || kind != want {
        return None;
    }
    buffer.get(..size as usize).map(<[u8]>::to_vec)
}

fn pixels(subtype: &GUID) -> Option<PixelFormat> {
    if *subtype == MFVideoFormat_YUY2 {
        Some(PixelFormat::Yuy2)
    } else if *subtype == MFVideoFormat_NV12 {
        Some(PixelFormat::Nv12)
    } else {
        None
    }
}

fn halves(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// The camera's own formats that gaze can read.
fn formats(reader: &IMFSourceReader) -> Vec<(IMFMediaType, Format)> {
    let mut out = Vec::new();
    for i in 0.. {
        // SAFETY: plain COM calls; the list ends with MF_E_NO_MORE_TYPES.
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(VIDEO, i) }) else {
            break;
        };
        // SAFETY: as above, on the media type just returned.
        let sub = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
        let Some(pixels) = pixels(&sub) else {
            continue;
        };
        // SAFETY: as above.
        let (width, height) = halves(unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0));
        // SAFETY: as above.
        let (num, den) = halves(unsafe { mt.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(0));
        let fps = f64::from(num) / f64::from(den.max(1));
        out.push((
            mt,
            Format {
                pixels,
                width,
                height,
                fps,
            },
        ));
    }
    out
}

/// An open camera.
#[derive(Debug)]
pub struct MfCamera {
    activate: IMFActivate,
    source: IMFMediaSource,
    reader: Option<IMFSourceReader>,
    /// Where the reader's callback leaves each sample.
    mailbox: Arc<Mailbox<Delivery>>,
    /// A sample is asked for and hasn't come yet.
    asked: bool,
    format: Format,
    stride: usize,
    bottom_up: bool,
}

impl MfCamera {
    /// Opens the camera with this ID, with exclusive use, at the format
    /// [`pick_format`] picks.
    pub fn open(camera: &CameraInfo) -> Result<Self, CameraError> {
        let activate = devices()?
            .into_iter()
            .find(|(_, c)| c.id == camera.id)
            .map(|(a, _)| a)
            .ok_or_else(|| CameraError::NotFound(camera.name.clone()))?;
        // SAFETY: a plain COM call on our own object.
        let source: IMFMediaSource = match unsafe { activate.ActivateObject() } {
            Ok(s) => s,
            Err(e) => {
                // SAFETY: as above; nothing uses it after.
                let _ = unsafe { activate.ShutdownObject() };
                return Err(failed("open")(e));
            }
        };
        let mailbox = Arc::new(Mailbox::default());
        match Self::reader(&source, &mailbox) {
            Ok((reader, format, stride, bottom_up)) => Ok(Self {
                activate,
                source,
                reader: Some(reader),
                mailbox,
                asked: false,
                format,
                stride,
                bottom_up,
            }),
            Err(e) => {
                // SAFETY: shuts down our own objects; nothing uses them after.
                let _ = unsafe { source.Shutdown() };
                // SAFETY: as above.
                let _ = unsafe { activate.ShutdownObject() };
                Err(e)
            }
        }
    }

    fn reader(
        source: &IMFMediaSource,
        mailbox: &Arc<Mailbox<Delivery>>,
    ) -> Result<(IMFSourceReader, Format, usize, bool), CameraError> {
        let attrs = attributes("reader")?;
        // SAFETY: plain COM calls on our own objects, through to the end.
        unsafe { attrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 1) }
            .map_err(failed("reader"))?;
        // The reader reads asynchronously, into the box (D-071).
        let callback: IMFSourceReaderCallback = Callback(Arc::clone(mailbox)).into();
        // SAFETY: as above.
        unsafe { attrs.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback) }
            .map_err(failed("reader"))?;
        // SAFETY: as above.
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(source, &attrs) }
            .map_err(failed("reader"))?;
        let types = formats(&reader);
        let list: Vec<Format> = types.iter().map(|(_, f)| *f).collect();
        let i = pick_format(&list).ok_or(CameraError::NoFormat)?;
        let (mt, format) = &types[i];
        // SAFETY: as above.
        unsafe { reader.SetCurrentMediaType(VIDEO, None, mt) }.map_err(failed("format"))?;
        // SAFETY: as above.
        let _ = unsafe { reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false) };
        // SAFETY: as above.
        unsafe { reader.SetStreamSelection(VIDEO, true) }.map_err(failed("format"))?;
        let row = match format.pixels {
            PixelFormat::Yuy2 => 2 * format.width,
            PixelFormat::Nv12 => format.width,
        };
        // A negative stride means the rows are stored bottom up.
        // SAFETY: as above.
        let stride = unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map_or(i64::from(row), |s| i64::from(s as i32));
        Ok((reader, *format, stride.unsigned_abs() as usize, stride < 0))
    }
}

impl Camera for MfCamera {
    type Frame<'a> = Frame<'a>;

    fn frame_rate(&self) -> Option<f64> {
        Some(self.format.fps)
    }

    fn waker(&self) -> Arc<dyn Wake> {
        Arc::clone(&self.mailbox) as Arc<dyn Wake>
    }

    fn asked(&self) -> bool {
        self.asked
    }

    fn read(
        &mut self,
        timeout: Duration,
        f: &mut dyn FnMut(&Frame<'_>),
    ) -> Result<bool, CameraError> {
        let Some(reader) = self.reader.as_ref() else {
            return Err(CameraError::Failed {
                step: "read",
                code: 0,
                message: "the camera is closed".into(),
            });
        };
        if !self.asked {
            // SAFETY: an asynchronous read takes no out-pointers; the
            // sample comes to the callback.
            unsafe { reader.ReadSample(VIDEO, 0, None, None, None, None) }.map_err(read_failed)?;
            self.asked = true;
        }
        let Delivery {
            status,
            flags,
            sample,
        } = match self.mailbox.wait(timeout) {
            Waited::Got(d) => d,
            // The sample asked for is kept for the next read.
            Waited::Woken | Waited::TimedOut => return Ok(false),
        };
        self.asked = false;
        status.ok().map_err(read_failed)?;
        let flags = flags as i32;
        for (flag, what) in [
            (MF_SOURCE_READERF_ERROR.0, "the reader's error flag"),
            (MF_SOURCE_READERF_ENDOFSTREAM.0, "the end of the stream"),
            // The layout read at the open may no longer hold.
            (
                MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0,
                "a change of format",
            ),
        ] {
            if flags & flag != 0 {
                return Err(CameraError::Failed {
                    step: "read",
                    code: 0,
                    message: what.into(),
                });
            }
        }
        let Some(sample) = sample else {
            return Ok(false);
        };
        // SAFETY: plain COM calls on the sample just read.
        let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(failed("buffer"))?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: as above; unlocked below.
        unsafe { buffer.Lock(&mut p, None, Some(&mut len)) }.map_err(failed("buffer"))?;
        if !p.is_null() {
            // SAFETY: Media Foundation guarantees `len` bytes at `p` until
            // the Unlock below, and the slice doesn't outlive it.
            let data = unsafe { std::slice::from_raw_parts(p, len as usize) };
            f(&Frame {
                format: self.format.pixels,
                width: self.format.width as usize,
                height: self.format.height as usize,
                stride: self.stride,
                bottom_up: self.bottom_up,
                data,
            });
        }
        // SAFETY: pairs the Lock above.
        let _ = unsafe { buffer.Unlock() };
        Ok(true)
    }
}

impl Drop for MfCamera {
    fn drop(&mut self) {
        // A sample asked for may still come after this, on Media
        // Foundation's thread: the box is closed, so it is let go at once.
        self.mailbox.close();
        // Released with a sample asked for, as Microsoft's capture samples
        // release theirs (D-071). The reader owns the source and usually
        // shuts it down as it goes; the source's own shutdown then gives
        // MF_E_SHUTDOWN, which is fine.
        drop(self.reader.take());
        // SAFETY: shuts down our own objects; nothing uses them after.
        let _ = unsafe { self.source.Shutdown() };
        // SAFETY: as above.
        let _ = unsafe { self.activate.ShutdownObject() };
    }
}

#[cfg(test)]
mod tests {
    use std::thread::JoinHandle;
    use std::time::Instant;

    use super::*;
    use crate::camera::{AUTO, pick_camera};

    fn wake_in(waker: Arc<dyn Wake>, after: Duration) -> JoinHandle<()> {
        std::thread::spawn(move || {
            std::thread::sleep(after);
            waker.wake();
        })
    }

    /// Reads until a frame comes.
    fn frame(cam: &mut MfCamera) {
        while !cam
            .read(Duration::from_secs(3), &mut |f: &Frame<'_>| {
                assert!(f.check().is_ok(), "a whole frame");
            })
            .expect("the camera reads")
        {}
    }

    /// What this computer has, and what "auto" would calibrate with. Opens
    /// no camera: `cargo test -p hootkey-gaze cameras_here -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "prints what this computer has"]
    fn the_cameras_here_and_where_they_sit() {
        let _com = Com::init().expect("COM");
        let listed = cameras().expect("the cameras are listed");
        for (place, c) in &listed {
            let (in_computer, pld) = place_facts(&c.id);
            println!("{place:?}: {} ({})", c.name, c.id);
            println!("  in the computer: {in_computer:?}, _PLD: {pld:?}");
        }
        println!("auto: {:?}", pick_camera(&listed, AUTO, None));
    }

    #[test]
    fn a_device_windows_doesnt_know_has_no_place_of_its_own() {
        let id = r"\\?\usb#vid_0000&pid_0000#none#{e5323777-f976-4f5b-9b55-b94699c46e44}\global";
        assert_eq!(device(id), None);
        assert_eq!(place_facts(id), (None, None));
        assert_eq!(place(id), Place::BuiltIn);
    }

    /// The asynchronous reader, live (D-071): 25 frames; then, 5 times, a
    /// wake 50 ms after a frame ends the wait for the next, and the frame
    /// asked for comes to the read after; then the camera closes with a
    /// frame asked for, and opens again. Prints counts and times only; no
    /// frame leaves memory. Opens the camera, so it runs only with the
    /// user's OK:
    /// `cargo test --release -p hootkey-gaze live_async -- --ignored --nocapture`,
    /// with `HOOTKEY_CAMERA` to pick another camera than "auto" does.
    #[test]
    #[ignore = "opens the camera: run it only with the user's OK"]
    fn live_async_reads_and_a_wake_ends_a_read() {
        let _com = Com::init().expect("COM");
        let choice = std::env::var("HOOTKEY_CAMERA").unwrap_or_else(|_| AUTO.into());
        let listed = cameras().expect("the cameras are listed");
        let info = pick_camera(&listed, &choice, None)
            .expect("the camera")
            .clone();
        let opened = Instant::now();
        let mut cam = MfCamera::open(&info).expect("the camera opens");
        let open_ms = opened.elapsed().as_millis();
        let (mut frames, mut empty, mut first) = (0u32, 0u32, None);
        while frames < 25 {
            let got = cam
                .read(Duration::from_secs(3), &mut |f: &Frame<'_>| {
                    assert!(f.check().is_ok(), "a whole frame");
                })
                .expect("the camera reads");
            if got {
                frames += 1;
                first.get_or_insert_with(|| opened.elapsed());
            } else {
                empty += 1;
            }
        }
        let first = first.unwrap_or_default();
        let fps = f64::from(frames - 1) / (opened.elapsed() - first).as_secs_f64();
        let wake = Duration::from_millis(50);
        let mut ended = Vec::new();
        let mut kept = Vec::new();
        for _ in 0..5 {
            frame(&mut cam);
            let w = wake_in(cam.waker(), wake);
            let t = Instant::now();
            let got = cam
                .read(Duration::from_secs(10), &mut |_: &Frame<'_>| {})
                .expect("the camera reads");
            ended.push((got, t.elapsed().as_millis()));
            w.join().expect("the waking thread");
            let t = Instant::now();
            frame(&mut cam);
            kept.push(t.elapsed().as_millis());
        }
        frame(&mut cam);
        let w = wake_in(cam.waker(), wake);
        let got = cam
            .read(Duration::from_secs(10), &mut |_: &Frame<'_>| {})
            .expect("the camera reads");
        w.join().expect("the waking thread");
        let closing = Instant::now();
        drop(cam);
        let close_ms = closing.elapsed().as_millis();
        let again = Instant::now();
        let mut cam = MfCamera::open(&info).expect("the camera opens again");
        frame(&mut cam);
        let again_ms = again.elapsed().as_millis();
        drop(cam);
        println!(
            "{}: open {open_ms} ms, first frame {} ms, {fps:.2} fps, \
             {empty} reads without a frame in {frames} frames",
            info.name,
            first.as_millis()
        );
        println!(
            "a wake {} ms after a frame: (frame?, ms the read took) {ended:?}; \
             ms to the next frame after it {kept:?}",
            wake.as_millis()
        );
        println!(
            "closed with a frame asked for (the last read gave one: {got}) \
             in {close_ms} ms; opened again and read a frame in {again_ms} ms"
        );
    }
}
