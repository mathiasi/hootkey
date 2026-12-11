// SPDX-License-Identifier: GPL-3.0-or-later
//! The estimate's slot (M4, "How it works", 2): the gaze thread writes the
//! newest estimate, and the hotkey's read takes no lock. A sequence lock
//! over atomics: the one writer makes the count odd, writes, and makes it
//! even again; a reader that saw an odd count, or a count that changed
//! while it read, reads again. Writes come 5 times a second and take
//! nanoseconds, so a read almost never retries; one that keeps meeting a
//! write, as when the writer is preempted halfway, gives up and gets None,
//! so the hotkey never waits on the gaze thread.
//!
//! Each estimate carries a tag: the control's generation it was made
//! under, so a reader can refuse one made for a setup that has changed.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering, fence};

use hootkey_core::{MonitorId, Timestamp};

use crate::{GazeEstimate, MonitorOrder};

const WORDS: usize = 5 + MonitorOrder::MAX / 2;
/// Reads a reader tries before it gives up.
const TRIES: u32 = 64;

/// Holds one `Option<GazeEstimate>` and its tag.
#[derive(Debug, Default)]
pub struct Slot {
    sequence: AtomicU64,
    words: [AtomicU64; WORDS],
}

fn pair(lo: u32, hi: u32) -> u64 {
    u64::from(lo) | (u64::from(hi) << 32)
}

fn halves(w: u64) -> (u32, u32) {
    (w as u32, (w >> 32) as u32)
}

/// The words: when, with 0 for none; the monitor and the confidence; yaw
/// and pitch; the order's length; the tag; then the order's monitors, two
/// to a word.
fn encode(e: Option<GazeEstimate>, tag: u64) -> [u64; WORDS] {
    let mut w = [0u64; WORDS];
    let Some(e) = e else {
        return w;
    };
    w[4] = tag;
    // A real estimate's time is never 0 here: 1 ns later changes nothing.
    w[0] = e.at.0.max(1);
    w[1] = pair(e.monitor.0, e.confidence.to_bits());
    w[2] = pair(e.yaw_deg.to_bits(), e.pitch_deg.to_bits());
    w[3] = e.order.len() as u64;
    let mut ids = [0u32; MonitorOrder::MAX];
    for (slot, id) in ids.iter_mut().zip(e.order.as_slice()) {
        *slot = id.0;
    }
    for (k, [a, b]) in ids.as_chunks::<2>().0.iter().enumerate() {
        w[5 + k] = pair(*a, *b);
    }
    w
}

fn decode(w: [u64; WORDS]) -> Option<(GazeEstimate, u64)> {
    if w[0] == 0 {
        return None;
    }
    let (monitor, confidence) = halves(w[1]);
    let (yaw, pitch) = halves(w[2]);
    let len = usize::try_from(w[3]).unwrap_or(0).min(MonitorOrder::MAX);
    let ids = w[5..]
        .iter()
        .flat_map(|&x| {
            let (a, b) = halves(x);
            [a, b]
        })
        .take(len)
        .map(MonitorId);
    let e = GazeEstimate {
        monitor: MonitorId(monitor),
        confidence: f32::from_bits(confidence),
        yaw_deg: f32::from_bits(yaw),
        pitch_deg: f32::from_bits(pitch),
        at: Timestamp(w[0]),
        order: MonitorOrder::new(ids),
    };
    Some((e, w[4]))
}

impl Slot {
    /// Writes `e`, tagged. Only one thread may write.
    pub fn publish(&self, e: Option<GazeEstimate>, tag: u64) {
        let words = encode(e, tag);
        let s = self.sequence.load(Ordering::Relaxed);
        self.sequence.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (slot, w) in self.words.iter().zip(words) {
            slot.store(w, Ordering::Relaxed);
        }
        self.sequence.store(s.wrapping_add(2), Ordering::Release);
    }

    /// Writes None.
    pub fn clear(&self) {
        self.publish(None, 0);
    }

    /// The newest estimate and its tag, without a lock. None too after
    /// [`TRIES`] reads that each met a write.
    pub fn read(&self) -> Option<(GazeEstimate, u64)> {
        for _ in 0..TRIES {
            let before = self.sequence.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let words = std::array::from_fn(|i| self.words[i].load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if self.sequence.load(Ordering::Relaxed) == before {
                return decode(words);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::*;

    fn estimate(k: u32) -> GazeEstimate {
        GazeEstimate {
            monitor: MonitorId(k % 7),
            confidence: k as f32 / 1000.0,
            yaw_deg: -(k as f32),
            pitch_deg: k as f32 * 0.5,
            at: Timestamp(1_000 + u64::from(k)),
            order: MonitorOrder::new((0..(k % 9)).map(|i| MonitorId(u32::MAX - 1_000 * i - k))),
        }
    }

    #[test]
    fn an_estimate_comes_back_as_written() {
        let s = Slot::default();
        assert_eq!(s.read(), None);
        for k in [0, 1, 7, 8, 9, 123_456] {
            let e = estimate(k);
            s.publish(Some(e), u64::from(k) << 20);
            assert_eq!(s.read(), Some((e, u64::from(k) << 20)), "{k}");
        }
        s.clear();
        assert_eq!(s.read(), None);
    }

    #[test]
    fn a_read_that_keeps_meeting_a_write_gives_up() {
        let s = Slot::default();
        s.publish(Some(estimate(3)), 1);
        // As if the writer stopped halfway: the count is left odd.
        s.sequence.fetch_add(1, Ordering::SeqCst);
        assert_eq!(s.read(), None);
        s.sequence.fetch_add(1, Ordering::SeqCst);
        assert_eq!(s.read(), Some((estimate(3), 1)));
    }

    #[test]
    fn a_read_never_sees_half_a_write() {
        // Each estimate's fields all follow from its k, so a torn read
        // would show up as a mismatch.
        let s = Arc::new(Slot::default());
        let started = Arc::new(AtomicBool::new(false));
        let writer = {
            let (s, started) = (Arc::clone(&s), Arc::clone(&started));
            std::thread::spawn(move || {
                // The burst waits until the reader has seen the first.
                s.publish(Some(estimate(1)), 1);
                while !started.load(Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                for k in 2..200_000 {
                    s.publish(Some(estimate(k)), u64::from(k));
                }
            })
        };
        let mut seen = 0;
        loop {
            let done = writer.is_finished();
            if let Some((e, tag)) = s.read() {
                let k = u32::try_from(e.at.0 - 1_000).unwrap();
                assert_eq!((e, tag), (estimate(k), u64::from(k)));
                seen += 1;
                started.store(true, Ordering::SeqCst);
            }
            if done {
                break;
            }
        }
        writer.join().unwrap();
        assert!(seen > 1);
    }
}
