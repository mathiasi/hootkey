// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera through Media Foundation (D-063), as Spike M read it: the
//! device's activation object, its media source, and a synchronous source
//! reader with converters off, so the camera's own YUY2 comes through. It
//! opens with exclusive use. Closing shuts the source and the activation
//! object down, as Microsoft's capture samples do, so another app can
//! have the camera about 0.35 s later (Spike M).
//!
//! A frame is lent to the caller for one read, from the sample's locked
//! buffer, and unlocked and released right after. Nothing is copied out.

#![allow(unsafe_code, reason = "Media Foundation's COM calls")]

use std::marker::PhantomData;
use std::sync::OnceLock;

use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE,
    MF_READWRITE_DISABLE_CONVERTERS, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFSTARTUP_NOSOCKET, MFStartup,
    MFVideoFormat_NV12, MFVideoFormat_YUY2,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, PWSTR};

use crate::camera::{Camera, CameraError, CameraInfo, Format, pick_format};
use crate::frame::{Frame, PixelFormat};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn failed(step: &'static str) -> impl Fn(windows::core::Error) -> CameraError {
    move |e| CameraError::Failed {
        step,
        code: e.code().0 as u32,
        message: e.message(),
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

/// The cameras listed now.
pub fn cameras() -> Result<Vec<CameraInfo>, CameraError> {
    Ok(devices()?.into_iter().map(|(_, info)| info).collect())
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
        match Self::reader(&source) {
            Ok((reader, format, stride, bottom_up)) => Ok(Self {
                activate,
                source,
                reader: Some(reader),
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
    ) -> Result<(IMFSourceReader, Format, usize, bool), CameraError> {
        let attrs = attributes("reader")?;
        // SAFETY: plain COM calls on our own objects, through to the end.
        unsafe { attrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 1) }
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
    fn frame_rate(&self) -> Option<f64> {
        Some(self.format.fps)
    }

    fn read(&mut self, f: &mut dyn FnMut(&Frame<'_>)) -> Result<bool, CameraError> {
        let Some(reader) = self.reader.as_ref() else {
            return Err(CameraError::Failed {
                step: "read",
                code: 0,
                message: "the camera is closed".into(),
            });
        };
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        // SAFETY: a synchronous read into locals.
        let read =
            unsafe { reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample)) };
        if let Err(e) = read {
            // Another app is streaming from it (D-063).
            if e.code() == MF_E_HW_MFT_FAILED_START_STREAMING {
                return Err(CameraError::Busy);
            }
            return Err(failed("read")(e));
        }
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
        // The reader owns the source and usually shuts it down as it goes;
        // the source's own shutdown then gives MF_E_SHUTDOWN, which is fine.
        drop(self.reader.take());
        // SAFETY: shuts down our own objects; nothing uses them after.
        let _ = unsafe { self.source.Shutdown() };
        // SAFETY: as above.
        let _ = unsafe { self.activate.ShutdownObject() };
    }
}
