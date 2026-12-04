// SPDX-License-Identifier: GPL-3.0-or-later
//! Chrome instances of the spike's own, each on a throwaway profile and
//! showing one of our pages in an app window, as Part A's driver opens
//! its Chrome. Nothing is typed into them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::sck::R;
use crate::util::{now_ns, sleep_ms};
use crate::windows::windows;

pub struct Chrome {
    pub pid: i32,
    profile: PathBuf,
}

fn chrome_pids() -> HashSet<i32> {
    windows()
        .iter()
        .filter(|w| w.owner == "Google Chrome")
        .map(|w| w.pid)
        .collect()
}

impl Chrome {
    /// `url` in an app window at `frame`, global points; full screen if
    /// `full`. Waits up to 20 s for its window.
    pub fn start(work: &Path, name: &str, url: &str, frame: R, full: bool) -> Result<Self, String> {
        let profile = work.join(format!("chrome-{name}"));
        let _ = fs::remove_dir_all(&profile);
        fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
        let before = chrome_pids();
        let mut cmd = Command::new("/usr/bin/open");
        cmd.args(["-na", "Google Chrome", "--args"])
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-extensions",
                "--disable-sync",
                "--disable-features=Translate",
                "--lang=en-US",
                "--autoplay-policy=no-user-gesture-required",
                "--allow-file-access-from-files",
                "--hide-scrollbars",
            ])
            // Whole numbers: Chrome ignores a position it can't parse.
            .arg(format!(
                "--window-position={},{}",
                frame.x.round(),
                frame.y.round()
            ))
            .arg(format!(
                "--window-size={},{}",
                frame.w.round(),
                frame.h.round()
            ));
        if full {
            cmd.arg("--start-fullscreen");
        }
        cmd.arg(format!("--app={url}"));
        cmd.status().map_err(|e| e.to_string())?;
        let t0 = now_ns();
        while now_ns() - t0 < 20_000_000_000 {
            let found = windows().into_iter().find(|w| {
                w.layer == 0
                    && w.owner == "Google Chrome"
                    && !before.contains(&w.pid)
                    && w.frame.w >= 300.0
                    && w.frame.h >= 200.0
            });
            if let Some(w) = found {
                return Ok(Self {
                    pid: w.pid,
                    profile,
                });
            }
            sleep_ms(200);
        }
        Err(format!("Chrome opened no window for {name}"))
    }

    /// Its window's frame now, global points.
    pub fn frame(&self) -> Option<R> {
        windows()
            .into_iter()
            .find(|w| w.pid == self.pid && w.layer == 0 && w.frame.w >= 300.0)
            .map(|w| w.frame)
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // SAFETY: a plain signal to our own instance.
        unsafe { libc::kill(self.pid, libc::SIGTERM) };
        sleep_ms(1500);
        let _ = fs::remove_dir_all(&self.profile);
    }
}

/// A file URL with a query.
pub fn page_url(file: &Path, query: &str) -> String {
    format!("file://{}?{query}", file.display())
}
