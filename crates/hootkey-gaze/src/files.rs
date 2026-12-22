// SPDX-License-Identifier: GPL-3.0-or-later
//! Where gaze finds ONNX Runtime and the face models at run time (D-068).
//! The release zip has them in `models`. `scripts/fetch-models.ps1` fetches
//! them, checked against their SHA-256 sums (docs/MODELS.md), for the zip and
//! for a build from source; `cargo build` never does.
//!
//! The folders are fixed: `models` beside `hootkey.exe`, then
//! `%LOCALAPPDATA%\Hootkey\models`. No folder above the program's is
//! searched: the runtime is a DLL that Hootkey loads and runs, and a folder
//! such as `C:\models` can be made by any user of the machine.

#![forbid(unsafe_code)]

use std::fmt;
use std::path::{Path, PathBuf};

/// The files in a models folder, as the fetch script places them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFiles {
    pub dir: PathBuf,
    /// ONNX Runtime 1.31.1's DLL.
    pub runtime: PathBuf,
    /// YuNet, 2026may.
    pub yunet: PathBuf,
    /// facemap_3dmm's graph; its weights are in the `.data` beside it.
    pub facemap: PathBuf,
    pub facemap_data: PathBuf,
    /// The 3DMM's mean face and bases.
    pub mean_face: PathBuf,
    pub shape_basis: PathBuf,
    pub blend_shape: PathBuf,
}

impl ModelFiles {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            runtime: dir.join("onnxruntime").join("onnxruntime.dll"),
            yunet: dir.join("face_detection_yunet_2026may.onnx"),
            facemap: dir.join("facemap_3dmm.onnx"),
            facemap_data: dir.join("facemap_3dmm.data"),
            mean_face: dir.join("meanFace.npy"),
            shape_basis: dir.join("shapeBasis.npy"),
            blend_shape: dir.join("blendShape.npy"),
        }
    }

    fn all(&self) -> [&Path; 7] {
        [
            &self.runtime,
            &self.yunet,
            &self.facemap,
            &self.facemap_data,
            &self.mean_face,
            &self.shape_basis,
            &self.blend_shape,
        ]
    }

    /// The files that aren't there, by `is_file`.
    pub fn missing(&self, is_file: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        self.all()
            .into_iter()
            .filter(|p| !is_file(p))
            .map(Path::to_path_buf)
            .collect()
    }

    /// The first of `dirs` that holds every file.
    pub fn find(dirs: &[PathBuf], is_file: impl Fn(&Path) -> bool) -> Result<Self, NotFound> {
        dirs.iter()
            .map(|d| Self::in_dir(d))
            .find(|f| f.missing(&is_file).is_empty())
            .ok_or_else(|| NotFound {
                searched: dirs.to_vec(),
            })
    }
}

/// No folder held every file. Its words say first what to do with the
/// release zip, since the tray's tooltip has room for little more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotFound {
    pub searched: Vec<PathBuf>,
}

impl fmt::Display for NotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the models folder is missing or incomplete. Unzip Hootkey's whole \
             zip again, with models beside hootkey.exe. If you built Hootkey \
             yourself, run scripts/fetch-models.ps1 with -Dest set to one of \
             the folders it looks in: "
        )?;
        for (i, d) in self.searched.iter().enumerate() {
            write!(f, "{}{}", if i > 0 { ", " } else { "" }, d.display())?;
        }
        Ok(())
    }
}

impl std::error::Error for NotFound {}

/// The folders searched, in order: `models` beside the program, then
/// `Hootkey\models` in the local app-data folder.
pub fn search_dirs(exe: Option<&Path>, local_app_data: Option<&Path>) -> Vec<PathBuf> {
    let beside = exe.and_then(Path::parent).map(|d| d.join("models"));
    let local = local_app_data.map(|d| d.join("Hootkey").join("models"));
    beside.into_iter().chain(local).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_are_beside_the_program_then_local_app_data() {
        let dirs = search_dirs(
            Some(Path::new("/apps/hootkey/hootkey.exe")),
            Some(Path::new("/users/me/local")),
        );
        assert_eq!(
            dirs,
            [
                PathBuf::from("/apps/hootkey/models"),
                PathBuf::from("/users/me/local/Hootkey/models")
            ]
        );
        assert_eq!(search_dirs(None, None), Vec::<PathBuf>::new());
    }

    #[test]
    fn the_first_folder_with_every_file_wins() {
        let a = PathBuf::from("/a/models");
        let b = PathBuf::from("/b/models");
        // /a lacks the 3DMM's weights; /b has everything.
        let in_b = ModelFiles::in_dir(&b);
        let is_file = |p: &Path| {
            p.starts_with(&b) || (p.starts_with(&a) && !p.ends_with("facemap_3dmm.data"))
        };
        let found = ModelFiles::find(&[a.clone(), b.clone()], is_file).unwrap();
        assert_eq!(found, in_b);
        assert_eq!(
            ModelFiles::in_dir(&a).missing(is_file),
            [a.join("facemap_3dmm.data")]
        );
        assert_eq!(in_b.runtime, b.join("onnxruntime").join("onnxruntime.dll"));
        let none = ModelFiles::find(std::slice::from_ref(&a), |_| false).unwrap_err();
        assert_eq!(none.searched, std::slice::from_ref(&a));
        let words = none.to_string();
        assert!(words.starts_with("the models folder is missing or incomplete. Unzip"));
        assert!(words.contains("fetch-models.ps1"));
        assert!(words.ends_with(&a.display().to_string()));
    }
}
