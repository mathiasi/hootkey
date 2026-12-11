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

    /// After any error from the read itself, the reader isn't used again: a
    /// failed ReadSample (a camera unplugged, say), Media Foundation's error
    /// flag, the end of the stream, or a new format the fixed 640×480
    /// pipeline can't take. Only the buffer's own steps may be retried.
    pub fn terminal(&self) -> bool {
        self.step == "read"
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

/// COM on this thread, for as long as it lives; dropping it uninitialises.
/// Keep it until every camera object is released.
pub struct Com(std::marker::PhantomData<*const ()>);

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: pairs the successful CoInitializeEx on this same thread
        // (the guard isn't Send).
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
}

/// Media Foundation runs on the MTA. S_OK and S_FALSE both need a matching
/// uninitialise, which the guard does; any other result is an error.
pub fn init_thread() -> Result<Com, CamError> {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    // SAFETY: once per thread, before any COM call on it.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_ok() {
        Ok(Com(std::marker::PhantomData))
    } else {
        Err(CamError::new(
            "com",
            format!("0x{:08X}", hr.0 as u32),
            hr.message(),
        ))
    }
}
