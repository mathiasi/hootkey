// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey --measure`: when hints are really on screen (t2), not only
//! handed to the compositor (t1). Spike A's method: the overlay paints its
//! marker with each show, in a colour that alternates between shows, and
//! each monitor's capture thread reports the first frame in which the
//! marker shows a colour it didn't show before. The frame's
//! `LastPresentTime` is when it was put on screen.
//!
//! The frames are capture's (D-034), from the same capture threads as
//! vision's loop: the marker's watch is a [`Tap`] on each. The patch is read
//! from the shadow on the capture thread, right after the frame that
//! touched it, so the shadow then holds that frame's image. This replaces
//! D-020's duplication of its own. Only the 4 × 4 patch is read, and no
//! pixels are kept or written anywhere.

use std::sync::mpsc::Sender;

use hootkey_capture::{CaptureError, MonitorStream, PixelBuffer};
use hootkey_core::Rect;
use hootkey_core::space::Image;
use hootkey_engine::vision::Tap;
use hootkey_overlay::win::{MARKER, marker_parity};

use crate::invokes::MarkerSeen;

/// Where the overlay paints it: a monitor's own pixels, as its images' are
/// on Windows.
fn marker() -> Rect<Image> {
    let (x, y, side) = MARKER;
    Rect::at(x, y, side.unsigned_abs(), side.unsigned_abs())
}

/// Watches `stream`'s frames for the marker, on its capture thread; each
/// sighting goes to `seen`.
pub fn marker_tap(
    stream: &dyn MonitorStream,
    seen: &Sender<MarkerSeen>,
) -> Result<Tap, CaptureError> {
    let mut reader = stream.reader()?;
    let seen = seen.clone();
    let (patch, mut buf) = (marker(), PixelBuffer::default());
    // What the patch showed in the last frame that touched it.
    let mut last: Option<u64> = None;
    Ok(Box::new(move |frame| {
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
    }))
}
