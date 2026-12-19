// SPDX-License-Identifier: GPL-3.0-or-later
//! Replays scripted frames, and reads their images from memory.

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hootkey_core::space::Image;
use hootkey_core::{Monitor, MonitorId, Rect, Timestamp};

use crate::rects::clip;
use crate::{CaptureError, Frame, MonitorStream, PixelBuffer, PixelReader, ScreenCapture, Switch};

/// One scripted frame.
#[derive(Clone, Debug, Default)]
pub struct MockFrame {
    /// As the stream reports it, move rects included.
    pub dirty: Vec<Rect<Image>>,
    /// The whole screen after this frame, BGRA, row after row; `None`
    /// leaves the image as it was.
    pub image: Option<Vec<u8>>,
}

impl MockFrame {
    pub fn dirty(dirty: Vec<Rect<Image>>) -> Self {
        Self { dirty, image: None }
    }

    /// The whole screen in one colour, all of it dirty.
    pub fn filled(size: (u32, u32), bgra: [u8; 4]) -> Self {
        let px = size.0 as usize * size.1 as usize;
        Self {
            dirty: vec![Rect::at(0, 0, size.0, size.1)],
            image: Some(bgra.repeat(px)),
        }
    }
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
            image: Arc::default(),
            switch: Switch::new(),
        }))
    }
}

/// The newest image and when it came.
type Shared = Arc<Mutex<Option<(Vec<u8>, Timestamp)>>>;

#[derive(Debug)]
struct MockStream {
    monitor: MonitorId,
    size_px: (u32, u32),
    queue: VecDeque<MockFrame>,
    current: Option<MockFrame>,
    image: Shared,
    switch: Switch,
}

impl MonitorStream for MockStream {
    fn monitor(&self) -> MonitorId {
        self.monitor
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError> {
        // Parked, a real stream lets its device and its copy of the screen
        // go, so there is nothing to read until the next frame.
        if self.switch.is_parked() {
            *self.image.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        if !self.switch.wait_open(timeout) {
            return Ok(None);
        }
        self.current = self.queue.pop_front();
        let Some(f) = &mut self.current else {
            // Nothing changes: wait as a real stream would.
            self.switch.pause(timeout);
            return Ok(None);
        };
        let presented_at = Timestamp::now();
        if let Some(image) = f.image.take() {
            *self.image.lock().unwrap_or_else(PoisonError::into_inner) =
                Some((image, presented_at));
        }
        Ok(Some(Frame {
            monitor: self.monitor,
            presented_at,
            size_px: self.size_px,
            dirty: &f.dirty,
        }))
    }

    fn reader(&self) -> Result<Box<dyn PixelReader>, CaptureError> {
        Ok(Box::new(MockReader {
            size: self.size_px,
            image: self.image.clone(),
        }))
    }

    fn switch(&self) -> Switch {
        self.switch.clone()
    }
}

#[derive(Debug)]
struct MockReader {
    size: (u32, u32),
    image: Shared,
}

impl PixelReader for MockReader {
    fn read(
        &mut self,
        areas: &[Rect<Image>],
        out: &mut PixelBuffer,
    ) -> Result<Timestamp, CaptureError> {
        out.clear();
        let image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((bgra, at)) = image.as_ref() else {
            return Err(CaptureError::NoImage);
        };
        let pitch = self.size.0 as usize * 4;
        for area in areas.iter().filter_map(|a| clip(a, self.size)) {
            let (x, w) = (area.x as usize * 4, area.w as usize * 4);
            let dst = out.push(area);
            for (row, y) in dst.chunks_exact_mut(w).zip(area.y as usize..) {
                let from = y * pitch + x;
                row.copy_from_slice(&bgra[from..from + w]);
            }
        }
        Ok(*at)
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
            size_px: (4, 2),
            scale: 1.0,
            origin: GlobalPoint::default(),
            px_per_global: 1.0,
            primary: id == 1,
        }
    }

    #[test]
    fn stream_replays_frames_then_reports_no_change() {
        let dirty = Rect::at(1, 0, 2, 1);
        let capture = MockCapture::new(vec![monitor(1)])
            .with_frames(MonitorId(1), vec![MockFrame::dirty(vec![dirty])]);
        let mut stream = capture.open(MonitorId(1)).unwrap();

        let frame = stream.next_frame(Duration::ZERO).unwrap().unwrap();
        assert_eq!(frame.dirty, &[dirty]);
        assert_eq!(frame.size_px, (4, 2));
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

    #[test]
    fn a_reader_sees_the_newest_image_and_when_it_came() {
        let mut second = MockFrame::filled((4, 2), [9, 9, 9, 255]);
        if let Some(image) = &mut second.image {
            // The pixel at (2, 1).
            image[(4 + 2) * 4..(4 + 3) * 4].copy_from_slice(&[1, 2, 3, 4]);
        }
        let capture = MockCapture::new(vec![monitor(1)]).with_frames(
            MonitorId(1),
            vec![MockFrame::filled((4, 2), [0, 0, 0, 255]), second],
        );
        let mut stream = capture.open(MonitorId(1)).unwrap();
        let mut reader = stream.reader().unwrap();
        let mut buf = PixelBuffer::default();
        assert!(matches!(
            reader.read(&[Rect::at(0, 0, 1, 1)], &mut buf),
            Err(CaptureError::NoImage)
        ));

        let _ = stream.next_frame(Duration::ZERO).unwrap();
        let at = stream
            .next_frame(Duration::ZERO)
            .unwrap()
            .unwrap()
            .presented_at;
        let read_at = reader
            .read(&[Rect::at(2, 1, 5, 5), Rect::at(9, 9, 1, 1)], &mut buf)
            .unwrap();
        assert_eq!(read_at, at);
        // Clipped to the screen; the area outside it is left out.
        assert_eq!(buf.len(), 1);
        let a = buf.get(0).unwrap();
        assert_eq!(a.area, Rect::at(2, 1, 2, 1));
        assert_eq!(a.bgra, &[1, 2, 3, 4, 9, 9, 9, 255]);
    }

    #[test]
    fn a_parked_stream_has_nothing_to_read() {
        let capture = MockCapture::new(vec![monitor(1)])
            .with_frames(MonitorId(1), vec![MockFrame::filled((4, 2), [1, 2, 3, 4])]);
        let mut stream = capture.open(MonitorId(1)).unwrap();
        let mut reader = stream.reader().unwrap();
        let mut buf = PixelBuffer::default();
        let _ = stream.next_frame(Duration::ZERO).unwrap();
        assert!(reader.read(&[Rect::at(0, 0, 1, 1)], &mut buf).is_ok());
        stream.switch().set(crate::Capture::Parked);
        assert!(stream.next_frame(Duration::ZERO).unwrap().is_none());
        assert!(matches!(
            reader.read(&[Rect::at(0, 0, 1, 1)], &mut buf),
            Err(CaptureError::NoImage)
        ));
    }

    #[test]
    fn a_closed_stream_gives_no_frames() {
        let capture = MockCapture::new(vec![monitor(1)])
            .with_frames(MonitorId(1), vec![MockFrame::dirty(vec![])]);
        let mut stream = capture.open(MonitorId(1)).unwrap();
        let switch = stream.switch();
        switch.set_open(false);
        assert!(stream.next_frame(Duration::ZERO).unwrap().is_none());
        switch.set_open(true);
        assert!(stream.next_frame(Duration::ZERO).unwrap().is_some());
    }
}
