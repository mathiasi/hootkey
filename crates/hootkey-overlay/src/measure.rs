// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey --measure`: when hints are really on screen (t2), not only
//! handed to the compositor (t1). Spike A's method: the overlay paints the
//! [`MARKER`] with each show, in a colour that alternates between shows,
//! and one Desktop Duplication thread per monitor reports the first frame
//! in which the marker shows a colour it didn't show before. The frame's
//! `LastPresentTime` is when it was put on screen.
//!
//! Only the 4 × 4 marker patch is copied out of each frame, and only when a
//! dirty rect touches it. No pixels are kept or written anywhere.

mod duplication;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hootkey_core::{Monitor, MonitorId, Timestamp};
use windows::Win32::Foundation::RECT;

use crate::OverlayError;
use crate::win::gpu::outputs;
use crate::win::{MARKER, marker_rgb};
use duplication::{Duplication, Frame, Patch, counter};

/// The marker appeared on `monitor` in the colour of shows with this
/// parity, in the frame put on screen `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerSeen {
    pub monitor: MonitorId,
    /// `show % 2` of the show that painted it (see [`crate::Presented::show`]).
    pub parity: u64,
    pub at: Timestamp,
}

/// Per-channel tolerance when matching the marker's colour.
const TOLERANCE: u8 = 8;

/// QPC readings, which `LastPresentTime` is, as [`Timestamp`]s.
#[derive(Clone, Copy)]
struct Clock {
    anchor_count: i64,
    anchor: Timestamp,
    per_second: i64,
}

impl Clock {
    fn new() -> Self {
        let (count, per_second) = counter();
        Self {
            anchor_count: count,
            anchor: Timestamp::now(),
            per_second,
        }
    }

    fn at(&self, count: i64) -> Timestamp {
        Timestamp::from_counter(count, self.anchor_count, self.anchor, self.per_second)
    }
}

/// True if a dirty rect touches the marker, or the frame doesn't say what
/// changed.
fn marker_dirty(frame: &Frame<'_>, rects: &mut Vec<RECT>) -> bool {
    let (mx, my, side) = MARKER;
    frame.dirty_rects(rects).is_none_or(|rects| {
        rects
            .iter()
            .any(|r| r.left < mx + side && r.right > mx && r.top < my + side && r.bottom > my)
    })
}

/// Which show parity's colour the whole marker patch has, if either.
fn parity(patch: &Patch) -> Option<u64> {
    let close = |bgra: &[u8; 4], rgb: [u8; 3]| {
        bgra[2].abs_diff(rgb[0]) <= TOLERANCE
            && bgra[1].abs_diff(rgb[1]) <= TOLERANCE
            && bgra[0].abs_diff(rgb[2]) <= TOLERANCE
    };
    [0, 1].into_iter().find(|&show| {
        let rgb = marker_rgb(show);
        patch.iter().all(|px| close(px, rgb))
    })
}

/// Watches one monitor until `stop` is set.
fn watch(
    monitor: MonitorId,
    (adapter, output): (u32, u32),
    clock: Clock,
    stop: &AtomicBool,
    seen: &Sender<MarkerSeen>,
) {
    let mut dup: Option<Duplication> = None;
    // What the marker patch showed in the last frame that touched it.
    let mut last: Option<u64> = None;
    let mut rects = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let Some(d) = &mut dup else {
            // At start, and after the desktop switched (a lock, UAC):
            // duplication has to be opened again.
            dup = Duplication::open(adapter, output).ok();
            if dup.is_none() {
                thread::sleep(Duration::from_millis(250));
            }
            continue;
        };
        let lost = match d.next_frame(20) {
            Ok(Some(frame)) => {
                if let Some(presented) = frame.presented()
                    && marker_dirty(&frame, &mut rects)
                    && let Some(image) = frame.image()
                {
                    let now = image.patch().as_ref().and_then(parity);
                    if let Some(parity) = now
                        && last != now
                    {
                        let _ = seen.send(MarkerSeen {
                            monitor,
                            parity,
                            at: clock.at(presented),
                        });
                    }
                    last = now;
                }
                false
            }
            Ok(None) => false,
            Err(_) => true,
        };
        if lost {
            dup = None;
        }
    }
}

/// One Desktop Duplication thread per monitor, until dropped.
pub struct MarkerObserver {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for MarkerObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkerObserver")
            .field("monitors", &self.threads.len())
            .finish()
    }
}

impl MarkerObserver {
    /// Starts watching `monitors`; every sighting goes to `seen`.
    pub fn start(monitors: &[Monitor], seen: Sender<MarkerSeen>) -> Result<Self, OverlayError> {
        let outputs = outputs()?;
        let clock = Clock::new();
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for m in monitors {
            let output = outputs
                .iter()
                .find(|o| (o.desktop.left, o.desktop.top) == (m.origin.x as i32, m.origin.y as i32))
                .map(|o| (o.adapter_index, o.output_index))
                .ok_or(OverlayError::UnknownMonitor(m.id))?;
            let (thread_stop, seen, id) = (stop.clone(), seen.clone(), m.id);
            // Open once here, so a monitor that can't be duplicated fails
            // the start rather than going quiet.
            let (ready_tx, ready_rx) = channel();
            let spawned = thread::Builder::new()
                .name(format!("hootkey-measure-{}", id.0))
                .spawn(move || {
                    let _ = ready_tx.send(
                        Duplication::open(output.0, output.1)
                            .map(drop)
                            .map_err(|e| e.to_string()),
                    );
                    watch(id, output, clock, &thread_stop, &seen);
                });
            match spawned {
                Ok(handle) => threads.push(handle),
                Err(e) => {
                    drop(Self { stop, threads });
                    return Err(OverlayError::Os(format!(
                        "spawning the observer for {}: {e}",
                        m.name
                    )));
                }
            }
            match ready_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let observer = Self { stop, threads };
                    drop(observer);
                    return Err(OverlayError::Os(format!(
                        "Desktop Duplication on {}: {e}",
                        m.name
                    )));
                }
                Err(_) => {
                    let observer = Self { stop, threads };
                    drop(observer);
                    return Err(OverlayError::Os(format!(
                        "the observer for {} died",
                        m.name
                    )));
                }
            }
        }
        Ok(Self { stop, threads })
    }
}

impl Drop for MarkerObserver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(rgb: [u8; 3]) -> Patch {
        let [r, g, b] = rgb;
        let mut patch = Patch::default();
        patch.fill([b, g, r, 255]);
        patch
    }

    #[test]
    fn the_patch_tells_even_and_odd_shows_apart() {
        assert_eq!(parity(&patch(marker_rgb(4))), Some(0));
        assert_eq!(parity(&patch(marker_rgb(7))), Some(1));
        assert_eq!(parity(&patch([0, 0, 0])), None);
    }

    #[test]
    fn one_other_pixel_spoils_the_patch() {
        let mut p = patch(marker_rgb(0));
        p[5] = [0, 0, 0, 255];
        assert_eq!(parity(&p), None);
        // Nearly the right colour still counts.
        p[5] = [250, 4, 251, 255];
        assert_eq!(parity(&p), Some(0));
    }
}
