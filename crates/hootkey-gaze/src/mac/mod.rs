// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac's source (M4, step 10): the camera through CoreMediaIO, the face
//! through Apple's Vision, and the displays' UUIDs, under the platform-free
//! gaze thread ([`crate::Gaze`]). There is no model file to find.
//!
//! No `forbid(unsafe_code)` here: it would bind the files that call the
//! system, which allow it with their reason. The workspace denies it in this
//! file.

use std::sync::Arc;

use hootkey_core::Monitor;

use crate::calibration::{Check, calibrated_monitors};
use crate::camera::{CameraError, CameraInfo};
use crate::mac_camera::pick;
use crate::source::{Gaze, GazeConfig, ModelError, Platform, Timing, check_file};
use crate::vision::ByVision;

mod camera;
mod cmio;
mod displays;
mod vision;

pub use crate::mac_camera::BUILT_IN;
pub use displays::monitor_device;

use camera::{CmioCamera, Incoming};
use vision::AppleVision;

/// Starts the gaze thread, off: the camera isn't opened until
/// [`crate::GazeControl::set_on`]. It never asks for the Camera permission:
/// without it, the camera is lost and tried again.
pub fn start(config: GazeConfig) -> std::io::Result<Gaze> {
    Gaze::spawn(MacPlatform::default, config, Timing::DEFAULT)
}

/// The calibration file against the camera `config` names and these
/// displays, for asking the user to calibrate again when either changed (M4,
/// "Calibration"). It lists the cameras, opening none, and may take a moment:
/// call it off the app's main thread.
pub fn check(config: &GazeConfig, monitors: &[Monitor]) -> Check {
    check_file::<MacPlatform>(
        config,
        || calibrated_monitors(monitors, |m| monitor_device(m.id)),
        || {
            let cameras = camera::cameras().map_err(|e| e.to_string())?;
            Ok(pick(&cameras, &config.camera).map(|c| c.id.clone()))
        },
    )
}

/// The system, on the gaze thread.
#[derive(Debug, Default)]
struct MacPlatform {
    /// Here, since the system may still call into it just after a camera
    /// closed.
    incoming: Arc<Incoming>,
}

impl Platform for MacPlatform {
    type Camera = CmioCamera;
    type Reader = ByVision<AppleVision>;

    fn camera(&mut self, choice: &str) -> Result<Option<CameraInfo>, CameraError> {
        Ok(pick(&camera::cameras()?, choice).cloned())
    }

    fn open(&mut self, camera: &CameraInfo) -> Result<CmioCamera, CameraError> {
        CmioCamera::open(camera, &self.incoming)
    }

    fn load_reader(&mut self) -> Result<Self::Reader, ModelError> {
        Ok(ByVision::new(AppleVision::new()))
    }

    fn monitor_device(&mut self, monitor: &Monitor) -> Option<String> {
        monitor_device(monitor.id)
    }
}
