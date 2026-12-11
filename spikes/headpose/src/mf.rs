// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike M's reader (spikes/webcam/src/mf.rs, D-063), unchanged but for this
//! line. Media Foundation straight through the `windows` crate: the device's
//! activation object, its media source, and a synchronous source reader with
//! converters off, so the camera's own format comes through. Closing shuts
//! the source and the activation object down, as Microsoft's capture
//! samples do.

use std::sync::OnceLock;
use std::sync::mpsc::Sender;

use serde::Serialize;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_E_SHUTDOWN, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE, MF_READWRITE_DISABLE_CONVERTERS,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_SOURCE_READERF_STREAMTICK, MF_VERSION, MFCreateAttributes,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFSTARTUP_NOSOCKET, MFStartup,
    MFVideoFormat_MJPG, MFVideoFormat_NV12, MFVideoFormat_YUY2,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, PWSTR};

use crate::cam::{Cam, CamError, Config, Format, Marks, Note, Read, note, werr};
use crate::convert::{Frame, Pix};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Starts Media Foundation once per process. Later calls get the first
/// call's result, failure included.
pub fn startup() -> Result<(), CamError> {
    static RESULT: OnceLock<Result<(), CamError>> = OnceLock::new();
    RESULT
        .get_or_init(|| {
            // SAFETY: once per process; MFShutdown is left to process exit.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.map_err(werr("startup"))
        })
        .clone()
}

fn video_attrs() -> Result<IMFAttributes, CamError> {
    let mut attrs: Option<IMFAttributes> = None;
    // SAFETY: out-pointer to an Option.
    unsafe { MFCreateAttributes(&mut attrs, 1) }.map_err(werr("attributes"))?;
    let attrs = attrs.ok_or_else(|| CamError::new("attributes", "null", ""))?;
    unsafe {
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
    }
    .map_err(werr("attributes"))?;
    Ok(attrs)
}

/// Every video capture device: its activation object and friendly name.
pub fn devices() -> Result<Vec<(IMFActivate, String)>, CamError> {
    let attrs = video_attrs()?;
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    // SAFETY: MF allocates the array; each element is taken, then the array freed.
    unsafe { MFEnumDeviceSources(&attrs, &mut list, &mut n) }.map_err(werr("enumerate"))?;
    let mut out = Vec::new();
    if !list.is_null() {
        for i in 0..n as usize {
            // SAFETY: i < n elements, each an owned Option<IMFActivate>.
            if let Some(a) = unsafe { (*list.add(i)).take() } {
                let name =
                    string_attr(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_default();
                out.push((a, name));
            }
        }
        unsafe { CoTaskMemFree(Some(list.cast())) };
    }
    Ok(out)
}

fn string_attr(a: &IMFActivate, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: MF allocates the string; it is copied, then freed.
    unsafe { a.GetAllocatedString(key, &mut p, &mut len) }.ok()?;
    let s = unsafe { p.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(p.0.cast())) };
    s
}

pub fn find(device: &str) -> Result<IMFActivate, CamError> {
    let want = device.to_lowercase();
    devices()?
        .into_iter()
        .find(|(_, name)| name.to_lowercase().contains(&want))
        .map(|(a, _)| a)
        .ok_or_else(|| {
            CamError::new(
                "enumerate",
                "not-found",
                format!("no camera matching {device}"),
            )
        })
}

#[derive(Serialize, Clone, Debug)]
pub struct NativeType {
    pub index: u32,
    pub subtype: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
}

pub fn subtype_name(g: &GUID) -> String {
    if *g == MFVideoFormat_YUY2 {
        "YUY2".into()
    } else if *g == MFVideoFormat_NV12 {
        "NV12".into()
    } else if *g == MFVideoFormat_MJPG {
        "MJPG".into()
    } else {
        // FourCC types keep their code in Data1.
        let b = g.data1.to_le_bytes();
        if b.iter().all(|c| c.is_ascii_graphic()) {
            String::from_utf8_lossy(&b).into_owned()
        } else {
            format!("{g:?}")
        }
    }
}

fn hi_lo(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

pub fn native_types(reader: &IMFSourceReader) -> Vec<(IMFMediaType, NativeType)> {
    let mut out = Vec::new();
    for i in 0.. {
        // SAFETY: plain COM calls; the loop ends at MF_E_NO_MORE_TYPES.
        let Ok(mt) = (unsafe { reader.GetNativeMediaType(VIDEO, i) }) else {
            break;
        };
        let sub = unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
        let (w, h) = hi_lo(unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0));
        let (num, den) = hi_lo(unsafe { mt.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(0));
        out.push((
            mt,
            NativeType {
                index: i,
                subtype: subtype_name(&sub),
                width: w,
                height: h,
                fps_num: num,
                fps_den: den,
            },
        ));
    }
    out
}

fn fps_of(t: &NativeType) -> f64 {
    f64::from(t.fps_num) / f64::from(t.fps_den.max(1))
}

/// YUY2 at the size and rate asked for; else YUY2 at that size and its
/// highest rate; then the same for NV12.
pub fn pick(types: &[(IMFMediaType, NativeType)], cfg: &Config) -> Option<usize> {
    for sub in ["YUY2", "NV12"] {
        let at_size: Vec<usize> = (0..types.len())
            .filter(|&i| {
                let t = &types[i].1;
                t.subtype == sub && t.width == cfg.width && t.height == cfg.height
            })
            .collect();
        if let Some(&i) = at_size
            .iter()
            .find(|&&i| (fps_of(&types[i].1) - f64::from(cfg.fps)).abs() < 0.01)
        {
            return Some(i);
        }
        if let Some(&i) = at_size
            .iter()
            .max_by(|&&a, &&b| fps_of(&types[a].1).total_cmp(&fps_of(&types[b].1)))
        {
            return Some(i);
        }
    }
    None
}

pub struct Mf {
    activate: IMFActivate,
    source: IMFMediaSource,
    reader: Option<IMFSourceReader>,
    format: Format,
    pix: Pix,
    stride: usize,
    notes: Sender<Note>,
}

impl Mf {
    pub fn open(cfg: &Config, notes: Sender<Note>, marks: &mut Marks) -> Result<Self, CamError> {
        startup()?;
        marks.mark("startup");
        let activate = find(&cfg.device)?;
        marks.mark("enumerate");
        // SAFETY: plain COM calls on objects we own.
        let source: IMFMediaSource = match unsafe { activate.ActivateObject() } {
            Ok(s) => s,
            Err(e) => {
                let _ = unsafe { activate.ShutdownObject() };
                return Err(werr("activate")(e));
            }
        };
        marks.mark("activate");
        // Past here a failure shuts down what was made; `Mf` owns it only
        // once it is set up.
        match Self::setup(cfg, &source, marks) {
            Ok((reader, format, pix, stride)) => Ok(Self {
                activate,
                source,
                reader: Some(reader),
                format,
                pix,
                stride,
                notes,
            }),
            Err(e) => {
                // SAFETY: shuts down objects we own; nothing uses them after.
                let _ = unsafe { source.Shutdown() };
                let _ = unsafe { activate.ShutdownObject() };
                Err(e)
            }
        }
    }

    /// The reader on the source, at the format asked for.
    fn setup(
        cfg: &Config,
        source: &IMFMediaSource,
        marks: &mut Marks,
    ) -> Result<(IMFSourceReader, Format, Pix, usize), CamError> {
        let mut attrs: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut attrs, 1) }.map_err(werr("reader"))?;
        let attrs = attrs.ok_or_else(|| CamError::new("reader", "null", ""))?;
        unsafe { attrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 1) }.map_err(werr("reader"))?;
        let reader = unsafe { MFCreateSourceReaderFromMediaSource(source, &attrs) }
            .map_err(werr("reader"))?;
        marks.mark("reader");
        let types = native_types(&reader);
        let i = pick(&types, cfg).ok_or_else(|| {
            CamError::new(
                "format",
                "no-format",
                format!("no YUY2 or NV12 at {}x{}", cfg.width, cfg.height),
            )
        })?;
        let (mt, t) = &types[i];
        unsafe { reader.SetCurrentMediaType(VIDEO, None, mt) }.map_err(werr("format"))?;
        let _ = unsafe { reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false) };
        unsafe { reader.SetStreamSelection(VIDEO, true) }.map_err(werr("format"))?;
        marks.mark("format");
        let pix = if t.subtype == "NV12" {
            Pix::Nv12
        } else {
            Pix::Yuy2
        };
        let default_stride = if pix == Pix::Nv12 {
            t.width
        } else {
            2 * t.width
        };
        let stride = unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|s| (s as i32).unsigned_abs())
            .unwrap_or(default_stride) as usize;
        let format = Format {
            subtype: t.subtype.clone(),
            width: t.width,
            height: t.height,
            fps_num: t.fps_num,
            fps_den: t.fps_den,
            set: true,
        };
        Ok((reader, format, pix, stride))
    }
}

impl Cam for Mf {
    fn format(&self) -> Format {
        self.format.clone()
    }

    fn read(&mut self, f: &mut dyn FnMut(&Frame)) -> Result<Read, CamError> {
        let reader = self.reader.as_ref().expect("open");
        let mut flags = 0u32;
        let mut ts = 0i64;
        let mut sample: Option<IMFSample> = None;
        // SAFETY: synchronous read into locals.
        unsafe {
            reader.ReadSample(
                VIDEO,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample),
            )
        }
        .map_err(werr("read"))?;
        let flags = flags as i32;
        if flags & MF_SOURCE_READERF_ERROR.0 != 0 {
            return Err(CamError::new(
                "read",
                "flag-error",
                "MF_SOURCE_READERF_ERROR",
            ));
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 != 0 {
            return Err(CamError::new("read", "end-of-stream", ""));
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 != 0 {
            // The layout saved at open may no longer hold, so the sample isn't
            // decoded with it; the run stops instead.
            note(&self.notes, "mf: current media type changed");
            return Err(CamError::new(
                "read",
                "type-changed",
                "MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED",
            ));
        }
        if flags & MF_SOURCE_READERF_STREAMTICK.0 != 0 {
            note(&self.notes, "mf: stream tick");
        }
        let Some(sample) = sample else {
            return Ok(Read::Nothing);
        };
        let buf = unsafe { sample.ConvertToContiguousBuffer() }.map_err(werr("buffer"))?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        unsafe { buf.Lock(&mut p, None, Some(&mut len)) }.map_err(werr("lock"))?;
        if !p.is_null() {
            // SAFETY: MF guarantees `len` bytes at `p` until Unlock.
            let data = unsafe { std::slice::from_raw_parts(p, len as usize) };
            let (w, h) = (self.format.width as usize, self.format.height as usize);
            f(&Frame {
                pix: self.pix,
                width: w,
                height: h,
                stride: self.stride,
                uv_offset: self.stride * h,
                uv_stride: self.stride,
                data,
            });
        }
        let _ = unsafe { buf.Unlock() };
        Ok(Read::Frame)
    }

    fn close(mut self: Box<Self>, marks: &mut Marks) -> Result<(), CamError> {
        drop(self.reader.take());
        marks.mark("reader released");
        // SAFETY: shuts down objects we own; nothing uses them after.
        // Releasing the reader usually shut the source down already
        // (MF_E_SHUTDOWN), since it owns it.
        // Both shutdowns are tried; the first real error is returned after.
        let source = match unsafe { self.source.Shutdown() } {
            Ok(()) => {
                marks.mark("source shut down");
                Ok(())
            }
            Err(e) if e.code() == MF_E_SHUTDOWN => {
                marks.mark("source was shut down by the reader");
                Ok(())
            }
            Err(e) => Err(werr("source shutdown")(e)),
        };
        let activate = unsafe { self.activate.ShutdownObject() }.map_err(werr("activate shutdown"));
        if activate.is_ok() {
            marks.mark("activate shut down");
        }
        source.and(activate)
    }
}
