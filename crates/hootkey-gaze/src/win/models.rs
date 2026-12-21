// SPDX-License-Identifier: GPL-3.0-or-later
//! The face models on ONNX Runtime 1.31.1, through `ort` with
//! `load-dynamic` (D-066): Microsoft's `onnxruntime.dll` from the models
//! folder ([`crate::files`]), loaded by its full path. On the CPU, one
//! session per model, one thread each. ONNX Runtime's telemetry, on by
//! default in Microsoft's builds, is switched off.

#![forbid(unsafe_code)]

use std::error::Error;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use ort::LoadDynamicError;
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::TensorRef;

use crate::detect::{Detection, Output, decode};
use crate::face::FaceBox;
use crate::files::ModelFiles;
use crate::follow::{FaceModels, Landmarks};
use crate::frame::{Crop, Frame, crop_rgb, half_bgr, half_size};
use crate::landmarks::{Face3dmm, Npy, SIZE, npy_f32};
use crate::source::ModelError;
use crate::win::vcruntime::{self, DOWNLOAD};

/// The process's one environment: `ort` allows one, ever, so it is kept
/// once built.
static ENV: Mutex<Option<Environment>> = Mutex::new(None);

/// A DLL that Windows won't load may lack the Visual C++ runtime, and
/// Windows' error doesn't name it.
fn not_loaded(e: &LoadDynamicError) -> ModelError {
    ModelError(match e {
        LoadDynamicError::Dlopen { error, path } => {
            // Windows' own error, which `error`'s words leave out.
            let why = error
                .source()
                .map_or_else(|| error.to_string(), ToString::to_string);
            format!(
                "ONNX Runtime didn't load: {why}, {}. It needs Microsoft's \
                 newest Visual C++ runtime for x64, {DOWNLOAD}",
                path.display()
            )
        }
        _ => format!("ONNX Runtime: {e}"),
    })
}

fn environment(runtime: &Path) -> Result<Environment, ModelError> {
    let mut env = ENV.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(e) = env.as_ref() {
        return Ok(e.clone());
    }
    vcruntime::check().map_err(|why| ModelError(format!("ONNX Runtime didn't load: {why}")))?;
    let built = ort::init_from(runtime)
        .map_err(|e| not_loaded(&e))?
        .with_name("hootkey-gaze")
        .with_telemetry(false)
        .build()
        .map_err(|e| ModelError(format!("ONNX Runtime: {e}")))?;
    *env = Some(built.clone());
    Ok(built)
}

/// One model's session.
#[derive(Debug)]
struct Net {
    name: &'static str,
    session: Session,
    input: String,
}

impl Net {
    fn load(env: &Environment, file: &Path, name: &'static str) -> Result<Self, ModelError> {
        let e = |e: ort::Error<_>| ModelError(format!("{name}: {e}"));
        let session = Session::builder(env)
            .map_err(|e| ModelError(format!("{name}: {e}")))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(e)?
            .with_intra_threads(1)
            .map_err(e)?
            .with_inter_threads(1)
            .map_err(e)?
            .with_parallel_execution(false)
            .map_err(e)?
            .commit_from_file(file)
            .map_err(|e| ModelError(format!("{name} ({}): {e}", file.display())))?;
        let input = session
            .inputs()
            .first()
            .ok_or_else(|| ModelError(format!("{name} has no input")))?
            .name()
            .to_owned();
        Ok(Self {
            name,
            session,
            input,
        })
    }

    /// Runs on one f32 input; every f32 output, by name, copied out.
    fn run(
        &mut self,
        shape: [usize; 4],
        data: &[f32],
    ) -> Result<Vec<(String, Vec<f32>)>, ModelError> {
        let name = self.name;
        let shape: Vec<i64> = shape.iter().map(|&v| v as i64).collect();
        let tensor = TensorRef::from_array_view((shape, data))
            .map_err(|e| ModelError(format!("{name}: {e}")))?;
        let outs = self
            .session
            .run(ort::inputs![self.input.as_str() => tensor])
            .map_err(|e| ModelError(format!("{name}: {e}")))?;
        let mut v = Vec::with_capacity(outs.len());
        for (key, value) in outs.iter() {
            let (_, data) = value
                .try_extract_tensor::<f32>()
                .map_err(|e| ModelError(format!("{name}'s {key}: {e}")))?;
            v.push((key.to_owned(), data.to_vec()));
        }
        Ok(v)
    }
}

fn read_npy(path: &Path) -> Result<Npy, ModelError> {
    let bytes = std::fs::read(path).map_err(|e| ModelError(format!("{}: {e}", path.display())))?;
    npy_f32(&bytes).map_err(|e| ModelError(format!("{}: {e}", path.display())))
}

/// YuNet and facemap_3dmm, loaded.
#[derive(Debug)]
pub struct OrtModels {
    yunet: Net,
    facemap: Net,
    face: Face3dmm,
    /// The inputs, kept between frames.
    small: Vec<f32>,
    crop: Vec<f32>,
}

impl OrtModels {
    pub fn load(files: &ModelFiles) -> Result<Self, ModelError> {
        let face = Face3dmm::from_npy(
            read_npy(&files.mean_face)?,
            read_npy(&files.shape_basis)?,
            read_npy(&files.blend_shape)?,
        )
        .map_err(|e| ModelError(format!("the 3DMM's bases: {e}")))?;
        let env = environment(&files.runtime)?;
        Ok(Self {
            yunet: Net::load(&env, &files.yunet, "YuNet")?,
            facemap: Net::load(&env, &files.facemap, "facemap_3dmm")?,
            face,
            small: Vec::new(),
            crop: Vec::new(),
        })
    }
}

impl FaceModels for OrtModels {
    fn detect(&mut self, frame: &Frame<'_>) -> Result<Vec<Detection>, ModelError> {
        let (w, h) = half_size(frame.width, frame.height);
        half_bgr(frame, &mut self.small);
        let outs = self.yunet.run([1, 3, h, w], &self.small)?;
        let outputs: Vec<Output<'_>> = outs
            .iter()
            .map(|(name, data)| Output { name, data })
            .collect();
        let found = decode(&outputs, w, h).map_err(|e| ModelError(e.to_string()))?;
        // YuNet saw the frame at half size.
        Ok(found
            .into_iter()
            .map(|d| Detection {
                score: d.score,
                face_box: FaceBox {
                    x: 2.0 * d.face_box.x,
                    y: 2.0 * d.face_box.y,
                    width: 2.0 * d.face_box.width,
                    height: 2.0 * d.face_box.height,
                },
            })
            .collect())
    }

    fn landmarks(&mut self, frame: &Frame<'_>, face_box: FaceBox) -> Result<Landmarks, ModelError> {
        let crop = Crop::of(face_box, frame.width, frame.height)
            .ok_or_else(|| ModelError("the face box is outside the frame".into()))?;
        crop_rgb(frame, &crop, SIZE, &mut self.crop);
        let outs = self.facemap.run([1, 3, SIZE, SIZE], &self.crop)?;
        let params = outs
            .iter()
            .find(|(name, _)| name == "parameters_3dmm")
            .or_else(|| outs.first())
            .map(|(_, data)| data)
            .ok_or_else(|| ModelError("facemap_3dmm gave no output".into()))?;
        let points = self
            .face
            .project(params)
            .ok_or_else(|| ModelError("facemap_3dmm's parameters don't make a face".into()))?;
        Ok(points.map(|p| crop.to_frame(p, SIZE)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::PixelFormat;

    #[test]
    fn a_dll_windows_wont_load_says_why_and_what_it_needs() {
        let dir = std::env::temp_dir().join(format!("hootkey-not-a-dll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("onnxruntime.dll");
        std::fs::write(&file, "not a DLL").unwrap();
        // `ort` keeps the first DLL that loads and then never looks at
        // another, so this can't run in one process with the ignored tests.
        let loaded = ort::init_from(&file).map(|_| ());
        std::fs::remove_dir_all(&dir).unwrap();
        let error = loaded.expect_err("an ignored test loaded ONNX Runtime first");
        let ModelError(words) = not_loaded(&error);
        // ERROR_BAD_EXE_FORMAT, whatever language Windows speaks.
        assert!(words.contains("os error 193"), "{words}");
        assert!(words.contains(DOWNLOAD), "{words}");
    }

    /// The real models, from the folder in `HOOTKEY_MODELS`, on a grey
    /// frame: no face. Run with `cargo test -p hootkey-gaze
    /// the_real_models_load_and_find_no_face_in_grey -- --ignored` after
    /// `scripts/fetch-models.ps1`. Name the test: the other ignored one
    /// opens the camera.
    #[test]
    #[ignore = "needs the models: set HOOTKEY_MODELS to their folder"]
    fn the_real_models_load_and_find_no_face_in_grey() {
        let dir = std::env::var_os("HOOTKEY_MODELS").expect("HOOTKEY_MODELS");
        let files = ModelFiles::in_dir(Path::new(&dir));
        let mut m = OrtModels::load(&files).expect("the models load");
        let data = [128u8, 128].repeat(640 * 480);
        let frame = Frame {
            format: PixelFormat::Yuy2,
            width: 640,
            height: 480,
            stride: 1280,
            bottom_up: false,
            data: &data,
        };
        assert_eq!(m.detect(&frame).expect("YuNet runs"), Vec::new());
        let b = FaceBox {
            x: 220.0,
            y: 140.0,
            width: 200.0,
            height: 200.0,
        };
        let points = m.landmarks(&frame, b).expect("the 3DMM runs");
        assert!(points.iter().flatten().all(|v| v.is_finite()));
        // A second load shares the one environment.
        OrtModels::load(&files).expect("loads again");
    }
}
