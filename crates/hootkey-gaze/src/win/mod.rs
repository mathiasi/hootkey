// SPDX-License-Identifier: GPL-3.0-or-later
//! The Windows source (M4's step 5): the camera through Media Foundation,
//! the face models on ONNX Runtime, and the monitors' device IDs, under
//! the platform-free gaze thread ([`crate::Gaze`]).
//!
//! No `forbid(unsafe_code)` here: it would bind `camera` and `displays`,
//! which allow it with their reason. The workspace denies it in this file.

use std::path::Path;

use hootkey_core::Monitor;
use known_folders::{KnownFolder, get_known_folder_path};
use thiserror::Error;

use crate::camera::{CameraError, CameraInfo};
use crate::files::{ModelFiles, NotFound, search_dirs};
use crate::follow::ModelError;
use crate::source::{Gaze, GazeConfig, Platform, Timing};

mod camera;
mod displays;
mod models;

pub use displays::monitor_device;

use camera::{Com, MfCamera};
use models::OrtModels;

/// Why gaze can't start.
#[derive(Debug, Error)]
pub enum StartError {
    #[error(transparent)]
    Models(#[from] NotFound),
    #[error("the gaze thread didn't start: {0}")]
    Thread(#[from] std::io::Error),
}

/// Finds ONNX Runtime and the face models ([`crate::files`]) and starts
/// the gaze thread, off: nothing is loaded and the camera isn't opened
/// until [`crate::GazeControl::set_on`].
pub fn start(config: GazeConfig) -> Result<Gaze, StartError> {
    let exe = std::env::current_exe().ok();
    let local = get_known_folder_path(KnownFolder::LocalAppData);
    let dirs = search_dirs(exe.as_deref(), local.as_deref());
    let files = ModelFiles::find(&dirs, Path::is_file)?;
    tracing::info!("gaze's models are in {}", files.dir.display());
    Ok(Gaze::spawn(
        move || WinPlatform::new(files),
        config,
        Timing::DEFAULT,
    )?)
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
    type Models = OrtModels;

    fn cameras(&mut self) -> Result<Vec<CameraInfo>, CameraError> {
        self.com()?;
        camera::cameras()
    }

    fn open(&mut self, camera: &CameraInfo) -> Result<MfCamera, CameraError> {
        self.com()?;
        MfCamera::open(camera)
    }

    fn load_models(&mut self) -> Result<OrtModels, ModelError> {
        OrtModels::load(&self.files)
    }

    fn monitor_device(&mut self, monitor: &Monitor) -> Option<String> {
        monitor_device(&monitor.name)
    }
}
