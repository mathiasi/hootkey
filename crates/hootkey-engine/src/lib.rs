// SPDX-License-Identifier: GPL-3.0-or-later
//! The invoke path: hotkey → accessibility snapshot and vision → merge →
//! labels → overlay → typed keys → click.
//!
//! M0 runs it synchronously against the traits to prove they fit together.
//! M1 moves the overlay behind a command channel to its UI thread, and M2
//! merges in vision results: its background loop is in [`vision`], and
//! when it runs in [`power`].
//!
//! At the hotkey (PLAN.md, "Invoke path"), the monitors are put in the
//! order they get labels ([`choose`]): gaze's, when it is sure, else the
//! cursor's monitor first (M4's step 7). Vision is asked first, so its
//! worker reads the first of them, the target, while accessibility is
//! composed. Its boxes are taken at `vision_budget` from the hotkey, merged
//! with accessibility's elements per monitor ([`hootkey_core::merge`]), and
//! ranked with them. Hints never change once shown. On a monitor
//! accessibility has nothing for ([`Unavailable`]), all of it is a gap, so
//! vision's boxes are kept anywhere on it (D-077).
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

pub use hootkey_a11y::Unavailable;
use hootkey_a11y::{AccessibilityProvider, Under};
use hootkey_core::labels::{self, LabelError, Narrowed};
use hootkey_core::merge::{MergeRules, keep_vision};
use hootkey_core::{
    DEFAULT_ALPHABET, Element, GlobalPoint, Label, Modifiers, Monitor, MonitorId, PhysicalKey,
    Point, Rect, Role, Source, Timestamp, rank,
};
use hootkey_gaze::{GazeRead, GazeSource, MonitorOrder, NoEstimate};
use hootkey_input::{
    HookEvent, InputError, InputInjector, KeyboardGrab, KeyboardLayout, MouseButton,
};
use hootkey_overlay::{Hint, OverlayError, OverlayRenderer, Presented};
use hootkey_vision::{NoVision, Refresh, VisionProvider};

#[derive(Clone, Debug)]
pub struct Config {
    pub alphabet: Vec<PhysicalKey>,
    /// How long the hotkey path waits for an in-flight accessibility refresh.
    pub snapshot_budget: Duration,
    /// From the hotkey, how long vision may read, hash and search the
    /// target monitor before its boxes are taken.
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

/// What picked the monitor with the shortest labels (M4's step 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChosenBy {
    /// Gaze's estimate, fresh, sure, and for a monitor the engine has.
    Gaze,
    /// Without one, the monitor under the cursor.
    Cursor,
    /// With neither, the primary monitor, or the first if none is.
    Primary,
}

impl ChosenBy {
    /// Its name in `hootkey.log`. `invokes.jsonl` has the same one, from the
    /// app's `Chooser`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Gaze => "gaze",
            Self::Cursor => "cursor",
            Self::Primary => "primary",
        }
    }
}

/// The monitors in the order they get labels at one hotkey, what put the
/// first one first, and what gaze said (M4's step 7).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    /// The first gets the shortest labels. Gaze's every monitor, likeliest
    /// first; else the cursor's or the primary alone, with the rest after
    /// it as one group ([`rank::rank`]).
    pub order: MonitorOrder,
    pub by: ChosenBy,
    /// The monitor under the cursor, if any.
    pub cursor: Option<MonitorId>,
    /// Gaze's read at the hotkey.
    pub gaze: GazeRead,
}

impl Choice {
    /// The monitor with the shortest labels.
    pub fn target(&self) -> Option<MonitorId> {
        self.order.first()
    }

    /// Why gaze didn't choose, for the log: None when it did. Its estimate
    /// may have been usable but for a monitor the engine doesn't have.
    pub fn gaze_unused(&self) -> Option<&'static str> {
        if self.by == ChosenBy::Gaze {
            return None;
        }
        Some(
            self.gaze
                .why_none()
                .map_or("unknown monitor", NoEstimate::name),
        )
    }
}

/// Orders `monitors` for labels: gaze's estimate if it may be used and is
/// for one of them; else the cursor's monitor; else the primary. None
/// without monitors.
pub fn choose(monitors: &[Monitor], gaze: GazeRead, cursor: Option<GlobalPoint>) -> Option<Choice> {
    let known = |id: &MonitorId| monitors.iter().any(|m| m.id == *id);
    let under_cursor = cursor.and_then(|c| monitors.iter().find(|m| m.to_local(c).is_some()));
    let cursor_monitor = under_cursor.map(|m| m.id);
    let (order, by) = match gaze.estimate().filter(|e| known(&e.monitor)) {
        Some(e) => {
            let rest = e.order.as_slice().iter().copied();
            let order = std::iter::once(e.monitor).chain(rest.filter(known));
            (MonitorOrder::new(order), ChosenBy::Gaze)
        }
        None => match cursor_monitor {
            Some(id) => (MonitorOrder::new([id]), ChosenBy::Cursor),
            None => {
                let primary = monitors.iter().find(|m| m.primary).or(monitors.first())?;
                (MonitorOrder::new([primary.id]), ChosenBy::Primary)
            }
        },
    };
    Some(Choice {
        order,
        by,
        cursor: cursor_monitor,
        gaze,
    })
}

/// The monitors accessibility had nothing for at an invoke, and why, in
/// the invoke's order (D-077). Up to [`MonitorOrder::MAX`], as the choice
/// keeps; Copy, unlike a `Vec`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnavailableMonitors([Option<(MonitorId, Unavailable)>; MonitorOrder::MAX]);

impl UnavailableMonitors {
    /// Adds `monitor`, unless all the places are taken.
    pub fn push(&mut self, monitor: MonitorId, why: Unavailable) {
        if let Some(slot) = self.0.iter_mut().find(|s| s.is_none()) {
            *slot = Some((monitor, why));
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (MonitorId, Unavailable)> + '_ {
        self.0.iter().flatten().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0[0].is_none()
    }
}

/// When each step of the newest invoke finished, for the latency log.
#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// Elements that got no hint, ranked after all of `hints`: the alphabet
    /// has too few keys to label them ([`labels::capacity`]).
    pub left_out: usize,
    /// Of `hints`, those on vision's boxes.
    pub vision_hints: usize,
    /// Vision's boxes before the merge, over every monitor.
    pub vision_boxes: usize,
    /// Boxes vision left out, over every monitor: in tiles that changed
    /// since they were read, and found in a window no longer on top there
    /// (D-079).
    pub vision_dropped: usize,
    /// Of `vision_dropped`, those the merge would have made hints, whether
    /// or not the alphabet had labels left for them.
    pub vision_dropped_hints: usize,
    /// What vision's refresh of the target did, if it had one.
    pub refresh: Option<Refresh>,
    /// The monitor with the shortest labels, `choice`'s first.
    pub target: MonitorId,
    /// How the monitors were ordered for labels, and why.
    pub choice: Choice,
    /// No snapshot accessibility composed hit its time limit.
    pub composed_complete: bool,
    /// The monitors accessibility had nothing for, and why. Vision alone
    /// gave hints there, from all of each.
    pub unavailable: UnavailableMonitors,
    /// The oldest `taken_at` among the snapshots read.
    pub oldest_snapshot: Timestamp,
}

impl InvokeStats {
    /// Accessibility had every monitor, each snapshot complete.
    pub fn complete(&self) -> bool {
        self.composed_complete && self.unavailable.is_empty()
    }

    /// The first frame with this invoke's hints on the target monitor, of
    /// those the overlay `presented`. `None` when it had nothing to hint: it
    /// drew nothing, so a frame after it is an older invoke's, drawn late.
    pub fn first_frame(&self, presented: &[Presented]) -> Option<Presented> {
        if self.hints == 0 {
            return None;
        }
        presented
            .iter()
            .filter(|p| p.drawn && p.monitor == self.target && p.at >= self.labelled)
            .min_by_key(|p| p.at)
            .copied()
    }

    /// The monitors whose overlay couldn't draw this invoke's hints, of those
    /// that sent what became of the show in `presented`.
    pub fn undrawn(&self, presented: &[Presented]) -> Vec<MonitorId> {
        presented
            .iter()
            .filter(|p| !p.drawn && self.hints > 0 && p.at >= self.labelled)
            .map(|p| p.monitor)
            .collect()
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

/// A hint that is up.
struct ShownHint {
    label: Label,
    element: Element,
    /// What was on top at `element`'s click point once the hints showed;
    /// `None` if the provider can't tell.
    under: Option<Under>,
}

enum State {
    Idle,
    Showing {
        /// Best-ranked first.
        hints: Vec<ShownHint>,
        typed: Vec<PhysicalKey>,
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
    /// When the hook saw the newest hotkey handled here. A later one's grab
    /// isn't this engine's to end yet.
    hotkey: Timestamp,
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
            hotkey: Timestamp(0),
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
    /// on the overlays and grabs the keyboard while no hints are up, and an
    /// app that stops the hints stops the keyboard before the overlays go.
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

    /// The hints up now, best-ranked first: each label as it was drawn,
    /// and its element. Only those the keys typed so far still match, as
    /// the overlay shows; empty while none are up. For a dump of what the
    /// hints are on, which the user asks for.
    pub fn hints_up(&self) -> Vec<(String, Element)> {
        let State::Showing {
            hints,
            typed,
            printed,
        } = &self.state
        else {
            return Vec::new();
        };
        hints
            .iter()
            .filter(|h| h.label.starts_with(typed))
            .map(|h| {
                let text = glyphs(&h.label, printed)[..h.label.keys().len()]
                    .iter()
                    .collect();
                (text, h.element)
            })
            .collect()
    }

    pub fn handle(&mut self, event: HookEvent) -> Result<Outcome, EngineError> {
        let invoking = matches!(event, HookEvent::Hotkey { .. });
        let result = match event {
            HookEvent::Hotkey { at } => {
                self.hotkey = at;
                self.invoke(at)
            }
            HookEvent::Key(k) if k.down => self.key(k.key, k.modifiers),
            HookEvent::Key(_) => Ok(Outcome::Ignored),
            HookEvent::Mouse { at } => Ok(self.mouse(at)),
        };
        // A failed invoke must never leave the keyboard swallowing keys. A
        // failed action let go of it before it began, and a hotkey pressed
        // meanwhile may have grabbed it again since.
        if result.is_err() && (invoking || self.is_showing()) {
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
        let cursor = self.parts.injector.cursor().ok();
        let choice = choose(&self.monitors, self.parts.gaze.read(), cursor)
            .ok_or(EngineError::NoMonitors)?;
        let target = choice.target().ok_or(EngineError::NoMonitors)?;

        // Vision first, so its worker reads while accessibility is composed.
        // Only the target: the others give what they had. Nearest the
        // cursor first if it is there, else from the target's middle.
        let local = cursor.and_then(|c| {
            self.monitors
                .iter()
                .find(|m| m.id == target)
                .and_then(|m| m.to_local(c))
        });
        self.vision.refresh(
            target,
            local,
            at,
            at.saturating_add(self.config.vision_budget),
        );

        let deadline = at.saturating_add(self.config.snapshot_budget);
        // In the choice's order, so the target's hints are sent first; each
        // overlay draws on its own thread, so which screen shows them first
        // isn't settled here. The rest as the monitors are listed.
        let mut order: Vec<MonitorId> = self.monitors.iter().map(|m| m.id).collect();
        let ranked = choice.order;
        order.sort_by_key(|id| {
            ranked
                .as_slice()
                .iter()
                .position(|o| o == id)
                .unwrap_or(MonitorOrder::MAX)
        });

        let mut found = Vec::new();
        let mut snapshots = Vec::with_capacity(order.len());
        let mut composed_complete = true;
        let mut unavailable = UnavailableMonitors::default();
        let mut oldest_snapshot = started;
        for &id in &order {
            let snapshot = self.parts.a11y.snapshot(id, deadline);
            match &snapshot {
                Ok(s) => {
                    composed_complete &= s.complete;
                    oldest_snapshot = oldest_snapshot.min(s.taken_at);
                    found.extend(s.elements.iter().filter(|e| e.monitor == id).copied());
                }
                Err(why) => unavailable.push(id, *why),
            }
            snapshots.push(snapshot);
        }
        let composed = Timestamp::now();

        // The refreshed monitor's waits for its deadline; the rest don't.
        // Each leaves out what it found in windows that aren't there now.
        let seen: Vec<_> = order
            .iter()
            .zip(&snapshots)
            .map(|(&id, s)| {
                let now = s.as_ref().ok().and_then(|s| s.windows.as_ref());
                self.vision.snapshot(id, now)
            })
            .collect();
        let vision = Timestamp::now();
        let refresh = order
            .iter()
            .zip(&seen)
            .find_map(|(&id, v)| (id == target).then_some(v.refresh).flatten());
        let vision_boxes = seen.iter().map(|v| v.boxes.len()).sum();
        for ((&id, snapshot), v) in order.iter().zip(&snapshots).zip(&seen) {
            let kept = match snapshot {
                Ok(s) => keep_vision(&v.boxes, &s.gaps[..], &s.known, &self.config.merge),
                // Blind on all of it, as on a window never walked (D-077).
                Err(_) => keep_vision(&v.boxes, &[self.whole(id)?][..], &[], &self.config.merge),
            };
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
        // For the log only, so asked for when nothing waits for it any more.
        // What was left out is merged with the rest, whose places within the
        // limit it would have had to take. A monitor without a snapshot has
        // no windows to judge by, so nothing was left out there.
        let merge = self.config.merge;
        let dropped_hints = || -> usize {
            snapshots
                .iter()
                .zip(&seen)
                .filter(|(_, v)| !v.dropped.is_empty())
                .filter_map(|(s, v)| Some((s.as_ref().ok()?, v)))
                .map(|(s, v)| {
                    let all = [&v.boxes[..], &v.dropped[..]].concat();
                    let kept = keep_vision(&all, &s.gaps[..], &s.known, &merge);
                    kept.into_iter().filter(|&i| i >= v.boxes.len()).count()
                })
                .sum()
        };
        // Labelling, the show and the marks come after: until they run,
        // each took no time and gave no hints.
        let mut stats = InvokeStats {
            at,
            started,
            snapshots: composed,
            vision,
            labelled: vision,
            shown: vision,
            marked: vision,
            hints: 0,
            left_out: 0,
            vision_hints: 0,
            vision_boxes,
            vision_dropped: seen.iter().map(|v| v.dropped.len()).sum(),
            vision_dropped_hints: 0,
            refresh,
            target,
            choice,
            composed_complete,
            unavailable,
            oldest_snapshot,
        };
        if found.is_empty() {
            // Logged too, so a press that showed nothing says why (D-077).
            stats.vision_dropped_hints = dropped_hints();
            self.last_invoke = Some(stats);
            self.finish();
            return Ok(Outcome::NothingToHint);
        }

        // Best-ranked first, so they get the shortest labels, and the last
        // get none when the alphabet is too short to label them all.
        let ranking = rank::rank(&found, &self.monitors, ranked.as_slice(), cursor);
        let alphabet = &self.config.alphabet;
        let labels = labels::assign(ranking.len().min(labels::capacity(alphabet)), alphabet)?;
        let left_out = ranking.len() - labels.len();
        let mut shown_hints: Vec<ShownHint> = labels
            .into_iter()
            .zip(ranking)
            .map(|(label, i)| ShownHint {
                label,
                element: found[i],
                under: None,
            })
            .collect();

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
            let hints: Vec<Hint> = shown_hints
                .iter()
                .filter(|h| h.element.monitor == id)
                .map(|h| Hint {
                    label: h.label,
                    glyphs: glyphs(&h.label, &printed),
                    anchor: Point::new(h.element.bounds.x, h.element.bounds.y),
                    target: h.element.bounds,
                })
                .collect();
            if !hints.is_empty() {
                self.parts.overlay.show(id, &hints)?;
            }
        }

        let hints = shown_hints.len();
        let vision_hints = shown_hints
            .iter()
            .filter(|h| h.element.source == Source::Vision)
            .count();
        let shown = Timestamp::now();
        // After the show, so it doesn't hold the hints back.
        let under = shown_hints
            .iter()
            .map(|h| self.click_at(&h.element).ok())
            .collect::<Option<Vec<GlobalPoint>>>()
            .and_then(|points| self.parts.a11y.under(&points));
        for (hint, under) in shown_hints.iter_mut().zip(under.into_iter().flatten()) {
            hint.under = Some(under);
        }
        let marked = Timestamp::now();
        self.state = State::Showing {
            hints: shown_hints,
            typed: Vec::new(),
            printed,
        };
        stats.labelled = labelled;
        stats.shown = shown;
        stats.marked = marked;
        stats.hints = hints;
        stats.left_out = left_out;
        stats.vision_hints = vision_hints;
        stats.vision_dropped_hints = dropped_hints();
        self.last_invoke = Some(stats);
        let elapsed_us = u64::try_from(shown.duration_since(at).as_micros()).unwrap_or(u64::MAX);
        tracing::debug!(
            hints,
            vision_hints,
            monitor = target.0,
            by = choice.by.name(),
            elapsed_us,
            "hints shown"
        );
        if left_out > 0 {
            tracing::info!(
                left_out,
                hints,
                label_keys = self.config.alphabet.len(),
                "too few label keys for every element: the last-ranked got no hint"
            );
        }
        Ok(Outcome::Shown { hints, target })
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
        let State::Showing { hints, typed, .. } = &mut self.state else {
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

        let remaining = match labels::narrow(hints.iter().map(|h| &h.label), typed) {
            Narrowed::Exact(i) => {
                let ShownHint { element, under, .. } = hints[i];
                let action = self.config.actions.pick(modifiers);
                return self.act(element, action, under);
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

    /// All of `monitor`, in its own physical pixels (D-001).
    fn whole(&self, monitor: MonitorId) -> Result<Rect, EngineError> {
        self.monitors
            .iter()
            .find(|m| m.id == monitor)
            .map(|m| Rect::new(0, 0, m.size_px.0, m.size_px.1))
            .ok_or(EngineError::UnknownMonitor(monitor))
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
        // A move that fails gives no click, which could land anywhere.
        self.parts.injector.move_to(at)?;
        match action {
            Action::Click => self.parts.injector.click(MouseButton::Left, 1)?,
            Action::RightClick => self.parts.injector.click(MouseButton::Right, 1)?,
            Action::DoubleClick => self.parts.injector.click(MouseButton::Left, 2)?,
            Action::Move => {}
        }
        // The action is done, wherever the cursor is now.
        if let Some(back) = back
            && let Err(e) = self.parts.injector.move_to(back)
        {
            tracing::warn!("the cursor wasn't put back after the click: {e}");
        }
        Ok(Outcome::Clicked {
            at,
            action,
            source: element.source,
        })
    }
}

/// Taking the hints down needs only the overlay and the keyboard.
impl<A, I, O: OverlayRenderer, K: KeyboardGrab, G, L> Engine<A, I, O, K, G, L> {
    pub fn is_showing(&self) -> bool {
        matches!(self.state, State::Showing { .. })
    }

    /// Hides the hints and releases the keyboard, as Esc does, unless the
    /// hotkey has been pressed again since the last one handled.
    pub fn cancel(&mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        self.parts.overlay.hide_all();
        self.vision.hints_hidden(Timestamp::now());
        // A hotkey pressed since, whose report still waits, has grabbed for
        // hints of its own.
        self.parts.keyboard.end_grab(self.hotkey);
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

#[cfg(test)]
mod tests {
    use hootkey_gaze::{GazeEstimate, GazeStatus, Newest};

    use super::*;

    /// The desk: the laptop on the left, the primary, and the right.
    fn desk() -> Vec<Monitor> {
        let m = |id: u32, x: f64| Monitor {
            id: MonitorId(id),
            name: format!(r"\\.\DISPLAY{id}"),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary: x == 0.0,
        };
        vec![m(1, -2560.0), m(6, 0.0), m(5, 2560.0)]
    }

    fn ids(v: &[u32]) -> Vec<MonitorId> {
        v.iter().map(|&i| MonitorId(i)).collect()
    }

    fn read(order: &[u32], usable: bool) -> GazeRead {
        let at = Timestamp::now();
        let e = GazeEstimate {
            monitor: MonitorId(order[0]),
            confidence: 0.9,
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            at,
            order: MonitorOrder::new(ids(order)),
        };
        GazeRead {
            at,
            status: GazeStatus::Tracking,
            newest: if usable {
                Newest::Usable(e)
            } else {
                Newest::Refused(e)
            },
        }
    }

    const ON_THE_RIGHT: Option<GlobalPoint> = Some(GlobalPoint {
        x: 3000.0,
        y: 100.0,
    });

    #[test]
    fn unavailable_monitors_keep_their_order_and_the_first_eight() {
        let mut u = UnavailableMonitors::default();
        assert!(u.is_empty());
        for id in 1..=9 {
            u.push(MonitorId(id), Unavailable::NoWindowList);
        }
        assert!(!u.is_empty());
        let kept: Vec<u32> = u.iter().map(|(id, _)| id.0).collect();
        assert_eq!(kept, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_sure_gaze_orders_every_monitor() {
        let c = choose(&desk(), read(&[1, 6, 5], true), ON_THE_RIGHT).unwrap();
        assert_eq!((c.by, c.cursor), (ChosenBy::Gaze, Some(MonitorId(5))));
        assert_eq!(c.order.as_slice(), ids(&[1, 6, 5]));
        assert_eq!(c.target(), Some(MonitorId(1)));
        assert_eq!(c.gaze_unused(), None);
        // Monitors gaze knows and the engine doesn't are left out.
        let c = choose(&desk(), read(&[6, 9, 1], true), ON_THE_RIGHT).unwrap();
        assert_eq!(c.order.as_slice(), ids(&[6, 1]));
    }

    #[test]
    fn without_a_sure_gaze_the_cursors_monitor_goes_first() {
        let c = choose(&desk(), read(&[1, 6, 5], false), ON_THE_RIGHT).unwrap();
        assert_eq!((c.by, c.target()), (ChosenBy::Cursor, Some(MonitorId(5))));
        assert_eq!(c.order.as_slice(), ids(&[5]));
        assert_eq!(c.gaze_unused(), Some("unsure"));
        let c = choose(&desk(), read(&[9, 6], true), ON_THE_RIGHT).unwrap();
        assert_eq!(c.by, ChosenBy::Cursor);
        assert_eq!(c.gaze_unused(), Some("unknown monitor"));
        let c = choose(&desk(), GazeRead::off(Timestamp::now()), ON_THE_RIGHT).unwrap();
        assert_eq!((c.by, c.gaze_unused()), (ChosenBy::Cursor, Some("off")));
    }

    #[test]
    fn without_a_cursor_on_a_monitor_the_primary_goes_first() {
        let off = GazeRead::off(Timestamp::now());
        let away = Some(GlobalPoint::new(-9000.0, 0.0));
        for cursor in [None, away] {
            let c = choose(&desk(), off, cursor).unwrap();
            assert_eq!((c.by, c.cursor), (ChosenBy::Primary, None));
            assert_eq!(c.order.as_slice(), ids(&[6]));
        }
        // With no primary, the first.
        let mut desk = desk();
        desk[1].primary = false;
        let c = choose(&desk, off, None).unwrap();
        assert_eq!(c.target(), Some(MonitorId(1)));
        assert!(choose(&[], off, None).is_none());
        assert_eq!(ChosenBy::Primary.name(), "primary");
    }
}
