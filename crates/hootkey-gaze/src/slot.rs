// SPDX-License-Identifier: GPL-3.0-or-later
//! The estimate's slot (M4, "How it works", 2): the gaze thread writes the
//! newest estimate, and the hotkey's read takes no lock. A sequence lock
//! over atomics: the one writer makes the count odd, writes, and makes it
//! even again; a reader that saw an odd count, or a count that changed
//! while it read, reads again. Writes come 5 times a second and take
//! nanoseconds, so a read almost never retries.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering, fence};

use hootkey_core::{MonitorId, Timestamp};

use crate::{GazeEstimate, MonitorOrder};

const WORDS: usize = 4 + MonitorOrder::MAX / 2;

/// Holds one `Option<GazeEstimate>`.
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
/// and pitch; the order's length; then its monitors, two to a word.
fn encode(e: Option<GazeEstimate>) -> [u64; WORDS] {
    let mut w = [0u64; WORDS];
    let Some(e) = e else {
        return w;
    };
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
        w[4 + k] = pair(*a, *b);
    }
    w
}

fn decode(w: [u64; WORDS]) -> Option<GazeEstimate> {
    if w[0] == 0 {
        return None;
    }
    let (monitor, confidence) = halves(w[1]);
    let (yaw, pitch) = halves(w[2]);
    let len = usize::try_from(w[3]).unwrap_or(0).min(MonitorOrder::MAX);
    let ids = w[4..]
        .iter()
        .flat_map(|&x| {
            let (a, b) = halves(x);
            [a, b]
        })
        .take(len)
        .map(MonitorId);
    Some(GazeEstimate {
        monitor: MonitorId(monitor),
        confidence: f32::from_bits(confidence),
        yaw_deg: f32::from_bits(yaw),
        pitch_deg: f32::from_bits(pitch),
        at: Timestamp(w[0]),
        order: MonitorOrder::new(ids),
    })
}

impl Slot {
    /// Writes `e`. Only one thread may write.
    pub fn publish(&self, e: Option<GazeEstimate>) {
        let words = encode(e);
        let s = self.sequence.load(Ordering::Relaxed);
        self.sequence.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (slot, w) in self.words.iter().zip(words) {
            slot.store(w, Ordering::Relaxed);
        }
        self.sequence.store(s.wrapping_add(2), Ordering::Release);
    }

    /// The newest estimate, without a lock.
    pub fn read(&self) -> Option<GazeEstimate> {
        loop {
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
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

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
            s.publish(Some(e));
            assert_eq!(s.read(), Some(e), "{k}");
        }
        s.publish(None);
        assert_eq!(s.read(), None);
    }

    #[test]
    fn a_read_never_sees_half_a_write() {
        // Each estimate's fields all follow from its k, so a torn read
        // would show up as a mismatch.
        let s = Arc::new(Slot::default());
        let writer = {
            let s = Arc::clone(&s);
            std::thread::spawn(move || {
                for k in 1..200_000 {
                    s.publish(Some(estimate(k)));
                }
            })
        };
        let mut seen = 0;
        while !writer.is_finished() {
            if let Some(e) = s.read() {
                let k = u32::try_from(e.at.0 - 1_000).unwrap();
                assert_eq!(e, estimate(k));
                seen += 1;
            }
        }
        writer.join().unwrap();
        assert!(seen > 0);
    }
}
