// SPDX-License-Identifier: GPL-3.0-or-later
//! Where Hootkey keeps its files. Logs are never sent anywhere.
//!
//! | OS | Config | Logs |
//! | --- | --- | --- |
//! | Windows | `%APPDATA%\Hootkey\config.toml` | `%LOCALAPPDATA%\Hootkey\logs\` |
//! | macOS | `~/Library/Application Support/Hootkey/config.toml` | `~/Library/Logs/Hootkey/` |
//! | others | XDG's config folder | XDG's data folder, for `hootkey report` |
//!
//! On Windows and the Mac the camera's calibration is `gaze.json`, beside
//! the config.
//!
//! The `directories` crate would do this, but it pulls in `option-ext`,
//! which is MPL-2.0, and `deny.toml` allows only permissive licences.

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub logs: PathBuf,
}

impl Paths {
    pub fn new() -> Option<Self> {
        let (app, logs) = folders()?;
        Some(Self {
            config: app.join("config.toml"),
            logs,
        })
    }

    /// A line for each invoke. `jsonl` keeps an older file beside it, as
    /// beside `exits`.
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

    /// The camera's calibration (M4), beside the config file: numbers
    /// only, the head's angles and position at each dot, and no images.
    #[cfg(any(windows, target_os = "macos", test))]
    pub fn gaze(&self) -> PathBuf {
        self.config.with_file_name("gaze.json")
    }

    /// There once Hootkey has asked for Screen Recording on the Mac, so that
    /// it asks only once. Beside the config file.
    #[cfg(any(target_os = "macos", test))]
    pub fn recording_asked(&self) -> PathBuf {
        self.config.with_file_name("screen-recording-asked")
    }

    /// Locked while a Hootkey runs, and holds its process ID. Beside the
    /// config file. Only Unix uses it; Windows has a named mutex.
    #[cfg(any(unix, test))]
    pub fn instance(&self) -> PathBuf {
        self.config.with_file_name("hootkey.pid")
    }

    /// The folder of the Caps Lock remap's files, the config's (D-072):
    /// each run's saved file, the remap's lock and its owner record.
    #[cfg(target_os = "macos")]
    pub fn caps_lock_dir(&self) -> PathBuf {
        self.config
            .parent()
            .map_or_else(PathBuf::new, std::path::Path::to_path_buf)
    }

    /// Where this run's Caps Lock remap saves the original mapping until
    /// it's put back ([`hootkey_input::machid::run_file`]).
    #[cfg(target_os = "macos")]
    pub fn caps_lock_remap(&self) -> PathBuf {
        hootkey_input::machid::run_file(&self.caps_lock_dir())
    }
}

/// Hootkey's own folder for the config, and the log folder.
#[cfg(windows)]
fn folders() -> Option<(PathBuf, PathBuf)> {
    use known_folders::{KnownFolder, get_known_folder_path};

    Some((
        get_known_folder_path(KnownFolder::RoamingAppData)?.join("Hootkey"),
        get_known_folder_path(KnownFolder::LocalAppData)?
            .join("Hootkey")
            .join("logs"),
    ))
}

#[cfg(target_os = "macos")]
fn folders() -> Option<(PathBuf, PathBuf)> {
    Some(mac_folders(&std::env::home_dir()?))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn folders() -> Option<(PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(xdg_folders(&home, |var| std::env::var_os(var)))
}

/// macOS's folders for an app's support files and its logs.
#[cfg(any(target_os = "macos", test))]
fn mac_folders(home: &std::path::Path) -> (PathBuf, PathBuf) {
    let library = home.join("Library");
    (
        library.join("Application Support").join("Hootkey"),
        library.join("Logs").join("Hootkey"),
    )
}

/// XDG's config and data folders. A variable that isn't an absolute path
/// is ignored, as the XDG spec says.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
fn xdg_folders(
    home: &std::path::Path,
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> (PathBuf, PathBuf) {
    let xdg = |name: &str, fallback: &str| {
        var(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(fallback))
    };
    (
        xdg("XDG_CONFIG_HOME", ".config").join("Hootkey"),
        xdg("XDG_DATA_HOME", ".local/share")
            .join("Hootkey")
            .join("logs"),
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn mac_folders_are_in_the_library() {
        let (app, logs) = mac_folders(Path::new("/Users/someone"));
        assert_eq!(
            app,
            Path::new("/Users/someone/Library/Application Support/Hootkey")
        );
        assert_eq!(logs, Path::new("/Users/someone/Library/Logs/Hootkey"));
    }

    #[test]
    fn the_instance_file_is_beside_the_config() {
        let (app, logs) = mac_folders(Path::new("/Users/someone"));
        let paths = Paths {
            config: app.join("config.toml"),
            logs,
        };
        assert_eq!(
            paths.instance(),
            Path::new("/Users/someone/Library/Application Support/Hootkey/hootkey.pid")
        );
        assert_eq!(
            paths.exits(),
            Path::new("/Users/someone/Library/Logs/Hootkey/exits.jsonl")
        );
        assert_eq!(
            paths.recording_asked(),
            Path::new("/Users/someone/Library/Application Support/Hootkey/screen-recording-asked")
        );
        assert_eq!(
            paths.gaze(),
            Path::new("/Users/someone/Library/Application Support/Hootkey/gaze.json")
        );
    }

    #[test]
    fn xdg_folders_fall_back_to_the_home_folder() {
        let (app, logs) = xdg_folders(Path::new("/home/someone"), |_| None);
        assert_eq!(app, Path::new("/home/someone/.config/Hootkey"));
        assert_eq!(logs, Path::new("/home/someone/.local/share/Hootkey/logs"));
    }

    /// `/etc/cfg` isn't absolute on Windows, which has drive letters.
    #[cfg(unix)]
    #[test]
    fn xdg_folders_take_absolute_variables_only() {
        let var = |name: &str| match name {
            "XDG_CONFIG_HOME" => Some("/etc/cfg".into()),
            "XDG_DATA_HOME" => Some("relative/data".into()),
            _ => None,
        };
        let (app, logs) = xdg_folders(Path::new("/home/someone"), var);
        assert_eq!(app, Path::new("/etc/cfg/Hootkey"));
        assert_eq!(logs, Path::new("/home/someone/.local/share/Hootkey/logs"));
    }
}
