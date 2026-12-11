// SPDX-License-Identifier: GPL-3.0-or-later
//! Records what would have been drawn.

use std::collections::HashMap;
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
    /// Each monitor's dot, or its note (None), and when it was drawn: at
    /// once, here.
    drawn: HashMap<MonitorId, (Option<Point>, Timestamp)>,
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
        // New overlays show nothing yet, as the Windows backend's new
        // render threads don't.
        self.drawn.clear();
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
        self.drawn.remove(&monitor);
        Ok(())
    }

    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError> {
        self.log.push(OverlayCall::Filter(typed.to_vec()));
        Ok(())
    }

    fn hide_all(&mut self) {
        self.log.push(OverlayCall::HideAll);
        self.drawn.clear();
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
        if self.drawn.get(&monitor).is_none_or(|&(p, _)| p != Some(at)) {
            self.drawn.insert(monitor, (Some(at), Timestamp::now()));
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
        // Each note is drawn afresh.
        self.drawn.insert(monitor, (None, Timestamp::now()));
        Ok(())
    }

    fn target_drawn(&self, monitor: MonitorId, at: Point) -> Option<Timestamp> {
        self.drawn
            .get(&monitor)
            .filter(|&&(p, _)| p == Some(at))
            .map(|&(_, t)| t)
    }

    fn note_drawn(&self, monitor: MonitorId) -> Option<Timestamp> {
        self.drawn
            .get(&monitor)
            .filter(|&&(p, _)| p.is_none())
            .map(|&(_, t)| t)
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
        assert_eq!(overlay.note_drawn(MonitorId(1)), None);
        overlay.show_note(MonitorId(1), "Saved").unwrap();
        assert_eq!(overlay.target_drawn(MonitorId(1), at), None);
        assert!(overlay.note_drawn(MonitorId(1)).is_some());
        overlay.hide_all();
        assert_eq!(overlay.note_drawn(MonitorId(1)), None);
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

    #[test]
    fn each_monitors_dot_is_its_own() {
        let monitor = |id: u32| Monitor {
            id: MonitorId(id),
            name: "mock".into(),
            size_px: (800, 600),
            scale: 1.0,
            origin: GlobalPoint::new(f64::from(id) * 800.0, 0.0),
            px_per_global: 1.0,
            primary: id == 1,
        };
        let (a, b) = (MonitorId(1), MonitorId(2));
        let (p, q) = (Point::new(400, 300), Point::new(40, 300));
        let mut overlay = MockOverlay::new();
        overlay.prepare(&[monitor(1), monitor(2)]).unwrap();
        overlay.show_target(a, p, "dot").unwrap();
        overlay.show_target(b, q, "dot").unwrap();
        assert!(overlay.target_drawn(a, p).is_some());
        assert!(overlay.target_drawn(b, q).is_some());
        // A refused show changes nothing; hints in its place take it down.
        assert!(overlay.show(MonitorId(3), &[]).is_err());
        assert!(overlay.target_drawn(a, p).is_some());
        overlay.show(a, &[]).unwrap();
        assert_eq!(overlay.target_drawn(a, p), None);
        assert!(overlay.target_drawn(b, q).is_some());
        overlay.hide_all();
        assert_eq!(overlay.target_drawn(b, q), None);
        // Overlays made again show no dot yet.
        overlay.show_target(b, q, "dot").unwrap();
        overlay.prepare(&[monitor(1), monitor(2)]).unwrap();
        assert_eq!(overlay.target_drawn(b, q), None);
    }
}
