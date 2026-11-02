// SPDX-License-Identifier: GPL-3.0-or-later
//! Replays scripted frames.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use hootkey_core::{Monitor, MonitorId, Rect, Timestamp};

use crate::{CaptureError, Frame, MonitorStream, MoveRect, Pixels, ScreenCapture};

#[derive(Clone, Debug, Default)]
pub struct MockFrame {
    pub moves: Vec<MoveRect>,
    pub dirty: Vec<Rect>,
    pub bgra: Vec<u8>,
    pub stride: usize,
}

#[derive(Debug, Default)]
pub struct MockCapture {
    monitors: Vec<Monitor>,
    frames: HashMap<MonitorId, Vec<MockFrame>>,
}

impl MockCapture {
    pub fn new(monitors: Vec<Monitor>) -> Self {
        Self {
            monitors,
            frames: HashMap::new(),
        }
    }

    /// Frames `open(monitor)` will return, in order.
    pub fn with_frames(mut self, monitor: MonitorId, frames: Vec<MockFrame>) -> Self {
        self.frames.insert(monitor, frames);
        self
    }
}

impl ScreenCapture for MockCapture {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError> {
        Ok(self.monitors.clone())
    }

    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError> {
        let m = self
            .monitors
            .iter()
            .find(|m| m.id == monitor)
            .ok_or(CaptureError::UnknownMonitor(monitor))?;
        Ok(Box::new(MockStream {
            monitor,
            size_px: m.size_px,
            queue: self
                .frames
                .get(&monitor)
                .cloned()
                .unwrap_or_default()
                .into(),
            current: None,
        }))
    }
}

#[derive(Debug)]
struct MockStream {
    monitor: MonitorId,
    size_px: (u32, u32),
    queue: VecDeque<MockFrame>,
    current: Option<MockFrame>,
}

impl MonitorStream for MockStream {
    fn next_frame(&mut self, _timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError> {
        self.current = self.queue.pop_front();
        Ok(self.current.as_ref().map(|f| Frame {
            monitor: self.monitor,
            presented_at: Timestamp::now(),
            size_px: self.size_px,
            moves: &f.moves,
            dirty: &f.dirty,
            pixels: Pixels::Cpu {
                bgra: &f.bgra,
                stride: f.stride,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::GlobalPoint;

    use super::*;

    fn monitor(id: u32) -> Monitor {
        Monitor {
            id: MonitorId(id),
            name: format!("mock {id}"),
            size_px: (64, 32),
            scale: 1.0,
            origin: GlobalPoint::default(),
            px_per_global: 1.0,
            primary: id == 1,
        }
    }

    #[test]
    fn stream_replays_frames_then_reports_no_change() {
        let dirty = Rect::new(1, 2, 3, 4);
        let capture = MockCapture::new(vec![monitor(1)]).with_frames(
            MonitorId(1),
            vec![MockFrame {
                dirty: vec![dirty],
                ..MockFrame::default()
            }],
        );
        let mut stream = capture.open(MonitorId(1)).unwrap();

        let frame = stream.next_frame(Duration::ZERO).unwrap().unwrap();
        assert_eq!(frame.dirty, &[dirty]);
        assert!(stream.next_frame(Duration::ZERO).unwrap().is_none());
    }

    #[test]
    fn opening_an_unknown_monitor_fails() {
        let capture = MockCapture::new(vec![monitor(1)]);
        assert!(matches!(
            capture.open(MonitorId(7)),
            Err(CaptureError::UnknownMonitor(MonitorId(7)))
        ));
    }
}
