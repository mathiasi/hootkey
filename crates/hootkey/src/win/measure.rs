// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey --measure`: when hints are really on screen (t2), not only
//! handed to the compositor (t1). Spike A's method: the overlay paints its
//! marker with each show, in a colour that alternates between shows, and
//! each monitor's capture thread reports the first frame in which the
//! marker shows a colour it didn't show before. The frame's
//! `LastPresentTime` is when it was put on screen.
//!
//! The frames are capture's (D-034), and so is the marker's patch: it is
//! read from the shadow on the capture thread, right after the frame that
//! touched it, so the shadow then holds that frame's image. This replaces
//! D-020's duplication of its own. Only the 4 × 4 patch is read, and no
//! pixels are kept or written anywhere.

use std::sync::mpsc::Sender;

use hootkey_capture::win::WinCapture;
use hootkey_capture::{CaptureError, CaptureThread, PixelBuffer, ScreenCapture, WAIT};
use hootkey_core::{MonitorId, Rect, Timestamp};
use hootkey_overlay::win::{MARKER, marker_parity};

/// The marker appeared on `monitor` in the colour of shows with this
/// parity, in the frame put on screen `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerSeen {
    pub monitor: MonitorId,
    /// `show % 2` of the show that painted it (see [`hootkey_overlay::Presented::show`]).
    pub parity: u64,
    pub at: Timestamp,
}

fn marker() -> Rect {
    let (x, y, side) = MARKER;
    Rect::new(x, y, side.unsigned_abs(), side.unsigned_abs())
}

/// One capture thread per monitor, until dropped.
pub struct MarkerObserver {
    threads: Vec<CaptureThread>,
}

impl std::fmt::Debug for MarkerObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkerObserver")
            .field("monitors", &self.threads.len())
            .finish()
    }
}

impl MarkerObserver {
    /// Watches every monitor of `capture`; each sighting goes to `seen`.
    pub fn start(capture: &WinCapture, seen: &Sender<MarkerSeen>) -> Result<Self, CaptureError> {
        let mut threads = Vec::new();
        for m in capture.monitors()? {
            let stream = capture.open(m.id)?;
            let mut reader = stream.reader()?;
            let seen = seen.clone();
            let (patch, mut buf) = (marker(), PixelBuffer::default());
            // What the patch showed in the last frame that touched it.
            let mut last: Option<u64> = None;
            let thread = CaptureThread::spawn(stream, WAIT, move |frame| {
                if !frame.dirty.iter().any(|r| r.intersection(&patch).is_some()) {
                    return;
                }
                let Ok(at) = reader.read(&[patch], &mut buf) else {
                    return;
                };
                let now = buf.get(0).and_then(|p| marker_parity(p.bgra));
                if let Some(parity) = now
                    && last != now
                {
                    let _ = seen.send(MarkerSeen {
                        monitor: frame.monitor,
                        parity,
                        at,
                    });
                }
                last = now;
            })
            .map_err(|e| CaptureError::Os(format!("the capture thread for {}: {e}", m.name)))?;
            threads.push(thread);
        }
        Ok(Self { threads })
    }
}

impl Drop for MarkerObserver {
    fn drop(&mut self) {
        // All at once, then each waits out its own wait as it drops.
        for t in &self.threads {
            t.stop();
        }
    }
}
