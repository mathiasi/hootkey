// SPDX-License-Identifier: GPL-3.0-or-later
//! nokhwa 0.10.11 with its Media Foundation backend, used as its README
//! shows: query, `Camera::with_backend` with an exact format, `open_stream`,
//! then `frame_raw` per frame. nokhwa copies each frame into a new Vec; the
//! copy is part of what is measured. Closing is `stop_stream` and drop:
//! nokhwa releases its source reader but doesn't shut the source or its
//! activation object down itself.

use nokhwa::Camera;
use nokhwa::pixel_format::LumaFormat;
use nokhwa::utils::{
    ApiBackend, CameraFormat, FrameFormat, RequestedFormat, RequestedFormatType, Resolution,
};

use crate::cam::{Cam, CamError, Config, Format, Marks, Read};
use crate::convert::{Frame, Pix};

fn nerr(step: &'static str) -> impl Fn(nokhwa::NokhwaError) -> CamError {
    move |e| CamError::new(step, "nokhwa", e.to_string())
}

pub struct Nok {
    cam: Camera,
    format: Format,
}

impl Nok {
    pub fn open(cfg: &Config, marks: &mut Marks) -> Result<Self, CamError> {
        let want = cfg.device.to_lowercase();
        let info = nokhwa::query(ApiBackend::MediaFoundation)
            .map_err(nerr("enumerate"))?
            .into_iter()
            .find(|i| i.human_name().to_lowercase().contains(&want))
            .ok_or_else(|| {
                CamError::new(
                    "enumerate",
                    "not-found",
                    format!("no camera matching {}", cfg.device),
                )
            })?;
        marks.mark("enumerate");
        let res = Resolution::new(cfg.width, cfg.height);
        let make = |fps: u32| {
            let fmt = CameraFormat::new(res, FrameFormat::YUYV, fps);
            Camera::with_backend(
                info.index().clone(),
                RequestedFormat::new::<LumaFormat>(RequestedFormatType::Exact(fmt)),
                ApiBackend::MediaFoundation,
            )
        };
        let mut cam = match make(cfg.fps) {
            Ok(c) => c,
            Err(_) if cfg.fps != 30 => make(30).map_err(nerr("camera"))?,
            Err(e) => return Err(nerr("camera")(e)),
        };
        marks.mark("camera");
        cam.open_stream().map_err(nerr("open stream"))?;
        marks.mark("open stream");
        let f = cam.camera_format();
        Ok(Self {
            format: Format {
                subtype: format!("{:?}", f.format()),
                width: f.width(),
                height: f.height(),
                fps_num: f.frame_rate(),
                fps_den: 1,
                set: true,
            },
            cam,
        })
    }
}

impl Cam for Nok {
    fn format(&self) -> Format {
        self.format.clone()
    }

    fn read(&mut self, f: &mut dyn FnMut(&Frame)) -> Result<Read, CamError> {
        let (w, h) = (self.format.width as usize, self.format.height as usize);
        let raw = self.cam.frame_raw().map_err(nerr("read"))?;
        f(&Frame {
            pix: Pix::Yuy2,
            width: w,
            height: h,
            stride: 2 * w,
            uv_offset: 0,
            uv_stride: 0,
            data: &raw,
        });
        Ok(Read::Frame)
    }

    fn close(mut self: Box<Self>, marks: &mut Marks) -> Result<(), CamError> {
        let r = self.cam.stop_stream().map_err(nerr("stop stream"));
        marks.mark("stop stream");
        drop(self);
        marks.mark("dropped");
        r
    }
}
