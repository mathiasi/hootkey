// SPDX-License-Identifier: GPL-3.0-or-later
//! The invoke path: hotkey → accessibility snapshot → labels → overlay →
//! typed keys → click.
//!
//! M0 runs it synchronously against the traits to prove they fit together.
//! M1 moves the overlay behind a command channel to its UI thread, and M2
//! merges in vision results.

use std::fmt;
use std::time::Duration;

use hootkey_a11y::AccessibilityProvider;
use hootkey_core::labels::{self, LabelError, Narrowed};
use hootkey_core::{
    DEFAULT_ALPHABET, Element, GlobalPoint, Label, Monitor, MonitorId, PhysicalKey, Point,
    Timestamp, rank,
};
use hootkey_gaze::GazeSource;
use hootkey_input::{
    HookEvent, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
};
use hootkey_overlay::{Hint, OverlayError, OverlayRenderer};

#[derive(Clone, Debug)]
pub struct Config {
    pub alphabet: Vec<PhysicalKey>,
    /// How long the hotkey path waits for an in-flight accessibility refresh.
    pub snapshot_budget: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            alphabet: DEFAULT_ALPHABET.to_vec(),
            snapshot_budget: Duration::from_millis(5),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no monitors")]
    NoMonitors,
    #[error("element on unknown monitor {0:?}")]
    UnknownMonitor(MonitorId),
    #[error(transparent)]
    Labels(#[from] LabelError),
    #[error(transparent)]
    Overlay(#[from] OverlayError),
    #[error(transparent)]
    Input(#[from] InputError),
}

/// What one hook event led to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Ignored,
    NothingToHint,
    Shown {
        hints: usize,
        target: MonitorId,
    },
    Narrowed {
        remaining: usize,
    },
    /// The key matched no label; it is dropped and the hints stay up.
    NoMatch,
    Clicked {
        at: GlobalPoint,
    },
    Cancelled,
}

enum State {
    Idle,
    Showing {
        /// `labels[i]` points at `elements[i]`, best-ranked first.
        labels: Vec<Label>,
        elements: Vec<Element>,
        typed: Vec<PhysicalKey>,
    },
}

/// The backends the engine drives.
#[derive(Debug)]
pub struct Parts<A, I, O, K, G, L> {
    pub a11y: A,
    pub injector: I,
    pub overlay: O,
    /// Must already be started; the engine only releases the grab.
    pub keyboard: K,
    pub gaze: G,
    /// Read when the hotkey fires, to draw what each label key prints.
    pub layout: L,
}

pub struct Engine<A, I, O, K, G, L> {
    config: Config,
    monitors: Vec<Monitor>,
    parts: Parts<A, I, O, K, G, L>,
    state: State,
}

impl<A, I, O, K, G, L> Engine<A, I, O, K, G, L>
where
    A: AccessibilityProvider,
    I: InputInjector,
    O: OverlayRenderer,
    K: KeyboardGrab,
    G: GazeSource,
    L: KeyboardLayout,
{
    pub fn new(
        config: Config,
        monitors: Vec<Monitor>,
        mut parts: Parts<A, I, O, K, G, L>,
    ) -> Result<Self, EngineError> {
        if monitors.is_empty() {
            return Err(EngineError::NoMonitors);
        }
        parts.overlay.prepare(&monitors)?;
        Ok(Self {
            config,
            monitors,
            parts,
            state: State::Idle,
        })
    }

    pub fn handle(&mut self, event: HookEvent) -> Result<Outcome, EngineError> {
        let result = match event {
            HookEvent::Hotkey { at } => self.invoke(at),
            HookEvent::Key(k) if k.down => self.key(k.key),
            HookEvent::Key(_) => Ok(Outcome::Ignored),
        };
        // A failed invoke must never leave the keyboard swallowing keys.
        if result.is_err() {
            self.finish();
        }
        result
    }

    fn invoke(&mut self, at: Timestamp) -> Result<Outcome, EngineError> {
        // The hotkey while hints are up toggles them off.
        if matches!(self.state, State::Showing { .. }) {
            self.finish();
            return Ok(Outcome::Cancelled);
        }

        let target = self.target_monitor()?;
        let deadline = at.saturating_add(self.config.snapshot_budget);

        // The target monitor is shown first, so its hints reach the screen first.
        let mut order: Vec<MonitorId> = self.monitors.iter().map(|m| m.id).collect();
        order.sort_by_key(|&id| id != target);

        let mut found = Vec::new();
        for &id in &order {
            let snapshot = self.parts.a11y.snapshot(id, deadline);
            found.extend(
                snapshot
                    .elements
                    .iter()
                    .filter(|e| e.monitor == id)
                    .copied(),
            );
        }
        if found.is_empty() {
            self.finish();
            return Ok(Outcome::NothingToHint);
        }

        // Best-ranked first, so they get the shortest labels.
        let cursor = self.parts.injector.cursor().ok();
        let elements: Vec<Element> = rank::rank(&found, &self.monitors, target, cursor)
            .into_iter()
            .map(|i| found[i])
            .collect();
        let labels = labels::assign(elements.len(), &self.config.alphabet)?;

        // What each alphabet key prints right now, upper-cased for drawing.
        self.parts.layout.refresh();
        let printed: Vec<(PhysicalKey, char)> = self
            .config
            .alphabet
            .iter()
            .map(|&k| {
                let c = self.parts.layout.label(k);
                (k, c.and_then(|c| c.to_uppercase().next()).unwrap_or('?'))
            })
            .collect();
        let glyphs = |label: &Label| {
            let mut out = ['?'; Label::MAX_LEN];
            for (slot, k) in out.iter_mut().zip(label.keys()) {
                if let Some(&(_, c)) = printed.iter().find(|(p, _)| p == k) {
                    *slot = c;
                }
            }
            out
        };

        for &id in &order {
            let hints: Vec<Hint> = labels
                .iter()
                .zip(&elements)
                .filter(|(_, e)| e.monitor == id)
                .map(|(label, e)| Hint {
                    label: *label,
                    glyphs: glyphs(label),
                    anchor: Point::new(e.bounds.x, e.bounds.y),
                    target: e.bounds,
                })
                .collect();
            if !hints.is_empty() {
                self.parts.overlay.show(id, &hints)?;
            }
        }

        let hints = elements.len();
        self.state = State::Showing {
            labels,
            elements,
            typed: Vec::new(),
        };
        let elapsed_us =
            u64::try_from(Timestamp::now().duration_since(at).as_micros()).unwrap_or(u64::MAX);
        tracing::debug!(hints, monitor = target.0, elapsed_us, "hints shown");
        Ok(Outcome::Shown { hints, target })
    }

    /// Gaze estimate, else the monitor under the cursor, else the primary.
    fn target_monitor(&self) -> Result<MonitorId, EngineError> {
        let known = |id: MonitorId| self.monitors.iter().any(|m| m.id == id);
        if let Some(gaze) = self.parts.gaze.current().filter(|g| known(g.monitor)) {
            return Ok(gaze.monitor);
        }
        if let Ok(cursor) = self.parts.injector.cursor()
            && let Some(m) = self.monitors.iter().find(|m| m.to_local(cursor).is_some())
        {
            return Ok(m.id);
        }
        self.monitors
            .iter()
            .find(|m| m.primary)
            .or(self.monitors.first())
            .map(|m| m.id)
            .ok_or(EngineError::NoMonitors)
    }

    fn key(&mut self, key: PhysicalKey) -> Result<Outcome, EngineError> {
        let State::Showing {
            labels,
            elements,
            typed,
        } = &mut self.state
        else {
            return Ok(Outcome::Ignored);
        };

        match key {
            PhysicalKey::Escape => {
                self.finish();
                return Ok(Outcome::Cancelled);
            }
            PhysicalKey::Backspace => {
                typed.pop();
            }
            _ => typed.push(key),
        }

        let remaining = match labels::narrow(labels, typed) {
            Narrowed::Exact(i) => {
                let element = elements[i];
                return self.click(element);
            }
            Narrowed::Nothing => {
                // Drop the key; what was typed before still matches.
                typed.pop();
                return Ok(Outcome::NoMatch);
            }
            Narrowed::Candidates(n) => n,
        };
        self.parts.overlay.filter(typed)?;
        Ok(Outcome::Narrowed { remaining })
    }

    fn click(&mut self, element: Element) -> Result<Outcome, EngineError> {
        // Hide first so the target app sees its own window, not ours.
        self.finish();
        let monitor = self
            .monitors
            .iter()
            .find(|m| m.id == element.monitor)
            .ok_or(EngineError::UnknownMonitor(element.monitor))?;
        let at = monitor.to_global(element.click_point);
        self.parts.injector.move_to(at)?;
        self.parts.injector.click(MouseButton::Left, 1)?;
        Ok(Outcome::Clicked { at })
    }

    fn finish(&mut self) {
        self.parts.overlay.hide_all();
        self.parts.keyboard.set_grabbed(false);
        self.state = State::Idle;
    }
}

impl<A, I, O, K, G, L> fmt::Debug for Engine<A, I, O, K, G, L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("config", &self.config)
            .field("monitors", &self.monitors)
            .field("showing", &matches!(self.state, State::Showing { .. }))
            .finish_non_exhaustive()
    }
}
