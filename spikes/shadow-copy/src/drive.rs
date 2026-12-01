// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike B's scrolling scenario: its page (`spikes/capture-dirty-rects/
//! scenarios/scenario.html#scrolling`) in Edge, app mode, a throwaway profile,
//! over 80% × 85% of one monitor. The page scrolls itself at 600 px/s.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, HWND_TOP, IsWindowVisible, PostMessageW, SWP_SHOWWINDOW,
    SetWindowPos, WM_CLOSE,
};
use windows::core::BOOL;

use crate::gpu::OutputInfo;

const EDGE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
const TITLE: &str = "hootkey-scenario-scrolling";

pub struct Scrolling {
    child: Child,
    hwnd: HWND,
}

impl Scrolling {
    pub fn start(target: &OutputInfo, page: &Path) -> Result<Self, String> {
        let (w, h) = (target.w as i32 * 4 / 5, target.h as i32 * 85 / 100);
        let (x, y) = (
            target.x + (target.w as i32 - w) / 2,
            target.y + (target.h as i32 - h) / 2,
        );
        let page = std::path::absolute(page).map_err(|e| format!("{}: {e}", page.display()))?;
        if !page.exists() {
            return Err(format!("scenario page not found: {}", page.display()));
        }
        let url = format!(
            "file:///{}#scrolling",
            page.display().to_string().replace('\\', "/")
        );
        let profile: PathBuf = std::env::temp_dir().join("hootkey-scenario-edge");
        let child = Command::new(EDGE)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                "--disable-background-networking",
                "--disable-component-update",
            ])
            .arg(format!("--app={url}"))
            .arg(format!("--window-position={x},{y}"))
            .arg(format!("--window-size={w},{h}"))
            .spawn()
            .map_err(|e| format!("starting Edge: {e}"))?;
        let hwnd =
            find_window(Duration::from_secs(20)).ok_or("the scenario window never appeared")?;
        // Chromium places windows in DIPs; set the physical rect ourselves.
        // SAFETY: a live top-level window.
        unsafe { SetWindowPos(hwnd, Some(HWND_TOP), x, y, w, h, SWP_SHOWWINDOW) }
            .map_err(|e| format!("placing the scenario window: {e}"))?;
        thread::sleep(Duration::from_secs(3));
        Ok(Self { child, hwnd })
    }

    pub fn stop(mut self) {
        // SAFETY: posting to a window we found; harmless if it is gone.
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
    }
}

struct Search {
    title: Vec<u16>,
    found: Option<HWND>,
}

/// Matches our own page's title only; other windows' titles are read to
/// compare and never kept.
unsafe extern "system" fn match_title(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Search passed to EnumWindows, alive for the call.
    let search = unsafe { &mut *(lparam.0 as *mut Search) };
    let mut buf = [0u16; 64];
    // SAFETY: a window from EnumWindows and a valid buffer.
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    // SAFETY: plain query.
    if buf[..len] == search.title[..] && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        search.found = Some(hwnd);
        return BOOL(0);
    }
    BOOL(1)
}

fn find_window(timeout: Duration) -> Option<HWND> {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        let mut search = Search {
            title: TITLE.encode_utf16().collect(),
            found: None,
        };
        // SAFETY: the callback only touches `search`, which outlives the call.
        let _ = unsafe { EnumWindows(Some(match_title), LPARAM(&raw mut search as isize)) };
        if search.found.is_some() {
            return search.found;
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}
