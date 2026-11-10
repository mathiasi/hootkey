// SPDX-License-Identifier: GPL-3.0-or-later
//! One JSON object per line. Rect geometry and timings only, never pixels.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutputInfo {
    /// `\\.\DISPLAYn`
    pub name: String,
    pub adapter: String,
    /// Desktop coordinates, physical pixels.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Record {
    Start {
        label: String,
        seconds: u64,
        outputs: Vec<OutputInfo>,
    },
    /// What drove the run. `rect` is the scenario window's desktop rect
    /// (physical px, left/top/right/bottom) when it stays in one place.
    Scenario {
        name: String,
        out: Option<String>,
        rect: Option<[i32; 4]>,
    },
    Frame {
        /// Nanoseconds since the run started, from QPC.
        t_ns: u64,
        out: String,
        /// QPC ticks; 0 on pointer-only updates.
        present_qpc: i64,
        accumulated: u32,
        pointer_only: bool,
        /// [src_x, src_y, left, top, right, bottom]
        moves: Vec<[i32; 6]>,
        /// [left, top, right, bottom]
        dirty: Vec<[i32; 4]>,
        dirty_px: u64,
        /// Acquire returned → frame released, microseconds (includes any readback).
        handle_us: u32,
        /// `--readback`: copy the dirty rects to the CPU and read them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readback_us: Option<u32>,
        /// `--readback`, every 10th frame: copy and read the whole frame.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_readback_us: Option<u32>,
    },
    /// Capture thread CPU time (kernel + user) since its start.
    Cpu {
        t_ns: u64,
        out: String,
        cpu_ms: f64,
    },
    Event {
        t_ns: u64,
        out: String,
        what: String,
    },
    End {
        t_ns: u64,
    },
}
