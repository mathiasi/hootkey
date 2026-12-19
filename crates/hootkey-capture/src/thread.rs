// SPDX-License-Identifier: GPL-3.0-or-later
//! A monitor's capture thread.

#![forbid(unsafe_code)]

use std::thread::{self, JoinHandle};
use std::time::Duration;

use hootkey_core::MonitorId;

use crate::{Frame, MonitorStream, Switch};

/// After an error the stream didn't handle itself, the thread waits this
/// long before asking again.
const AFTER_ERROR: Duration = Duration::from_millis(250);
/// While capture is closed or parked, the stream is asked to wait this
/// long, so a closed thread wakes once a minute instead of once a second.
/// A change of its switch ends the wait.
const CLOSED_WAIT: Duration = Duration::from_secs(60);

/// Drives one stream on a thread of its own, named `hootkey-capture-<id>`,
/// and hands every frame to `sink` there. The thread alone uses the
/// stream's device (D-034). Dropping it stops the thread, which can take
/// one wait, since a wait for a frame can't be cancelled.
pub struct CaptureThread {
    monitor: MonitorId,
    switch: Switch,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for CaptureThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureThread")
            .field("monitor", &self.monitor)
            .finish_non_exhaustive()
    }
}

impl CaptureThread {
    pub fn spawn<F>(
        mut stream: Box<dyn MonitorStream>,
        wait: Duration,
        mut sink: F,
    ) -> std::io::Result<Self>
    where
        F: FnMut(&Frame<'_>) + Send + 'static,
    {
        let monitor = stream.monitor();
        let switch = stream.switch();
        let stopping = switch.clone();
        let handle = thread::Builder::new()
            .name(format!("hootkey-capture-{}", monitor.0))
            .spawn(move || {
                let mut last_error = String::new();
                while !stopping.is_stopped() {
                    let timeout = if stopping.is_open() {
                        wait
                    } else {
                        CLOSED_WAIT
                    };
                    match stream.next_frame(timeout) {
                        Ok(Some(frame)) => sink(&frame),
                        Ok(None) => {}
                        Err(e) => {
                            let e = e.to_string();
                            if e != last_error {
                                tracing::warn!(monitor = monitor.0, "capture: {e}");
                                last_error = e;
                            }
                            stopping.pause(AFTER_ERROR);
                        }
                    }
                }
            })?;
        Ok(Self {
            monitor,
            switch,
            handle: Some(handle),
        })
    }

    pub fn monitor(&self) -> MonitorId {
        self.monitor
    }

    /// Closes and opens this monitor's capture.
    pub fn switch(&self) -> &Switch {
        &self.switch
    }

    /// Tells the thread to stop without waiting for it: for stopping several
    /// at once before dropping them.
    pub fn stop(&self) {
        self.switch.stop();
    }

    /// Whether the thread has ended, which before [`CaptureThread::stop`]
    /// only a panic does, in the stream or the sink. No frame comes from
    /// then on.
    pub fn has_ended(&self) -> bool {
        self.handle.as_ref().is_some_and(JoinHandle::is_finished)
    }
}

impl Drop for CaptureThread {
    fn drop(&mut self) {
        self.switch.stop();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use hootkey_core::{GlobalPoint, Monitor, Rect};

    use super::*;
    use crate::ScreenCapture;
    use crate::mock::{MockCapture, MockFrame};

    fn monitor() -> Monitor {
        Monitor {
            id: MonitorId(3),
            name: "mock".into(),
            size_px: (8, 8),
            scale: 1.0,
            origin: GlobalPoint::default(),
            px_per_global: 1.0,
            primary: true,
        }
    }

    #[test]
    fn every_frame_reaches_the_sink_on_the_thread() {
        let frames = (0..3)
            .map(|i| MockFrame::dirty(vec![Rect::new(i, 0, 1, 1)]))
            .collect();
        let capture = MockCapture::new(vec![monitor()]).with_frames(MonitorId(3), frames);
        let stream = capture.open(MonitorId(3)).unwrap();
        let (tx, rx) = channel();
        let t = CaptureThread::spawn(stream, Duration::from_millis(5), move |f| {
            let name = thread::current().name().map(str::to_string);
            let _ = tx.send((f.monitor, f.dirty.to_vec(), name));
        })
        .unwrap();
        let got: Vec<_> = rx.iter().take(3).collect();
        drop(t);
        assert_eq!(got[2].1, vec![Rect::new(2, 0, 1, 1)]);
        assert!(got.iter().all(|g| g.0 == MonitorId(3)));
        assert_eq!(got[0].2.as_deref(), Some("hootkey-capture-3"));
    }

    #[test]
    fn a_closed_thread_opens_again_at_once() {
        let frames = vec![MockFrame::dirty(vec![Rect::new(0, 0, 1, 1)])];
        let capture = MockCapture::new(vec![monitor()]).with_frames(MonitorId(3), frames);
        let stream = capture.open(MonitorId(3)).unwrap();
        stream.switch().set(crate::Capture::Parked);
        let (tx, rx) = channel();
        let t = CaptureThread::spawn(stream, Duration::from_millis(5), move |f| {
            let _ = tx.send(f.dirty.to_vec());
        })
        .unwrap();
        thread::sleep(Duration::from_millis(30));
        assert!(rx.try_recv().is_err());
        let start = std::time::Instant::now();
        t.switch().set_open(true);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn dropping_stops_a_thread_that_waits_with_capture_closed() {
        let capture = MockCapture::new(vec![monitor()]);
        let stream = capture.open(MonitorId(3)).unwrap();
        let t = CaptureThread::spawn(stream, Duration::from_secs(30), |_| {}).unwrap();
        t.switch().set_open(false);
        let start = std::time::Instant::now();
        drop(t);
        assert!(start.elapsed() < Duration::from_secs(30));
    }
}
