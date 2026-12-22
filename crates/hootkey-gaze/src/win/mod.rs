// SPDX-License-Identifier: GPL-3.0-or-later
//! The Windows source (M4's step 5): the camera through Media Foundation,
//! the face models on ONNX Runtime, and the monitors' device IDs, under
//! the platform-free gaze thread ([`crate::Gaze`]).
//!
//! No `forbid(unsafe_code)` here: it would bind `camera`, `displays`, `mf`
//! and `vcruntime`, which allow it with their reason. The workspace denies it
//! in this file.

use std::path::Path;

use hootkey_core::Monitor;
use known_folders::{KnownFolder, get_known_folder_path};
use thiserror::Error;

use crate::calibration::{Check, calibrated_monitors};
use crate::camera::{CameraError, CameraInfo, NoCamera, camera_now, pick_camera};
use crate::files::{ModelFiles, NotFound, search_dirs};
use crate::follow::ByPoints;
use crate::source::{Gaze, GazeConfig, ModelError, Platform, Timing, check_file};

mod camera;
mod displays;
mod mf;
mod models;
mod vcruntime;

pub use crate::camera::NO_MEDIA_FOUNDATION;
pub use displays::monitor_device;

use camera::{Com, MfCamera};
use mf::MediaFoundation;
use models::OrtModels;

/// Why gaze can't start.
#[derive(Debug, Error)]
pub enum StartError {
    #[error(transparent)]
    Models(#[from] NotFound),
    #[error("{0}")]
    Camera(CameraError),
    #[error("the gaze thread didn't start: {0}")]
    Thread(#[from] std::io::Error),
}

/// Finds ONNX Runtime and the face models ([`crate::files`]), loads Media
/// Foundation's DLLs, which Windows may not have ([`mf`]), and starts the
/// gaze thread, off: the models aren't loaded and the camera isn't opened
/// until [`crate::GazeControl::set_on`].
pub fn start(config: GazeConfig) -> Result<Gaze, StartError> {
    let exe = std::env::current_exe().ok();
    let local = get_known_folder_path(KnownFolder::LocalAppData);
    let dirs = search_dirs(exe.as_deref(), local.as_deref());
    let files = ModelFiles::find(&dirs, Path::is_file)?;
    tracing::info!("gaze's models are in {}", files.dir.display());
    MediaFoundation::get().map_err(StartError::Camera)?;
    Ok(Gaze::spawn(
        move || WinPlatform::new(files),
        config,
        Timing::DEFAULT,
    )?)
}

/// The calibration file against the camera gaze would read for `config` and
/// these monitors, for asking the user to calibrate again when either changed
/// (M4, "Calibration"). Without a file it does nothing more. Else it lists
/// the cameras, opening none, on a thread of its own for COM; with the
/// camera unplugged, only the monitors are compared, unless `config` leaves
/// the pick to Hootkey and it would pick another (D-rfmhg). A list that fails is
/// [`Check::Unchecked`], not an unplugged camera. It waits for that list,
/// so call it off the app's main thread.
pub fn check(config: &GazeConfig, monitors: &[Monitor]) -> Check {
    check_file::<WinPlatform>(
        config,
        || calibrated_monitors(monitors, |m| monitor_device(&m.name)),
        |calibrated| {
            std::thread::scope(|s| {
                std::thread::Builder::new()
                    .name("gaze-check".into())
                    .spawn_scoped(s, || {
                        let _com = Com::init().map_err(|e| e.to_string())?;
                        let cameras = camera::cameras().map_err(|e| e.to_string())?;
                        Ok(camera_now(&cameras, &config.camera, calibrated))
                    })
                    .map_err(|e| e.to_string())?
                    .join()
                    .map_err(|_| "its thread panicked".to_owned())?
            })
        },
    )
}

/// The system, on the gaze thread.
#[derive(Debug)]
struct WinPlatform {
    com: Result<Com, CameraError>,
    files: ModelFiles,
}

impl WinPlatform {
    fn new(files: ModelFiles) -> Self {
        Self {
            com: Com::init(),
            files,
        }
    }

    fn com(&self) -> Result<(), CameraError> {
        self.com.as_ref().map(|_| ()).map_err(Clone::clone)
    }
}

impl Platform for WinPlatform {
    type Camera = MfCamera;
    type Reader = ByPoints<OrtModels>;

    fn camera(&mut self, choice: &str, calibrated: Option<&str>) -> Result<CameraInfo, NoCamera> {
        self.com().map_err(NoCamera::Unlisted)?;
        let cameras = camera::cameras().map_err(NoCamera::Unlisted)?;
        pick_camera(&cameras, choice, calibrated)
            .cloned()
            .map_err(NoCamera::NotThere)
    }

    fn open(&mut self, camera: &CameraInfo) -> Result<MfCamera, CameraError> {
        self.com()?;
        MfCamera::open(camera)
    }

    fn load_reader(&mut self) -> Result<Self::Reader, ModelError> {
        OrtModels::load(&self.files).map(ByPoints::new)
    }

    fn monitor_device(&mut self, monitor: &Monitor) -> Option<String> {
        monitor_device(&monitor.name)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::camera::{Camera, pick_camera};
    use crate::face::{FaceShape, HeadPose};
    use crate::follow::Follower;
    use crate::frame::Frame;
    use crate::source::HFOV_DEG;
    use crate::stats::Minute;

    /// The camera and the models, live, for 150 frames: 30 s at 5 fps.
    /// Prints counts and times only; no frame leaves memory. Opens the
    /// camera, so it runs only with the user's OK:
    /// `cargo test --release -p hootkey-gaze live -- --ignored --nocapture`,
    /// with `HOOTKEY_MODELS` set to the models' folder, and
    /// `HOOTKEY_CAMERA` to pick another camera than "auto" does.
    #[test]
    #[ignore = "opens the camera: run it only with the user's OK"]
    fn the_live_camera_reads_and_the_models_find_the_face() {
        let dir = std::env::var_os("HOOTKEY_MODELS").expect("HOOTKEY_MODELS");
        let choice = std::env::var("HOOTKEY_CAMERA")
            .unwrap_or_else(|_| GazeConfig::DEFAULT_CAMERA.to_owned());
        let mut p = WinPlatform::new(ModelFiles::in_dir(Path::new(&dir)));
        let cameras = camera::cameras().expect("the cameras are listed");
        let names: Vec<&str> = cameras.iter().map(|(_, c)| c.name.as_str()).collect();
        println!("cameras: {names:?}");
        let info = pick_camera(&cameras, &choice, None)
            .expect("the camera")
            .clone();
        let mut models = OrtModels::load(&p.files).expect("the models load");
        let opened = Instant::now();
        let mut cam = p.open(&info).expect("the camera opens");
        let open_ms = opened.elapsed().as_millis();
        let mut follower = Follower::new();
        let mut head: Option<HeadPose> = None;
        let mut minute = Minute::default();
        let mut first = None;
        let mut format = String::new();
        let mut plausible = 0;
        while minute.frames < 150 {
            let got = cam
                .read(std::time::Duration::from_secs(3), &mut |f: &Frame<'_>| {
                    first.get_or_insert_with(|| opened.elapsed());
                    if format.is_empty() {
                        format = format!(
                            "{:?} {}×{}, stride {}, bottom up {}",
                            f.format, f.width, f.height, f.stride, f.bottom_up
                        );
                    }
                    f.check().expect("a whole frame");
                    let t = Instant::now();
                    let h = head.get_or_insert_with(|| {
                        let c = crate::pose::Camera::from_hfov(
                            f.width as f64,
                            f.height as f64,
                            HFOV_DEG,
                        );
                        HeadPose::new(FaceShape::GENERIC, c)
                    });
                    let face = follower.next(f, &mut models).expect("the models run");
                    plausible += u32::from(face.is_some_and(|x| x.plausible));
                    let pose = face.and_then(|x| h.solve(&x.landmarks, x.face_box));
                    minute.frame(
                        t.elapsed().as_secs_f32() * 1000.0,
                        pose.is_some(),
                        face.is_none_or(|x| x.detected),
                    );
                })
                .expect("the camera reads");
            if !got {
                println!("a read gave no frame");
            }
        }
        let wall = opened.elapsed();
        let closing = Instant::now();
        drop(cam);
        let close_ms = closing.elapsed().as_millis();
        let first = first.unwrap_or_default();
        let fps = f64::from(minute.frames - 1) / (wall - first).as_secs_f64();
        println!("{} at {format}", info.name);
        println!(
            "open {open_ms} ms, first frame {} ms, close {close_ms} ms, {fps:.2} fps",
            first.as_millis()
        );
        println!(
            "{} frames: {} with a pose, {plausible} plausible, YuNet on {}; \
             {:.2} ms p50, {:.2} ms p95 a frame",
            minute.frames,
            minute.faces,
            minute.detections,
            minute.ms_at(50.0),
            minute.ms_at(95.0)
        );
    }
}
