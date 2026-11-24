// SPDX-License-Identifier: GPL-3.0-or-later
//! The worker thread: lists the windows, decides what to walk, walks it,
//! and stores the snapshots the hotkey path composes.

#![allow(unsafe_code, reason = "COM for the worker thread")]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use hootkey_core::{MonitorId, Timestamp};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use super::desk::{self, Key};
use super::events::{self as ev, RawEvent};
use super::uia::{Query, WalkError};
use super::{Config, Msg, Shared, State, WalkOutcome, WalkReport, lock};
use crate::A11yEvent;
use crate::clickable::{Item, clickable};
use crate::compose::WindowSnapshot;
use crate::geom::ScreenRect;
use crate::schedule::{Scheduler, Started};
use crate::visibility::visible_windows;

/// Chromium and Electron top-level windows: their first query returns a
/// skeleton, so they are walked twice when first seen (D-013).
const CHROMIUM_CLASS: &str = "Chrome_WidgetWin_1";
/// After an event that may change which windows can be seen, the list is
/// read again this soon, so a burst of events costs one listing...
const RELIST_SOON: Duration = Duration::from_millis(30);
/// ...and never more often than this.
const RELIST_MIN_GAP: Duration = Duration::from_millis(50);
/// Messages handled before the worker looks at its schedule again.
const DRAIN_MAX: usize = 10_000;

pub(super) fn run(
    shared: Arc<Shared>,
    rx: Receiver<Msg>,
    config: Config,
    ready: Sender<Result<(), String>>,
) {
    // SAFETY: COM for this thread, as MTA, before any UIA object exists.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com.is_err() {
        let _ = ready.send(Err(format!("CoInitializeEx: {com:?}")));
        return;
    }
    match Query::new(config.connection_timeout, config.transaction_timeout) {
        Ok(query) => {
            let _ = ready.send(Ok(()));
            Worker::new(shared, config, query).run(&rx);
        }
        Err(e) => {
            let _ = ready.send(Err(e));
        }
    }
    // SAFETY: balances CoInitializeEx; every UIA object is gone by now.
    unsafe { CoUninitialize() };
}

/// What the worker knows about a top-level window it has listed.
struct Window {
    exe: Arc<str>,
    class: Arc<str>,
    rect: ScreenRect,
    /// In the newest listing (shown, not minimised, not cloaked).
    listed: bool,
}

struct Worker {
    shared: Arc<Shared>,
    config: Config,
    query: Query,
    sched: Scheduler<Key>,
    windows: HashMap<Key, Window>,
    relist_due: Option<Timestamp>,
    last_list: Option<Timestamp>,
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
            match rx.recv_timeout(wake.duration_since(now)) {
                Ok(msg) => {
                    if !self.handle(msg) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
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
            if periodic_due || self.relist_due.is_some_and(|t| now >= t) {
                self.relist(now);
            }
            if let Some(k) = self.sched.next(Timestamp::now()) {
                self.walk(k);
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
        let window_changed = e.top_level
            && matches!(
                e.event,
                ev::OBJECT_SHOW
                    | ev::OBJECT_HIDE
                    | ev::OBJECT_LOCATIONCHANGE
                    | ev::OBJECT_CLOAKED
                    | ev::OBJECT_UNCLOAKED
            );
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
            self.sched.event(e.root, e.at);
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
        let monitors: Vec<ScreenRect> = lock(&self.shared.state)
            .monitors
            .iter()
            .map(|m| m.rect)
            .collect();
        let rects: Vec<ScreenRect> = listed.iter().map(|w| w.rect).collect();
        let visible = visible_windows(&rects, &monitors);

        for w in self.windows.values_mut() {
            w.listed = false;
        }
        for (w, visible) in listed.iter().zip(visible) {
            if let Some(known) = self.windows.get_mut(&w.key) {
                if !known.rect.same_size(&w.rect) {
                    self.sched.event(w.key, now);
                }
                known.rect = w.rect;
                known.listed = true;
            } else {
                let class = desk::class_of(w.key);
                let repeats = u8::from(class == CHROMIUM_CLASS);
                let window = Window {
                    exe: desk::exe_of(w.key).into(),
                    class: class.into(),
                    rect: w.rect,
                    listed: true,
                };
                self.windows.insert(w.key, window);
                self.sched.add(w.key, now, repeats);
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
        lock(&self.shared.state).snapshots.remove(&k);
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
            self.sched.finished(k, false);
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
        let result = self.query.walk(desk::hwnd(k));
        let gone = matches!(result, Err(WalkError::Failed(_))) && !desk::exists(k);

        let mut state = lock(&self.shared.state);
        state.walking = None;
        let outcome = match result {
            Ok(raw) => {
                let items = clickable(&raw, rect);
                let n = items.len();
                let changed = state
                    .snapshots
                    .get(&k)
                    .map_or(n, |old| changed_count(&old.items, &items));
                let snapshot = WindowSnapshot {
                    rect,
                    items,
                    taken_at: started,
                    complete: true,
                };
                state.snapshots.insert(k, Arc::new(snapshot));
                state.generation += 1;
                Ok((raw.len(), n, changed))
            }
            Err(_) if gone => {
                state.snapshots.remove(&k);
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
                self.sched.finished(k, true);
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
                self.sched.finished(k, false);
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

/// How many items appeared, moved or went.
fn changed_count(old: &[Item], new: &[Item]) -> usize {
    let old: HashSet<&Item> = old.iter().collect();
    let new: HashSet<&Item> = new.iter().collect();
    old.symmetric_difference(&new).count()
}
