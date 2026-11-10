// SPDX-License-Identifier: GPL-3.0-or-later
//! Records what would have been drawn.

use std::sync::{Arc, Mutex, PoisonError};

use hootkey_core::{Monitor, MonitorId, PhysicalKey};

use crate::{Hint, OverlayError, OverlayRenderer};

#[derive(Clone, Debug, PartialEq)]
pub enum OverlayCall {
    Show {
        monitor: MonitorId,
        hints: Vec<Hint>,
    },
    Filter(Vec<PhysicalKey>),
    HideAll,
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
    }
}
