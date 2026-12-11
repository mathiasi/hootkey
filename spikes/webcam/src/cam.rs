// SPDX-License-Identifier: GPL-3.0-or-later
//! What the three backends share: how a camera is asked for, opened, read
//! and closed, and what they report. A frame is lent to a callback for the
//! length of one read and released right after: nothing is kept.

use std::sync::mpsc::Sender;

use serde::Serialize;

use crate::convert::Frame;
use crate::cycles::{ms_between, now_us};
use crate::{mf, nok, winrt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    Nokhwa,
    Mf,
    WinrtExclusive,
    WinrtShared,
}

impl Backend {
    pub const ALL: [Backend; 4] = [
        Backend::Nokhwa,
        Backend::Mf,
        Backend::WinrtExclusive,
        Backend::WinrtShared,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            Backend::Nokhwa => "nokhwa",
            Backend::Mf => "mf",
            Backend::WinrtExclusive => "winrt-exclusive",
            Backend::WinrtShared => "winrt-shared",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub backend: Backend,
    /// A case-insensitive part of the camera's name.
    pub device: String,
    pub width: u32,
    pub height: u32,
    /// The frame rate to ask the camera for.
    pub fps: u32,
}

/// The format the camera was set to, as the backend saw it.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Format {
    pub subtype: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    /// Whether the backend set it (false: shared mode took what was there).
    pub set: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct CamError {
    pub step: String,
    /// The HRESULT in hex, a status name, or the crate's word for it.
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
}

/// Maps a `windows` error at `step`.
pub fn werr(step: &'static str) -> impl Fn(windows::core::Error) -> CamError {
    move |e| CamError::new(step, format!("0x{:08X}", e.code().0 as u32), e.message())
}

/// Something a backend noticed outside a read: a stream-state or
/// exclusive-control change, a failure event, a format change.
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

/// Milestones of one open, in ms since it started.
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
    /// A timeout, a stream tick, or a sample without data.
    Nothing,
}

pub trait Cam {
    fn format(&self) -> Format;
    /// Waits up to about a second for one frame and lends it to `f`.
    fn read(&mut self, f: &mut dyn FnMut(&Frame)) -> Result<Read, CamError>;
    /// Releases the camera; the marks are its steps.
    fn close(self: Box<Self>, marks: &mut Marks) -> Result<(), CamError>;
}

/// The thread's COM apartment for `backend`: nokhwa initialises an STA
/// itself and fails on an MTA thread; the others use the MTA.
pub fn init_thread(backend: Backend) {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx,
    };
    let mode = match backend {
        Backend::Nokhwa => COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        _ => COINIT_MULTITHREADED,
    };
    // SAFETY: once per thread, before any COM call on it.
    let _ = unsafe { CoInitializeEx(None, mode) };
}

pub fn open(
    cfg: &Config,
    notes: Sender<Note>,
    marks: &mut Marks,
) -> Result<Box<dyn Cam>, CamError> {
    Ok(match cfg.backend {
        Backend::Nokhwa => Box::new(nok::Nok::open(cfg, marks)?),
        Backend::Mf => Box::new(mf::Mf::open(cfg, notes, marks)?),
        Backend::WinrtExclusive | Backend::WinrtShared => {
            Box::new(winrt::WinRt::open(cfg, notes, marks)?)
        }
    })
}
