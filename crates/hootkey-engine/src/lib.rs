// SPDX-License-Identifier: GPL-3.0-or-later
//! The invoke path: hotkey → accessibility snapshot and vision → merge →
//! labels → overlay → typed keys → click.
//!
//! M0 runs it synchronously against the traits to prove they fit together.
//! M1 moves the overlay behind a command channel to its UI thread, and M2
//! merges in vision results: its background loop is in [`vision`], and
//! when it runs in [`power`].
//!
//! At the hotkey (PLAN.md, "Invoke path"), vision is asked first, so its
//! worker reads the cursor's monitor while accessibility is composed. Its
//! boxes are taken at `vision_budget` from the hotkey, merged with
//! accessibility's elements per monitor ([`hootkey_core::merge`]), and
//! ranked with them. Hints never change once shown.
//!
//! The screen can change under them, though (D-064). The user's mouse ends
//! the hints ([`HookEvent::Mouse`]). When they show, the engine notes what
//! is on top at each click point, and a typed label whose point has
//! something else there now clicks nothing ([`Outcome::Stale`]).

#![forbid(unsafe_code)]

pub mod power;
pub mod vision;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use hootkey_a11y::{AccessibilityProvider, Under};
use hootkey_core::labels::{self, LabelError, Narrowed};
use hootkey_core::merge::{MergeRules, keep_vision};
use hootkey_core::{
    DEFAULT_ALPHABET, Element, GlobalPoint, Label, Modifiers, Monitor, MonitorId, PhysicalKey,
    Point, Role, Source, Timestamp, rank,
};
use hootkey_gaze::GazeSource;
use hootkey_input::{
    HookEvent, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
};
use hootkey_overlay::{Hint, OverlayError, OverlayRenderer};
use hootkey_vision::{NoVision, Refresh, VisionProvider};

#[derive(Clone, Debug)]
pub struct Config {
    pub alphabet: Vec<PhysicalKey>,
    /// How long the hotkey path waits for an in-flight accessibility refresh.
    pub snapshot_budget: Duration,
    /// From the hotkey, how long vision may read, hash and search the
    /// cursor's monitor before its boxes are taken.
    pub vision_budget: Duration,
    /// Which vision boxes become hints.
    pub merge: MergeRules,
    pub actions: Actions,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            alphabet: DEFAULT_ALPHABET.to_vec(),
            snapshot_budget: Duration::from_millis(5),
            vision_budget: Duration::from_millis(10),
            merge: MergeRules::default(),
            actions: Actions::default(),
        }
    }
}

/// What typing a label does to its element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Click,
    RightClick,
    DoubleClick,
    /// Only moves the cursor there.
    Move,
}

/// A modifier held on a label's last key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionModifier {
    Shift,
    Ctrl,
    Alt,
    /// The Windows key, or Command.
    Meta,
}

impl ActionModifier {
    pub fn held_in(self, m: Modifiers) -> bool {
        match self {
            Self::Shift => m.shift,
            Self::Ctrl => m.ctrl,
            Self::Alt => m.alt,
            Self::Meta => m.meta,
        }
    }
}

/// Which modifier on a label's last key picks which action (M1 plan).
/// `None` turns an action off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actions {
    pub right_click: Option<ActionModifier>,
    pub double_click: Option<ActionModifier>,
    pub move_only: Option<ActionModifier>,
    /// After a click, move the cursor back to where it was.
    pub restore_cursor: bool,
}

impl Default for Actions {
    fn default() -> Self {
        Self {
            right_click: Some(ActionModifier::Shift),
            double_click: Some(ActionModifier::Ctrl),
            move_only: Some(ActionModifier::Alt),
            restore_cursor: false,
        }
    }
}

impl Actions {
    /// The action for the modifiers held on the last key. With several
    /// held, right click wins over double click, and both over move.
    pub fn pick(&self, held: Modifiers) -> Action {
        let on = |m: Option<ActionModifier>| m.is_some_and(|m| m.held_in(held));
        if on(self.right_click) {
            Action::RightClick
        } else if on(self.double_click) {
            Action::DoubleClick
        } else if on(self.move_only) {
            Action::Move
        } else {
            Action::Click
        }
    }
}

/// When each step of the newest invoke finished, for the latency log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvokeStats {
    /// When the hook saw the hotkey.
    pub at: Timestamp,
    /// When the engine started on it.
    pub started: Timestamp,
    /// After every monitor's snapshot was read.
    pub snapshots: Timestamp,
    /// After vision's boxes were taken: at its deadline at the latest.
    pub vision: Timestamp,
    /// After merging, ranking and labelling.
    pub labelled: Timestamp,
    /// After the last show call returned.
    pub shown: Timestamp,
    /// After what is on top at each click point was read, to check before
    /// a click (D-064).
    pub marked: Timestamp,
    pub hints: usize,
    /// Of `hints`, those on vision's boxes.
    pub vision_hints: usize,
    /// Vision's boxes before the merge, over every monitor.
    pub vision_boxes: usize,
    /// What vision's refresh of the cursor's monitor did, if it had one.
    pub refresh: Option<Refresh>,
    pub target: MonitorId,
    /// Every monitor's snapshot was complete.
    pub complete: bool,
    /// The oldest `taken_at` among the snapshots read.
    pub oldest_snapshot: Timestamp,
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
    /// A label was typed and `action` done at `at`, on a hint from
    /// `source`.
    Clicked {
        at: GlobalPoint,
        action: Action,
        source: Source,
    },
    Cancelled,
    /// The user's mouse was used while hints were up, so they were taken
    /// down and the keyboard released (D-064).
    Mouse,
    /// A label was typed, but what is on top at its click point `at` isn't
    /// what was there when the hints showed, so nothing was done (D-064).
    Stale {
        at: GlobalPoint,
    },
}

enum State {
    Idle,
    Showing {
        /// `labels[i]` points at `elements[i]`, best-ranked first.
        labels: Vec<Label>,
        elements: Vec<Element>,
        typed: Vec<PhysicalKey>,
        /// What was on top at `elements[i]`'s click point once the hints
        /// showed; `None` if the provider can't tell.
        under: Option<Vec<Under>>,
        /// What each alphabet key printed when they were drawn.
        printed: Vec<(PhysicalKey, char)>,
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
    /// Told when hints show and go, so its background loop doesn't read
    /// them.
    vision: Arc<dyn VisionProvider>,
    state: State,
    last_invoke: Option<InvokeStats>,
    /// The element the last label went to, for the latency log.
    last_target: Option<Element>,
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
            vision: Arc::new(NoVision),
            state: State::Idle,
            last_invoke: None,
            last_target: None,
        })
    }

    /// Vision, to be told when hints show and go. None until this is
    /// called.
    pub fn set_vision(&mut self, vision: Arc<dyn VisionProvider>) {
        self.vision = vision;
    }

    /// The backends, for platform calls the traits don't cover (such as
    /// suspending an overlay under a full-screen app).
    pub fn parts(&self) -> &Parts<A, I, O, K, G, L> {
        &self.parts
    }

    /// The backends, to change: calibration (M4's step 6) draws its dots
    /// on the overlays and grabs the keyboard while no hints are up.
    pub fn parts_mut(&mut self) -> &mut Parts<A, I, O, K, G, L> {
        &mut self.parts
    }

    pub fn monitors(&self) -> &[Monitor] {
        &self.monitors
    }

    /// The step times of the newest invoke that showed hints.
    pub fn last_invoke(&self) -> Option<InvokeStats> {
        self.last_invoke
    }

    /// The element the last typed label went to: where it is, what it is,
    /// and its click point.
    pub fn last_target(&self) -> Option<Element> {
        self.last_target
    }

    pub fn is_showing(&self) -> bool {
        matches!(self.state, State::Showing { .. })
    }

    /// The hints up now, best-ranked first: each label as it was drawn,
    /// and its element. Only those the keys typed so far still match, as
    /// the overlay shows; empty while none are up. For a dump of what the
    /// hints are on, which the user asks for.
    pub fn hints_up(&self) -> Vec<(String, Element)> {
        let State::Showing {
            labels,
            elements,
            typed,
            printed,
            ..
        } = &self.state
        else {
            return Vec::new();
        };
        labels
            .iter()
            .zip(elements)
            .filter(|(label, _)| label.keys().starts_with(typed))
            .map(|(label, e)| {
                let text = glyphs(label, printed)[..label.keys().len()]
                    .iter()
                    .collect();
                (text, *e)
            })
            .collect()
    }

    /// Hides the hints and releases the keyboard, as Esc does.
    pub fn cancel(&mut self) {
        self.finish();
    }

    pub fn handle(&mut self, event: HookEvent) -> Result<Outcome, EngineError> {
        let result = match event {
            HookEvent::Hotkey { at } => self.invoke(at),
            HookEvent::Key(k) if k.down => self.key(k.key, k.modifiers),
            HookEvent::Key(_) => Ok(Outcome::Ignored),
            HookEvent::Mouse { at } => Ok(self.mouse(at)),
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

        let started = Timestamp::now();
        let target = self.target_monitor()?;
        let cursor = self.parts.injector.cursor().ok();

        // Vision first, so its worker reads while accessibility is composed.
        // Only the cursor's monitor: the others give what they had.
        let (refreshed, local) = cursor
            .and_then(|c| {
                self.monitors
                    .iter()
                    .find_map(|m| m.to_local(c).map(|p| (m.id, Some(p))))
            })
            .unwrap_or((target, None));
        self.vision.refresh(
            refreshed,
            local,
            at,
            at.saturating_add(self.config.vision_budget),
        );

        let deadline = at.saturating_add(self.config.snapshot_budget);
        // The target monitor is shown first, so its hints reach the screen first.
        let mut order: Vec<MonitorId> = self.monitors.iter().map(|m| m.id).collect();
        order.sort_by_key(|&id| id != target);

        let mut found = Vec::new();
        let mut snapshots = Vec::with_capacity(order.len());
        let mut complete = true;
        let mut oldest_snapshot = started;
        for &id in &order {
            let snapshot = self.parts.a11y.snapshot(id, deadline);
            complete &= snapshot.complete;
            oldest_snapshot = oldest_snapshot.min(snapshot.taken_at);
            found.extend(
                snapshot
                    .elements
                    .iter()
                    .filter(|e| e.monitor == id)
                    .copied(),
            );
            snapshots.push(snapshot);
        }
        let composed = Timestamp::now();

        // The refreshed monitor's waits for its deadline; the rest don't.
        let seen: Vec<_> = order.iter().map(|&id| self.vision.snapshot(id)).collect();
        let vision = Timestamp::now();
        let refresh = order
            .iter()
            .zip(&seen)
            .find_map(|(&id, v)| (id == refreshed).then_some(v.refresh).flatten());
        let vision_boxes = seen.iter().map(|v| v.boxes.len()).sum();
        for ((&id, snapshot), v) in order.iter().zip(&snapshots).zip(&seen) {
            let kept = keep_vision(
                &v.boxes,
                &snapshot.gaps[..],
                &snapshot.known,
                &self.config.merge,
            );
            found.extend(kept.into_iter().map(|i| {
                let b = v.boxes[i];
                Element {
                    monitor: id,
                    bounds: b.bounds,
                    click_point: b.click_point,
                    source: Source::Vision,
                    confidence: b.confidence,
                    role: Role::Other,
                }
            }));
        }
        if found.is_empty() {
            self.finish();
            return Ok(Outcome::NothingToHint);
        }

        // Best-ranked first, so they get the shortest labels.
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
        let labelled = Timestamp::now();

        self.vision.hints_shown();
        for &id in &order {
            let hints: Vec<Hint> = labels
                .iter()
                .zip(&elements)
                .filter(|(_, e)| e.monitor == id)
                .map(|(label, e)| Hint {
                    label: *label,
                    glyphs: glyphs(label, &printed),
                    anchor: Point::new(e.bounds.x, e.bounds.y),
                    target: e.bounds,
                })
                .collect();
            if !hints.is_empty() {
                self.parts.overlay.show(id, &hints)?;
            }
        }

        let hints = elements.len();
        let vision_hints = elements
            .iter()
            .filter(|e| e.source == Source::Vision)
            .count();
        let shown = Timestamp::now();
        // After the show, so it doesn't hold the hints back.
        let under = elements
            .iter()
            .map(|e| self.click_at(e).ok())
            .collect::<Option<Vec<GlobalPoint>>>()
            .and_then(|points| self.parts.a11y.under(&points))
            .filter(|u| u.len() == elements.len());
        let marked = Timestamp::now();
        self.state = State::Showing {
            labels,
            elements,
            typed: Vec::new(),
            under,
            printed,
        };
        self.last_invoke = Some(InvokeStats {
            at,
            started,
            snapshots: composed,
            vision,
            labelled,
            shown,
            marked,
            hints,
            vision_hints,
            vision_boxes,
            refresh,
            target,
            complete,
            oldest_snapshot,
        });
        let elapsed_us = u64::try_from(shown.duration_since(at).as_micros()).unwrap_or(u64::MAX);
        tracing::debug!(
            hints,
            vision_hints,
            monitor = target.0,
            elapsed_us,
            "hints shown"
        );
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

    /// The user's mouse at `at`: what it does may change what is under the
    /// hints, so they go. Not hints from a hotkey after it: the report was
    /// on its way from the hints before.
    fn mouse(&mut self, at: Timestamp) -> Outcome {
        let before = self.last_invoke.as_ref().is_some_and(|s| at < s.at);
        if !self.is_showing() || before {
            return Outcome::Ignored;
        }
        self.finish();
        Outcome::Mouse
    }

    fn key(&mut self, key: PhysicalKey, modifiers: Modifiers) -> Result<Outcome, EngineError> {
        let State::Showing {
            labels,
            elements,
            typed,
            under,
            ..
        } = &mut self.state
        else {
            return Ok(Outcome::Ignored);
        };

        match key {
            PhysicalKey::Escape => {
                self.finish();
                return Ok(Outcome::Cancelled);
            }
            // With nothing typed, Backspace has no key to take back, so it
            // cancels like Esc.
            PhysicalKey::Backspace if typed.is_empty() => {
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
                let then = under.as_ref().and_then(|u| u.get(i).copied());
                let action = self.config.actions.pick(modifiers);
                return self.act(element, action, then);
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

    /// Where a click on `e` goes, in global coordinates.
    fn click_at(&self, e: &Element) -> Result<GlobalPoint, EngineError> {
        self.monitors
            .iter()
            .find(|m| m.id == e.monitor)
            .map(|m| m.to_global(e.click_point))
            .ok_or(EngineError::UnknownMonitor(e.monitor))
    }

    /// Does `action` on `element`, unless something else is on top at its
    /// click point than `then`, what was there when the hints showed.
    fn act(
        &mut self,
        element: Element,
        action: Action,
        then: Option<Under>,
    ) -> Result<Outcome, EngineError> {
        self.last_target = Some(element);
        // Hide first so the target app sees its own window, not ours.
        self.finish();
        let at = self.click_at(&element)?;
        // Another window there, or the same one moved: the click would go to
        // whatever is there now.
        if let Some(then) = then
            && let Some(now) = self.parts.a11y.under(&[at])
            && now.first() != Some(&then)
        {
            return Ok(Outcome::Stale { at });
        }
        let back = (self.config.actions.restore_cursor && action != Action::Move)
            .then(|| self.parts.injector.cursor().ok())
            .flatten();
        self.parts.injector.move_to(at)?;
        match action {
            Action::Click => self.parts.injector.click(MouseButton::Left, 1)?,
            Action::RightClick => self.parts.injector.click(MouseButton::Right, 1)?,
            Action::DoubleClick => self.parts.injector.click(MouseButton::Left, 2)?,
            Action::Move => {}
        }
        if let Some(back) = back {
            self.parts.injector.move_to(back)?;
        }
        Ok(Outcome::Clicked {
            at,
            action,
            source: element.source,
        })
    }

    fn finish(&mut self) {
        self.parts.overlay.hide_all();
        self.vision.hints_hidden(Timestamp::now());
        self.parts.keyboard.set_grabbed(false);
        self.state = State::Idle;
    }
}

/// What each of `label`'s keys prints, from `printed`; `?` for a key it
/// doesn't hold, and past the label's end.
fn glyphs(label: &Label, printed: &[(PhysicalKey, char)]) -> [char; Label::MAX_LEN] {
    let mut out = ['?'; Label::MAX_LEN];
    for (slot, k) in out.iter_mut().zip(label.keys()) {
        if let Some(&(_, c)) = printed.iter().find(|(p, _)| p == k) {
            *slot = c;
        }
    }
    out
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
