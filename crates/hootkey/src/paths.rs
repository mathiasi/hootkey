// SPDX-License-Identifier: GPL-3.0-or-later
//! Where Hootkey keeps its files: `%APPDATA%\Hootkey\config.toml` and
//! `%LOCALAPPDATA%\Hootkey\logs\` on Windows. Logs are never sent anywhere.
//!
//! The `directories` crate would do this, but it pulls in `option-ext`,
//! which is MPL-2.0, and `deny.toml` allows only permissive licences.

#![allow(unsafe_code, reason = "SHGetKnownFolderPath")]

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub logs: PathBuf,
}

impl Paths {
    pub fn new() -> Option<Self> {
        let (config_dir, data_dir) = base_dirs()?;
        Some(Self {
            config: config_dir.join("Hootkey").join("config.toml"),
            logs: data_dir.join("Hootkey").join("logs"),
        })
    }

    pub fn invokes(&self) -> PathBuf {
        self.logs.join("invokes.jsonl")
    }

    /// When this run started, was last alive, and how it ended.
    pub fn run(&self) -> PathBuf {
        self.logs.join("run.json")
    }

    /// Panics, and the main thread getting stuck.
    pub fn exits(&self) -> PathBuf {
        self.logs.join("exits.jsonl")
    }
}

/// The roaming app-data and local app-data folders.
#[cfg(windows)]
fn base_dirs() -> Option<(PathBuf, PathBuf)> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    use windows::core::GUID;

    fn known(id: &GUID) -> Option<PathBuf> {
        // SAFETY: the shell allocates the string, and it is freed here
        // after it has been copied.
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let path = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0.cast()));
            path
        }
    }
    Some((
        known(&FOLDERID_RoamingAppData)?,
        known(&FOLDERID_LocalAppData)?,
    ))
}

/// XDG's config and data folders, for `hootkey report` elsewhere.
#[cfg(not(windows))]
fn base_dirs() -> Option<(PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let xdg = |var: &str, fallback: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(fallback))
    };
    Some((
        xdg("XDG_CONFIG_HOME", ".config"),
        xdg("XDG_DATA_HOME", ".local/share"),
    ))
}
