// SPDX-License-Identifier: GPL-3.0-or-later
//! What one run saw, as its log stores it: monitors, visible windows and
//! their control elements. Executable names, window classes, rectangles,
//! control types, counts and times; never titles, names or text.

use hootkey_a11y::clickable::RawElement;
use hootkey_a11y::geom::ScreenRect;
use serde::{Deserialize, Serialize};

/// The log format's version, so `report` can refuse an older one.
pub const VERSION: u32 = 1;

/// A rectangle as `[left, top, right, bottom]` in global physical pixels.
pub type R = [i32; 4];

pub fn rect(r: R) -> ScreenRect {
    ScreenRect::new(r[0], r[1], r[2], r[3])
}

pub fn arr(r: &ScreenRect) -> R {
    [r.left, r.top, r.right, r.bottom]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub version: u32,
    /// What the user called the arrangement, e.g. `fusion-left`.
    pub label: String,
    pub unix_time: u64,
    /// UIA's transaction timeout for the walks (Hootkey's is 2 s).
    pub timeout_ms: u64,
    /// Left to right.
    pub monitors: Vec<MonitorInfo>,
    /// Every window that showed on a monitor, topmost first.
    pub windows: Vec<WindowWalk>,
    /// The list of windows after the walks wasn't the one before: a window
    /// opened, closed, moved or changed size meanwhile.
    pub changed_during: bool,
    /// All walks together.
    pub walks_ms: f64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub rect: R,
    pub dpi: u32,
    pub primary: bool,
}

impl MonitorInfo {
    pub fn scale(&self) -> f64 {
        f64::from(self.dpi.max(1)) / 96.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// UIA's timeout ran out.
    Timeout,
    Failed,
    /// `IsHungAppWindow`: not walked.
    Hung,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowWalk {
    pub exe: String,
    pub class: String,
    /// DWM's frame bounds.
    pub rect: R,
    /// The foreground window when the run started.
    #[serde(default)]
    pub foreground: bool,
    /// The last walk's outcome.
    pub outcome: Outcome,
    /// Each walk's time in ms and element count, in order.
    pub walks: Vec<(f64, usize)>,
    /// From the last walk that worked, as Hootkey keeps the newest good
    /// snapshot. Empty if none did.
    pub elements: Vec<El>,
}

/// One control element: `left, top, right, bottom, control type, flags`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct El(pub i32, pub i32, pub i32, pub i32, pub i32, pub u8);

impl El {
    pub const ENABLED: u8 = 1;
    pub const PATTERN: u8 = 2;

    pub fn from_raw(e: &RawElement) -> Self {
        let b = e.bounds;
        let flags = if e.enabled { Self::ENABLED } else { 0 }
            | if e.has_pattern { Self::PATTERN } else { 0 };
        Self(b.left, b.top, b.right, b.bottom, e.control_type, flags)
    }

    pub fn raw(&self) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(self.0, self.1, self.2, self.3),
            control_type: self.4,
            enabled: self.5 & Self::ENABLED != 0,
            has_pattern: self.5 & Self::PATTERN != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_element_survives_the_log() {
        let raw = RawElement {
            bounds: ScreenRect::new(-10, 5, 30, 25),
            control_type: 50000,
            enabled: true,
            has_pattern: false,
        };
        let json = serde_json::to_string(&El::from_raw(&raw)).unwrap();
        assert_eq!(json, "[-10,5,30,25,50000,1]");
        let back: El = serde_json::from_str(&json).unwrap();
        assert_eq!(back.raw(), raw);
    }
}
