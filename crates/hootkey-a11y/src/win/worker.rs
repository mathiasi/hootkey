// SPDX-License-Identifier: GPL-3.0-or-later
//! The worker thread: lists the windows, decides what to walk, walks it,
//! and stores the snapshots the hotkey path composes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use hootkey_core::{MonitorId, Timestamp, lock};

use super::desk::{self, Key};
use super::events::{self as ev, RawEvent};
use super::uia::{Com, Query, WalkError};
use super::{Config, Msg, Shared, State, WalkOutcome, WalkReport};
use crate::A11yEvent;
use crate::clickable::{Item, clickable};
use crate::compose::WindowSnapshot;
use crate::geom::ScreenRect;
use crate::known::known;
use crate::schedule::{Scheduler, Started, Walked};
use crate::visibility::visible_windows;

/// A window seen for the first time is walked again without an event, half a
/// second apart, until two walks agree, but no more than this many times.
/// Task View's thumbnails slide and grow into place as it opens, and a walk
/// in the middle of that was often its last (D-080). Chromium and Electron
/// windows need it too: their first query returns a skeleton (D-013).
const OPENING_REPEATS: u8 = 3;
/// After an event that may change which windows can be seen, the list is
/// read again this soon, so a burst of events costs one listing...
const RELIST_SOON: Duration = Duration::from_millis(30);
/// ...and never more often than this.
const RELIST_MIN_GAP: Duration = Duration::from_millis(50);
/// Messages handled before the worker looks at its schedule again.
const DRAIN_MAX: usize = 10_000;
/// How often the worker logs what woke it and where its time went.
const ACTIVITY_EVERY: Duration = Duration::from_secs(60);
/// The event sources named in that log line.
const ACTIVITY_SOURCES: usize = 5;

pub(super) fn run(
    shared: Arc<Shared>,
    rx: Receiver<Msg>,
    config: Config,
    ready: Sender<Result<(), String>>,
) {
    // Outlives every UIA object below.
    let _com = match Com::start() {
        Ok(com) => com,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    match Query::new(config.connection_timeout, config.transaction_timeout) {
        Ok(query) => {
            let _ = ready.send(Ok(()));
            Worker::new(shared, config, query).run(&rx);
        }
        Err(e) => {
            let _ = ready.send(Err(e));
        }
    }
}

/// What the worker knows about a top-level window it has listed.
struct Window {
    exe: Arc<str>,
    class: Arc<str>,
    rect: ScreenRect,
    /// In the newest listing (shown, not minimised, not cloaked).
    listed: bool,
}

/// What woke the worker and where its time went, since the last log line:
/// for the idle cost, which walks alone don't explain (docs/PLAN.md).
#[derive(Default)]
struct Activity {
    wakeups: u32,
    timeouts: u32,
    events: u32,
    /// Events from windows that can't be walked now: minimised, cloaked,
    /// covered, or never listed. Most of their content events are held back
    /// before they get here; the log line counts those as `held`.
    unseen_events: u32,
    /// Reported moves of top-level windows that led to no listing.
    moves_ignored: u32,
    relists: u32,
    relist_time: Duration,
    walk_calls: u32,
    walk_time: Duration,
    /// The rest of the time between waits: messages and the schedule.
    other_time: Duration,
    /// Events per app, event kind, and whether the window was unseen.
    sources: HashMap<(Arc<str>, u32, bool), u32>,
    /// The apps of windows that were never listed, each looked up once a
    /// minute.
    unlisted: HashMap<Key, Arc<str>>,
}

impl Activity {
    fn log(&self, held: u32) {
        let ms = |d: Duration| format!("{:.1}", d.as_secs_f64() * 1000.0);
        let mut sources: Vec<_> = self.sources.iter().collect();
        sources.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let top = sources
            .iter()
            .take(ACTIVITY_SOURCES)
            .map(|((exe, kind, unseen), n)| {
                let unseen = if *unseen { " unseen" } else { "" };
                format!("{exe} 0x{kind:04X} x{n}{unseen}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        tracing::info!(
            wakeups = self.wakeups,
            timeouts = self.timeouts,
            events = self.events,
            unseen_events = self.unseen_events,
            held,
            moves_ignored = self.moves_ignored,
            relists = self.relists,
            relist_ms = ms(self.relist_time),
            walk_calls = self.walk_calls,
            walk_ms = ms(self.walk_time),
            other_ms = ms(self.other_time),
            top = %top,
            "worker in the last minute"
        );
    }
}

struct Worker {
    shared: Arc<Shared>,
    config: Config,
    query: Query,
    sched: Scheduler<Key>,
    windows: HashMap<Key, Window>,
    relist_due: Option<Timestamp>,
    last_list: Option<Timestamp>,
    activity: Activity,
    activity_since: Instant,
}

impl Worker {
    fn new(shared: Arc<Shared>, config: Config, query: Query) -> Self {
        Self {
            sched: Scheduler::new(config.policy),
            shared,
            config,
            query,
            windows: HashMap::new(),
            relist_due: None,
            last_list: None,
            activity: Activity::default(),
            activity_since: Instant::now(),
        }
    }

    fn run(&mut self, rx: &Receiver<Msg>) {
        loop {
            let now = Timestamp::now();
            let periodic = self
                .last_list
                .map_or(now, |t| t.saturating_add(self.config.relist_every));
            let wake = [self.sched.next_wake(), self.relist_due, Some(periodic)]
                .into_iter()
                .flatten()
                .min()
                .unwrap_or(periodic);
            let got = rx.recv_timeout(wake.duration_since(now));
            let woke = Instant::now();
            self.activity.wakeups += 1;
            match got {
                Ok(msg) => {
                    if !self.handle(msg) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.activity.timeouts += 1,
                Err(RecvTimeoutError::Disconnected) => return,
            }
            for msg in rx.try_iter().take(DRAIN_MAX) {
                if !self.handle(msg) {
                    return;
                }
            }

            let now = Timestamp::now();
            let periodic_due = self
                .last_list
                .is_none_or(|t| now >= t.saturating_add(self.config.relist_every));
            let mut timed = Duration::ZERO;
            if periodic_due || self.relist_due.is_some_and(|t| now >= t) {
                let t = Instant::now();
                self.relist(now);
                let took = t.elapsed();
                self.activity.relists += 1;
                self.activity.relist_time += took;
                timed += took;
            }
            if let Some(k) = self.sched.next(Timestamp::now()) {
                let t = Instant::now();
                self.walk(k);
                let took = t.elapsed();
                self.activity.walk_calls += 1;
                self.activity.walk_time += took;
                timed += took;
            }
            self.activity.other_time += woke.elapsed().saturating_sub(timed);
            if self.activity_since.elapsed() >= ACTIVITY_EVERY {
                std::mem::take(&mut self.activity).log(self.shared.filter.take_held());
                self.activity_since = Instant::now();
            }
        }
    }

    /// False when the worker should stop.
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Stop => return false,
            Msg::Relist => self.relist_soon(Timestamp::now()),
            Msg::Invalidate(monitor) => self.invalidate(monitor),
            Msg::Event(e) => self.event(e),
            #[cfg(test)]
            Msg::Panic { walking } => {
                if walking {
                    lock(&self.shared.state).walking = desk::foreground();
                }
                panic!("the test's panic");
            }
        }
        true
    }

    fn relist_soon(&mut self, at: Timestamp) {
        let earliest = self
            .last_list
            .map_or(at, |t| t.saturating_add(RELIST_MIN_GAP));
        let due = at.saturating_add(RELIST_SOON).max(earliest);
        self.relist_due = Some(self.relist_due.map_or(due, |d| d.min(due)));
    }

    fn event(&mut self, e: RawEvent) {
        let unseen = !self.sched.is_visible(e.root);
        let exe = match self.windows.get(&e.root) {
            Some(w) => w.exe.clone(),
            None => self
                .activity
                .unlisted
                .entry(e.root)
                .or_insert_with(|| desk::exe_of(e.root).into())
                .clone(),
        };
        self.activity.events += 1;
        self.activity.unseen_events += u32::from(unseen);
        *self
            .activity
            .sources
            .entry((exe, e.event, unseen))
            .or_default() += 1;
        match e.event {
            ev::SYSTEM_FOREGROUND => {
                self.sched.set_foreground(Some(e.root));
                self.shared.emit(A11yEvent::ForegroundChanged);
            }
            ev::OBJECT_FOCUS => self.shared.emit(A11yEvent::FocusChanged),
            _ => {}
        }
        if e.top_level && e.event == ev::OBJECT_DESTROY {
            self.forget(e.root);
            self.relist_soon(e.at);
            return;
        }
        let window_changed = changes_listing(&e, || self.move_matters(e.root));
        if e.top_level && e.event == ev::OBJECT_LOCATIONCHANGE && !window_changed {
            self.activity.moves_ignored += 1;
        }
        if window_changed
            || matches!(
                e.event,
                ev::SYSTEM_FOREGROUND
                    | ev::SYSTEM_MENUPOPUPSTART
                    | ev::SYSTEM_MENUPOPUPEND
                    | ev::SYSTEM_MOVESIZEEND
                    | ev::SYSTEM_MINIMIZESTART
                    | ev::SYSTEM_MINIMIZEEND
            )
        {
            self.relist_soon(e.at);
        }
        // A window that only moved keeps its layout; the listing notices a
        // change of size and asks for a walk then.
        if !(e.top_level && e.event == ev::OBJECT_LOCATIONCHANGE) {
            self.sched.event(e.root, e.event, e.at);
        }
    }

    /// Whether a reported move of `k` can change the listing: it is in the
    /// newest listing, somewhere else now, or it isn't and would be in the
    /// next. Qt redraws a layered window with `UpdateLayeredWindow`, which
    /// reports a move each time, also when the window stays put.
    fn move_matters(&self, k: Key) -> bool {
        match self.windows.get(&k) {
            Some(w) if w.listed => desk::window_rect(k) != Some(w.rect),
            _ => desk::is_listable(k),
        }
    }

    fn invalidate(&mut self, monitor: Option<MonitorId>) {
        let now = Timestamp::now();
        let area = match monitor {
            None => None,
            Some(id) => {
                let state = lock(&self.shared.state);
                match state.monitors.iter().find(|m| m.id == id) {
                    Some(m) => Some(m.rect),
                    None => return,
                }
            }
        };
        for (&k, w) in &self.windows {
            if w.listed && area.is_none_or(|a| a.overlaps(&w.rect)) {
                self.sched.request(k, now);
            }
        }
    }

    fn relist(&mut self, now: Timestamp) {
        let listed = desk::list();
        let monitors: Vec<ScreenRect> = {
            let mut state = lock(&self.shared.state);
            if *state.listing != listed {
                state.listing = Arc::new(listed.clone());
                state.layout += 1;
            }
            state.monitors.iter().map(|m| m.rect).collect()
        };
        let rects: Vec<ScreenRect> = listed.iter().map(|w| w.rect).collect();
        let visible = visible_windows(&rects, &monitors);

        for w in self.windows.values_mut() {
            w.listed = false;
        }
        let seen: HashSet<Key> = listed
            .iter()
            .zip(&visible)
            .filter(|&(_, &v)| v)
            .map(|(w, _)| w.key)
            .collect();
        self.shared.filter.set_seen(seen);
        for (w, visible) in listed.iter().zip(visible) {
            if let Some(known) = self.windows.get_mut(&w.key) {
                if !known.rect.same_size(&w.rect) {
                    self.sched.resized(w.key, now);
                }
                if known.rect != w.rect {
                    self.sched.moved(w.key, now);
                }
                known.rect = w.rect;
                known.listed = true;
            } else {
                let window = Window {
                    exe: desk::exe_of(w.key).into(),
                    class: desk::class_of(w.key).into(),
                    rect: w.rect,
                    listed: true,
                };
                self.windows.insert(w.key, window);
                self.sched.add(w.key, now, OPENING_REPEATS);
            }
            self.sched.set_visible(w.key, visible);
        }
        let unlisted: Vec<Key> = self
            .windows
            .iter()
            .filter(|(_, w)| !w.listed)
            .map(|(&k, _)| k)
            .collect();
        for k in unlisted {
            // Minimised or cloaked windows keep their snapshot for when
            // they come back; closed ones are forgotten.
            self.sched.set_visible(k, false);
            if !desk::exists(k) {
                self.forget(k);
            }
        }
        self.sched.set_foreground(desk::foreground());
        self.last_list = Some(now);
        self.relist_due = None;
    }

    fn forget(&mut self, k: Key) {
        self.windows.remove(&k);
        self.sched.remove(k);
        let mut state = lock(&self.shared.state);
        if state.snapshots.remove(&k).is_some() {
            state.changes += 1;
        }
    }

    /// The only monitor `rect` is on, if it is on exactly one.
    fn monitor_of(&self, rect: &ScreenRect) -> Option<MonitorId> {
        let state = lock(&self.shared.state);
        let mut on = state.monitors.iter().filter(|m| m.rect.overlaps(rect));
        match (on.next(), on.next()) {
            (Some(m), None) => Some(m.id),
            _ => None,
        }
    }

    fn walk(&mut self, k: Key) {
        let Some(window) = self.windows.get(&k) else {
            self.sched.remove(k);
            return;
        };
        let (exe, class) = (window.exe.clone(), window.class.clone());
        let started = Timestamp::now();
        let Some(why) = self.sched.started(k, started) else {
            return;
        };
        let t = Instant::now();
        let walks = self.config.walks.clone();
        let report = |outcome, elements, clickable, changed| {
            let report = WalkReport {
                exe: exe.clone(),
                class: class.clone(),
                reason: why.reason,
                events: why.events,
                started,
                duration: t.elapsed(),
                outcome,
                elements,
                clickable,
                changed,
            };
            log(&report, &why);
            if let Some(tx) = &walks {
                let _ = tx.send(report);
            }
        };

        if desk::is_hung(k) {
            self.sched.finished(k, Walked::Failed);
            mark_incomplete(&mut lock(&self.shared.state), k);
            report(WalkOutcome::Hung, 0, 0, 0);
            return;
        }
        let Some(rect) = desk::window_rect(k) else {
            self.forget(k);
            report(WalkOutcome::Gone, 0, 0, 0);
            return;
        };

        lock(&self.shared.state).walking = Some(k);
        let result = self.query.walk(desk::hwnd(k), rect);
        let gone = matches!(result, Err(WalkError::Failed(_))) && !desk::exists(k);
        // Then some of what was found can already be where the window is
        // now, and compose would move that along with it a second time. The
        // older snapshot's elements were all read in one place. Compose moves
        // nothing in a window whose size changed, and the listing asks for
        // another walk of it.
        let moved = result.is_ok() && desk::window_rect(k).is_some_and(|now| rect.moved_to(&now));

        let mut state = lock(&self.shared.state);
        state.walking = None;
        let outcome = match result {
            Ok(_) if moved => {
                mark_incomplete(&mut state, k);
                Err(WalkOutcome::Moved)
            }
            Ok(raw) => {
                let items = clickable(&raw, rect);
                let known = known(&raw, rect);
                let n = items.len();
                let (changed, same_known) = state.snapshots.get(&k).map_or((n, false), |old| {
                    (changed_count(&old.items, &items), old.known == known)
                });
                if changed > 0 || !same_known {
                    state.changes += 1;
                }
                let snapshot = WindowSnapshot {
                    rect,
                    items,
                    known,
                    taken_at: started,
                    complete: true,
                };
                state.snapshots.insert(k, Arc::new(snapshot));
                state.generation += 1;
                Ok((raw.len(), n, changed))
            }
            Err(_) if gone => {
                if state.snapshots.remove(&k).is_some() {
                    state.changes += 1;
                }
                Err(WalkOutcome::Gone)
            }
            Err(e) => {
                mark_incomplete(&mut state, k);
                if let WalkError::Failed(message) = &e {
                    tracing::debug!(exe = %exe, class = %class, %message, "UIA walk failed");
                }
                Err(match e {
                    WalkError::Timeout => WalkOutcome::Timeout,
                    WalkError::Failed(_) => WalkOutcome::Failed,
                })
            }
        };
        drop(state);
        self.shared.walked.notify_all();

        match outcome {
            Ok((elements, n, changed)) => {
                let how = if changed > 0 {
                    Walked::Changed
                } else {
                    Walked::Same
                };
                self.sched.finished(k, how);
                if changed > 0 {
                    let monitor = self.monitor_of(&rect);
                    self.shared.emit(A11yEvent::StructureChanged { monitor });
                }
                report(WalkOutcome::Ok, elements, n, changed);
            }
            Err(WalkOutcome::Gone) => {
                self.windows.remove(&k);
                self.sched.remove(k);
                report(WalkOutcome::Gone, 0, 0, 0);
            }
            Err(outcome) => {
                let how = if outcome == WalkOutcome::Moved {
                    Walked::Moved
                } else {
                    Walked::Failed
                };
                self.sched.finished(k, how);
                report(outcome, 0, 0, 0);
            }
        }
    }
}

fn log(r: &WalkReport, why: &Started) {
    let ms = r.duration.as_secs_f64() * 1000.0;
    if matches!(r.outcome, WalkOutcome::Timeout | WalkOutcome::Hung) {
        tracing::warn!(exe = %r.exe, class = %r.class, ms, outcome = ?r.outcome, "UIA walk gave up");
    } else {
        tracing::debug!(
            exe = %r.exe,
            class = %r.class,
            reason = ?why.reason,
            events = why.events,
            ms,
            outcome = ?r.outcome,
            elements = r.elements,
            clickable = r.clickable,
            changed = r.changed,
            "walked"
        );
    }
}

/// Whether an event about a top-level window can change which windows are
/// seen, so that the list is read again. A reported move only can if
/// `move_matters`: a launcher's layered window reported moves 30 times a
/// second for minutes, and with a listing after each that took 0.6% of a
/// core (docs/PLAN.md, M2 step 1).
fn changes_listing(e: &RawEvent, move_matters: impl FnOnce() -> bool) -> bool {
    if !e.top_level {
        return false;
    }
    match e.event {
        ev::OBJECT_LOCATIONCHANGE => move_matters(),
        ev::OBJECT_SHOW | ev::OBJECT_HIDE | ev::OBJECT_CLOAKED | ev::OBJECT_UNCLOAKED => true,
        _ => false,
    }
}

/// The window keeps its older elements, marked as not current.
fn mark_incomplete(state: &mut State, k: Key) {
    if let Some(s) = state.snapshots.get_mut(&k)
        && s.complete
    {
        let mut older = WindowSnapshot::clone(s);
        older.complete = false;
        *s = Arc::new(older);
    }
}

/// How many items appeared or went; one that changed, as by moving, counts
/// as both.
fn changed_count(old: &[Item], new: &[Item]) -> usize {
    let old: HashSet<&Item> = old.iter().collect();
    let new: HashSet<&Item> = new.iter().collect();
    old.symmetric_difference(&new).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top_level(event: u32) -> RawEvent {
        RawEvent {
            event,
            root: 1,
            top_level: true,
            at: Timestamp(0),
        }
    }

    #[test]
    fn a_move_that_changes_nothing_is_no_reason_to_list_again() {
        let e = top_level(ev::OBJECT_LOCATIONCHANGE);
        assert!(!changes_listing(&e, || false));
        assert!(changes_listing(&e, || true));
    }

    #[test]
    fn showing_hiding_and_cloaking_always_are() {
        for event in [
            ev::OBJECT_SHOW,
            ev::OBJECT_HIDE,
            ev::OBJECT_CLOAKED,
            ev::OBJECT_UNCLOAKED,
        ] {
            assert!(
                changes_listing(&top_level(event), || panic!("not asked")),
                "{event:#x}"
            );
        }
    }

    #[test]
    fn events_inside_a_window_are_not() {
        let e = RawEvent {
            top_level: false,
            ..top_level(ev::OBJECT_SHOW)
        };
        assert!(!changes_listing(&e, || true));
        assert!(!changes_listing(&top_level(ev::OBJECT_FOCUS), || true));
    }
}
