// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike M's camera types (spikes/webcam/src/cam.rs), cut down to the one
//! reader D-063 picked: Media Foundation, exclusive. A frame is lent to a
//! callback for the length of one read and released right after.

use std::sync::mpsc::Sender;

use serde::Serialize;

use crate::convert::Frame;
use crate::cycles::{ms_between, now_us};

#[derive(Clone, Debug)]
pub struct Config {
    /// A case-insensitive part of the camera's name.
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Format {
    pub subtype: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub set: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct CamError {
    pub step: String,
    pub code: String,
    pub msg: String,
}

impl CamError {
    pub fn new(step: &str, code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self {
            step: step.into(),
            code: code.into(),
            msg: msg.into(),
        }
    }

    /// After these, the reader may not be used again: Media Foundation's
    /// error flag, the end of the stream, or a new format the fixed
    /// 640×480 pipeline can't take.
    pub fn terminal(&self) -> bool {
        matches!(
            self.code.as_str(),
            "flag-error" | "end-of-stream" | "type-changed"
        )
    }
}

impl std::fmt::Display for CamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.step, self.code, self.msg)
    }
}

pub fn werr(step: &'static str) -> impl Fn(windows::core::Error) -> CamError {
    move |e| CamError::new(step, format!("0x{:08X}", e.code().0 as u32), e.message())
}

#[derive(Serialize, Clone, Debug)]
pub struct Note {
    pub at_us: i64,
    pub what: String,
}

pub fn note(tx: &Sender<Note>, what: impl Into<String>) {
    let _ = tx.send(Note {
        at_us: now_us(),
        what: what.into(),
    });
}

pub struct Marks {
    pub t0: i64,
    pub steps: Vec<(String, f64)>,
}

impl Marks {
    pub fn start() -> Self {
        Self {
            t0: now_us(),
            steps: Vec::new(),
        }
    }

    pub fn mark(&mut self, name: &str) {
        self.steps
            .push((name.into(), ms_between(self.t0, now_us())));
    }
}

pub enum Read {
    Frame,
    Nothing,
}

pub trait Cam {
    fn format(&self) -> Format;
    fn read(&mut self, f: &mut dyn FnMut(&Frame)) -> Result<Read, CamError>;
    fn close(self: Box<Self>, marks: &mut Marks) -> Result<(), CamError>;
}

/// Media Foundation runs on the MTA.
pub fn init_thread() {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    // SAFETY: once per thread, before any COM call on it.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
}
