// SPDX-License-Identifier: GPL-3.0-or-later
//! WinRT's `MediaCapture` with a `MediaFrameReader`, in either sharing mode.
//!
//! - Exclusive control: the source is set to YUY2 at the size and rate asked
//!   for, and frames come through unconverted.
//! - Shared, read-only: the format can't be set, so the reader is asked for
//!   NV12 at our size and converts whatever the camera sends.
//!
//! Memory preference is the CPU, so each frame is a `SoftwareBitmap`. The
//! reader's FrameArrived only wakes `read`, which takes the latest frame on
//! the reading thread. Stream-state, exclusive-control and failure events go
//! to the notes.

use std::sync::mpsc::{Receiver, Sender, SyncSender, sync_channel};
use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Imaging::{BitmapBufferAccessMode, BitmapPixelFormat, BitmapSize};
use windows::Media::Capture::Frames::{
    MediaFrameReader, MediaFrameReaderAcquisitionMode, MediaFrameReaderStartStatus,
    MediaFrameSourceGroup, MediaFrameSourceKind,
};
use windows::Media::Capture::{
    MediaCapture, MediaCaptureFailedEventHandler, MediaCaptureInitializationSettings,
    MediaCaptureMemoryPreference, MediaCaptureSharingMode, MediaStreamType, StreamingCaptureMode,
};
use windows::Media::MediaProperties::MediaEncodingSubtypes;
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::core::{HSTRING, Interface};

use crate::cam::{Backend, Cam, CamError, Config, Format, Marks, Note, Read, note, werr};
use crate::convert::{Frame, Pix};

pub struct WinRt {
    capture: MediaCapture,
    reader: MediaFrameReader,
    token: i64,
    wake: Receiver<()>,
    format: Format,
}

fn status_name(s: MediaFrameReaderStartStatus) -> &'static str {
    match s {
        MediaFrameReaderStartStatus::Success => "Success",
        MediaFrameReaderStartStatus::UnknownFailure => "UnknownFailure",
        MediaFrameReaderStartStatus::DeviceNotAvailable => "DeviceNotAvailable",
        MediaFrameReaderStartStatus::OutputFormatNotSupported => "OutputFormatNotSupported",
        MediaFrameReaderStartStatus::ExclusiveControlNotAvailable => "ExclusiveControlNotAvailable",
        _ => "Other",
    }
}

/// Source groups and their colour sources, for `devices`.
pub fn groups() -> Result<Vec<(String, Vec<String>)>, CamError> {
    let groups = MediaFrameSourceGroup::FindAllAsync()
        .and_then(|op| op.join())
        .map_err(werr("find groups"))?;
    let mut out = Vec::new();
    for g in &groups {
        let name = g.DisplayName().map(|s| s.to_string()).unwrap_or_default();
        let mut infos = Vec::new();
        if let Ok(list) = g.SourceInfos() {
            for i in &list {
                let kind = i.SourceKind().map(|k| k.0).unwrap_or(-1);
                let stream = i.MediaStreamType().map(|k| k.0).unwrap_or(-1);
                infos.push(format!("kind {kind}, stream type {stream}"));
            }
        }
        out.push((name, infos));
    }
    Ok(out)
}

fn subtype_eq(a: &HSTRING, b: &str) -> bool {
    a.to_string().eq_ignore_ascii_case(b)
}

impl WinRt {
    pub fn open(cfg: &Config, notes: Sender<Note>, marks: &mut Marks) -> Result<Self, CamError> {
        let shared = cfg.backend == Backend::WinrtShared;
        let want = cfg.device.to_lowercase();
        let groups = MediaFrameSourceGroup::FindAllAsync()
            .and_then(|op| op.join())
            .map_err(werr("find groups"))?;
        let mut found = None;
        for g in &groups {
            let name = g.DisplayName().map(|s| s.to_string()).unwrap_or_default();
            if !name.to_lowercase().contains(&want) {
                continue;
            }
            for info in &g.SourceInfos().map_err(werr("find groups"))? {
                let color = info.SourceKind().ok() == Some(MediaFrameSourceKind::Color);
                let video = matches!(
                    info.MediaStreamType().ok(),
                    Some(MediaStreamType::VideoRecord | MediaStreamType::VideoPreview)
                );
                if color && video && found.is_none() {
                    found = Some((g.clone(), info.Id().map_err(werr("find groups"))?));
                }
            }
        }
        let (group, source_id) = found.ok_or_else(|| {
            CamError::new(
                "find groups",
                "not-found",
                format!("no colour source matching {}", cfg.device),
            )
        })?;
        marks.mark("enumerate");

        let settings = MediaCaptureInitializationSettings::new().map_err(werr("settings"))?;
        let set = || -> windows::core::Result<()> {
            settings.SetSourceGroup(&group)?;
            settings.SetSharingMode(if shared {
                MediaCaptureSharingMode::SharedReadOnly
            } else {
                MediaCaptureSharingMode::ExclusiveControl
            })?;
            settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
            settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)
        };
        set().map_err(werr("settings"))?;
        let capture = MediaCapture::new().map_err(werr("initialize"))?;
        {
            let n = notes.clone();
            let _ = capture.Failed(&MediaCaptureFailedEventHandler::new(move |_, args| {
                if let Some(a) = args.as_ref() {
                    let code = a.Code().unwrap_or(0);
                    note(&n, format!("winrt: Failed 0x{code:08X}"));
                }
                Ok(())
            }));
            let n = notes.clone();
            let _ = capture.CameraStreamStateChanged(&TypedEventHandler::new(
                move |sender: windows::core::Ref<MediaCapture>, _| {
                    let state = sender.as_ref().and_then(|c| c.CameraStreamState().ok());
                    note(
                        &n,
                        format!("winrt: camera stream state {:?}", state.map(|s| s.0)),
                    );
                    Ok(())
                },
            ));
            let n = notes.clone();
            let _ = capture.CaptureDeviceExclusiveControlStatusChanged(&TypedEventHandler::new(
                move |_, args: windows::core::Ref<
                    windows::Media::Capture::MediaCaptureDeviceExclusiveControlStatusChangedEventArgs,
                >| {
                    let st = args.as_ref().and_then(|a| a.Status().ok()).map(|s| s.0);
                    note(&n, format!("winrt: exclusive control status {st:?}"));
                    Ok(())
                },
            ));
        }
        capture
            .InitializeWithSettingsAsync(&settings)
            .and_then(|op| op.join())
            .map_err(werr("initialize"))?;
        marks.mark("initialize");

        let source = capture
            .FrameSources()
            .and_then(|m| m.Lookup(&source_id))
            .map_err(werr("source"))?;
        let mut format = Format::default();
        let reader = if shared {
            if let Ok(cur) = source.CurrentFormat() {
                format.subtype = cur.Subtype().map(|s| s.to_string()).unwrap_or_default();
                if let Ok(v) = cur.VideoFormat() {
                    format.width = v.Width().unwrap_or(0);
                    format.height = v.Height().unwrap_or(0);
                }
                if let Ok(r) = cur.FrameRate() {
                    format.fps_num = r.Numerator().unwrap_or(0);
                    format.fps_den = r.Denominator().unwrap_or(0);
                }
            }
            marks.mark("format (read only)");
            let nv12 = MediaEncodingSubtypes::Nv12().map_err(werr("reader"))?;
            capture
                .CreateFrameReaderWithSubtypeAndSizeAsync(
                    &source,
                    &nv12,
                    BitmapSize {
                        Width: cfg.width,
                        Height: cfg.height,
                    },
                )
                .and_then(|op| op.join())
                .map_err(werr("reader"))?
        } else {
            let mut best: Option<(
                windows::Media::Capture::Frames::MediaFrameFormat,
                f64,
                bool,
                u32,
                u32,
            )> = None;
            for f in &source.SupportedFormats().map_err(werr("format"))? {
                let sub = f.Subtype().unwrap_or_default();
                let Ok(v) = f.VideoFormat() else { continue };
                let (w, h) = (v.Width().unwrap_or(0), v.Height().unwrap_or(0));
                let (num, den) = f
                    .FrameRate()
                    .map(|r| (r.Numerator().unwrap_or(0), r.Denominator().unwrap_or(1)))
                    .unwrap_or((0, 1));
                if !subtype_eq(&sub, "YUY2") || w != cfg.width || h != cfg.height {
                    continue;
                }
                let fps = f64::from(num) / f64::from(den.max(1));
                let exact = (fps - f64::from(cfg.fps)).abs() < 0.01;
                let better = match &best {
                    None => true,
                    Some((_, bfps, bexact, ..)) => (exact && !bexact) || (!bexact && fps > *bfps),
                };
                if better {
                    best = Some((f.clone(), fps, exact, num, den));
                }
            }
            let (f, _, _, num, den) = best.ok_or_else(|| {
                CamError::new(
                    "format",
                    "no-format",
                    format!("no YUY2 at {}x{}", cfg.width, cfg.height),
                )
            })?;
            source
                .SetFormatAsync(&f)
                .and_then(|op| op.join())
                .map_err(werr("format"))?;
            format = Format {
                subtype: "YUY2".into(),
                width: cfg.width,
                height: cfg.height,
                fps_num: num,
                fps_den: den,
                set: true,
            };
            marks.mark("format");
            capture
                .CreateFrameReaderAsync(&source)
                .and_then(|op| op.join())
                .map_err(werr("reader"))?
        };
        reader
            .SetAcquisitionMode(MediaFrameReaderAcquisitionMode::Realtime)
            .map_err(werr("reader"))?;
        let (tx, wake): (SyncSender<()>, Receiver<()>) = sync_channel(1);
        let token = reader
            .FrameArrived(&TypedEventHandler::new(move |_, _| {
                let _ = tx.try_send(());
                Ok(())
            }))
            .map_err(werr("reader"))?;
        marks.mark("reader");
        let status = reader
            .StartAsync()
            .and_then(|op| op.join())
            .map_err(werr("start"))?;
        if status != MediaFrameReaderStartStatus::Success {
            return Err(CamError::new("start", status_name(status), ""));
        }
        marks.mark("start");
        Ok(Self {
            capture,
            reader,
            token,
            wake,
            format,
        })
    }
}

impl Cam for WinRt {
    fn format(&self) -> Format {
        self.format.clone()
    }

    fn read(&mut self, f: &mut dyn FnMut(&Frame)) -> Result<Read, CamError> {
        if self.wake.recv_timeout(Duration::from_secs(1)).is_err() {
            return Ok(Read::Nothing);
        }
        let Ok(frame) = self.reader.TryAcquireLatestFrame() else {
            return Ok(Read::Nothing);
        };
        let bitmap = frame
            .VideoMediaFrame()
            .and_then(|v| v.SoftwareBitmap())
            .map_err(werr("bitmap"))?;
        let pix = match bitmap.BitmapPixelFormat().map_err(werr("bitmap"))? {
            BitmapPixelFormat::Yuy2 => Pix::Yuy2,
            BitmapPixelFormat::Nv12 => Pix::Nv12,
            other => {
                return Err(CamError::new(
                    "bitmap",
                    format!("pixel format {}", other.0),
                    "",
                ));
            }
        };
        let w = bitmap.PixelWidth().map_err(werr("bitmap"))? as usize;
        let h = bitmap.PixelHeight().map_err(werr("bitmap"))? as usize;
        let buffer = bitmap
            .LockBuffer(BitmapBufferAccessMode::Read)
            .map_err(werr("lock"))?;
        let y = buffer.GetPlaneDescription(0).map_err(werr("lock"))?;
        let uv = if pix == Pix::Nv12 {
            Some(buffer.GetPlaneDescription(1).map_err(werr("lock"))?)
        } else {
            None
        };
        let reference = buffer.CreateReference().map_err(werr("lock"))?;
        let access: IMemoryBufferByteAccess = reference.cast().map_err(werr("lock"))?;
        let mut p: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: the buffer stays valid while `reference` is open.
        unsafe { access.GetBuffer(&mut p, &mut len) }.map_err(werr("lock"))?;
        if !p.is_null() {
            let data = unsafe { std::slice::from_raw_parts(p, len as usize) };
            let start = y.StartIndex.max(0) as usize;
            f(&Frame {
                pix,
                width: w,
                height: h,
                stride: y.Stride.max(0) as usize,
                uv_offset: uv.map_or(0, |u| (u.StartIndex.max(0) as usize).saturating_sub(start)),
                uv_stride: uv.map_or(0, |u| u.Stride.max(0) as usize),
                data: &data[start.min(data.len())..],
            });
        }
        drop(access);
        let _ = reference.Close();
        let _ = buffer.Close();
        let _ = bitmap.Close();
        let _ = frame.Close();
        Ok(Read::Frame)
    }

    fn close(self: Box<Self>, marks: &mut Marks) -> Result<(), CamError> {
        let _ = self.reader.RemoveFrameArrived(self.token);
        self.reader
            .StopAsync()
            .and_then(|op| op.join())
            .map_err(werr("stop"))?;
        marks.mark("reader stopped");
        let _ = self.reader.Close();
        self.capture.Close().map_err(werr("close"))?;
        marks.mark("capture closed");
        Ok(())
    }
}
