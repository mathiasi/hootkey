// SPDX-License-Identifier: GPL-3.0-or-later
//! Records what would have been drawn.

use std::sync::{Arc, Mutex, PoisonError};

use hootkey_core::{Monitor, MonitorId, PhysicalKey, Point, Timestamp};

use crate::{Hint, OverlayError, OverlayRenderer};

#[derive(Clone, Debug, PartialEq)]
pub enum OverlayCall {
    Show {
        monitor: MonitorId,
        hints: Vec<Hint>,
    },
    Filter(Vec<PhysicalKey>),
    HideAll,
    Target {
        monitor: MonitorId,
        at: Point,
        caption: String,
    },
    Note {
        monitor: MonitorId,
        text: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct OverlayLog(Arc<Mutex<Vec<OverlayCall>>>);

impl OverlayLog {
    pub fn calls(&self) -> Vec<OverlayCall> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn push(&self, call: OverlayCall) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }
}

#[derive(Debug, Default)]
pub struct MockOverlay {
    prepared: Vec<MonitorId>,
    log: OverlayLog,
    /// The dot on screen, and when it was drawn: at once, here.
    drawn: Option<(MonitorId, Point, Timestamp)>,
}

impl MockOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn log(&self) -> OverlayLog {
        self.log.clone()
    }
}

impl OverlayRenderer for MockOverlay {
    fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), OverlayError> {
        self.prepared = monitors.iter().map(|m| m.id).collect();
        Ok(())
    }

    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError> {
        if !self.prepared.contains(&monitor) {
            return Err(OverlayError::UnknownMonitor(monitor));
        }
        self.log.push(OverlayCall::Show {
            monitor,
            hints: hints.to_vec(),
        });
        Ok(())
    }

    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError> {
        self.log.push(OverlayCall::Filter(typed.to_vec()));
        Ok(())
    }

    fn hide_all(&mut self) {
        self.log.push(OverlayCall::HideAll);
        self.drawn = None;
    }

    fn show_target(
        &mut self,
        monitor: MonitorId,
        at: Point,
        caption: &str,
    ) -> Result<(), OverlayError> {
        if !self.prepared.contains(&monitor) {
            return Err(OverlayError::UnknownMonitor(monitor));
        }
        self.log.push(OverlayCall::Target {
            monitor,
            at,
            caption: caption.to_owned(),
        });
        if !self.drawn.is_some_and(|(m, p, _)| (m, p) == (monitor, at)) {
            self.drawn = Some((monitor, at, Timestamp::now()));
        }
        Ok(())
    }

    fn show_note(&mut self, monitor: MonitorId, text: &str) -> Result<(), OverlayError> {
        if !self.prepared.contains(&monitor) {
            return Err(OverlayError::UnknownMonitor(monitor));
        }
        self.log.push(OverlayCall::Note {
            monitor,
            text: text.to_owned(),
        });
        if self.drawn.is_some_and(|(m, ..)| m == monitor) {
            self.drawn = None;
        }
        Ok(())
    }

    fn target_drawn(&self, monitor: MonitorId, at: Point) -> Option<Timestamp> {
        self.drawn
            .filter(|&(m, p, _)| (m, p) == (monitor, at))
            .map(|(.., t)| t)
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::GlobalPoint;

    use super::*;

    #[test]
    fn showing_on_an_unprepared_monitor_fails() {
        let monitor = Monitor {
            id: MonitorId(1),
            name: "mock".into(),
            size_px: (800, 600),
            scale: 1.0,
            origin: GlobalPoint::default(),
            px_per_global: 1.0,
            primary: true,
        };
        let mut overlay = MockOverlay::new();
        overlay.prepare(&[monitor]).unwrap();
        assert_eq!(
            overlay.show(MonitorId(2), &[]),
            Err(OverlayError::UnknownMonitor(MonitorId(2)))
        );
        assert_eq!(
            overlay.show_target(MonitorId(2), Point::new(0, 0), "dot"),
            Err(OverlayError::UnknownMonitor(MonitorId(2)))
        );
    }

    #[test]
    fn dots_and_notes_are_recorded() {
        let monitor = Monitor {
            id: MonitorId(1),
            name: "mock".into(),
            size_px: (800, 600),
            scale: 1.0,
            origin: GlobalPoint::default(),
            px_per_global: 1.0,
            primary: true,
        };
        let mut overlay = MockOverlay::new();
        overlay.prepare(&[monitor]).unwrap();
        let at = Point::new(400, 300);
        overlay
            .show_target(MonitorId(1), at, "Look at the dot")
            .unwrap();
        let drawn = overlay.target_drawn(MonitorId(1), at);
        assert!(drawn.is_some());
        // A new caption isn't a new dot.
        overlay
            .show_target(MonitorId(1), at, "Face not found")
            .unwrap();
        assert_eq!(overlay.target_drawn(MonitorId(1), at), drawn);
        assert_eq!(overlay.target_drawn(MonitorId(1), Point::new(1, 1)), None);
        overlay.show_note(MonitorId(1), "Saved").unwrap();
        assert_eq!(overlay.target_drawn(MonitorId(1), at), None);
        overlay.hide_all();
        assert_eq!(
            overlay.log().calls(),
            [
                OverlayCall::Target {
                    monitor: MonitorId(1),
                    at,
                    caption: "Look at the dot".into()
                },
                OverlayCall::Target {
                    monitor: MonitorId(1),
                    at,
                    caption: "Face not found".into()
                },
                OverlayCall::Note {
                    monitor: MonitorId(1),
                    text: "Saved".into()
                },
                OverlayCall::HideAll,
            ]
        );
    }
}
