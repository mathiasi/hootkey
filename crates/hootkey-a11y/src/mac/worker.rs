// SPDX-License-Identifier: GPL-3.0-or-later
//! The worker thread: lists the windows, decides what to walk, walks it,
//! and stores the snapshots the hotkey path composes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use hootkey_core::{MonitorId, Timestamp, lock};

use super::ax::{self, Element};
use super::desk::{self, What};
use super::observe::{self, Notice, Scope, Watcher, kind};
use super::walk::{self, Bar, MenuFound, Names, WalkError, Woke};
use super::{
    Config, Msg, Shared, State, Target, WalkOutcome, WalkReport, dock_shows, front, fullscreen,
    windows_now,
};
use crate::A11yEvent;
use crate::bars::{Asking, Bars};
use crate::clickable::{Item, RawElement, clickable};
use crate::compose::WindowSnapshot;
use crate::geom::ScreenRect;
use crate::known::known;
use crate::schedule::{Reason, Scheduler, Walked};
use crate::visibility::visible_windows;
use crate::watch::{Try, Watched, Watches};

/// After a notification that may change which windows show, the list is
/// read again this soon, so a burst costs one listing...
const RELIST_SOON: Duration = Duration::from_millis(30);
/// ...and never more often than this.
const RELIST_MIN_GAP: Duration = Duration::from_millis(50);
/// Messages handled before the worker looks at its schedule again.
const DRAIN_MAX: usize = 10_000;
/// How often the worker logs what woke it and where its time went.
const ACTIVITY_EVERY: Duration = Duration::from_secs(60);
/// The notification sources named in that log line.
const ACTIVITY_SOURCES: usize = 5;
/// A window off the screen this long is forgotten: closed, or on another
/// Space for a while.
const FORGET_AFTER: Duration = Duration::from_secs(60);
/// Processes are checked for new status items this often.
const EXTRAS_SCAN_EVERY: Duration = Duration::from_secs(10);
/// After an app's tree was switched on, its windows are walked again this
/// long after: it takes 1–3 s (D-030).
const REWALKS_AFTER_WAKE: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// After a display change, the Dock is walked again this long after it.
/// Its window moves to the displays there are now, its items a moment
/// later, and nothing else walks it again: its notifications can be an
/// hour apart, and its window is the size of its display, which isn't
/// taken as a resize. Without these, the items stayed where they were on
/// the built-in display while the Dell was asleep, which is the middle of
/// the Dell once it's back: a row of hints across it (2026-12-10). A walk
/// of the Dock takes 3-5 ms.
const DOCK_REWALKS_AFTER_DISPLAYS: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
/// An opened menu is kept this long while no menu window of its app shows
/// yet.
const MENU_GRACE: Duration = Duration::from_secs(2);
/// Opened menus kept per app at most.
const MAX_MENUS: usize = 8;
/// A menu not found is looked for again this many times, `MENU_GAP` apart,
/// before each miss counts as a failure and the wait doubles: its element
/// may only just be coming, or its window still changing.
const MENU_RETRIES: u8 = 10;
/// A window not found is looked for again this many times at its normal
/// pace (`Policy::min_gap`), before each miss counts as a failure, which
/// waits 5 s and more. A sheet slides in for 250 ms, and until it has, the
/// window list and accessibility disagree on where it is: its first lookup
/// missed, and it had no hints for its first 5 s (2026-12-15). One that was
/// found before has most likely moved since it was listed, so its misses
/// count anew each time a listing sees it move, and it is looked for once it
/// stands still.
const WINDOW_RETRIES: u8 = 3;
/// While a menu shows, the windows are listed this often: sliding along the
/// menu bar resizes and moves a menu's window, often without a
/// notification.
const MENU_RELIST_EVERY: Duration = Duration::from_millis(150);
/// After `AXMenuOpened` or `AXWindowCreated`, until a window shows or
/// `MENU_GRACE` is over, the windows are listed this often: the notice can
/// come before the window is on the screen, and in step 5's runs such a menu
/// waited for the next listing, up to 2 s.
const MENU_EXPECTED_EVERY: Duration = Duration::from_millis(50);
/// For this long after a menu's window shows or changes, the windows are
/// listed as often: in step 5's runs a right-click menu's window changed
/// once more 150–250 ms after it showed, as it opened.
const MENU_SETTLE: Duration = Duration::from_millis(500);
/// The least time between two walks of a menu, and before a menu that
/// wasn't found is looked for again ([`Scheduler::set_gap`]). A menu's walk
/// took 2–45 ms in step 5's runs.
const MENU_GAP: Duration = Duration::from_millis(50);
/// After `AXMenuOpened`, until the menu's window shows, windows aren't
/// walked for up to this long: in step 5's drill the notice came 30–60 ms
/// before the window, a window's walk started in between and the menu waited
/// for it, up to 124 ms after it showed.
const MENU_OPENING_HOLD: Duration = Duration::from_millis(300);
/// While a menu opens (`MENU_OPENING_HOLD`), the windows are listed this
/// often: in the drill its window showed 55–70 ms after the notice, just
/// after the second listing `MENU_EXPECTED_EVERY` apart. At most 15
/// listings of about 1 ms per menu opened.
const MENU_OPENING_EVERY: Duration = Duration::from_millis(20);
/// A window's walk goes this deep at most.
const MAX_DEPTH: usize = 200;

pub(super) fn run(shared: Arc<Shared>, rx: &Receiver<Msg>, config: Config, watcher: Watcher) {
    Worker::new(shared, config, watcher).run(rx);
}

/// What the worker knows about a window it has listed.
struct Window {
    pid: i32,
    exe: Arc<str>,
    what: What,
    rect: ScreenRect,
    /// Its place among the app's listed windows with the same bounds, which
    /// is its place among its `AXWindows` with them (D-030).
    nth: usize,
    listed: bool,
    unlisted_since: Option<Timestamp>,
    root: Option<Element>,
    subrole: Option<Arc<str>>,
    /// For a menu: how its element was found and its frame then.
    found: Option<MenuFound>,
    frame: Option<ScreenRect>,
    /// The walks in a row that didn't find its element, since it last moved
    /// if it was `found_before`.
    misses: u8,
    /// A walk has found its element, even if the window moved meanwhile.
    found_before: bool,
    /// Its last walk stopped for a menu, so this one won't, which keeps an
    /// app that keeps opening menus from starving it.
    stopped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Wake {
    #[default]
    Unknown,
    /// Not in the config's list, or its tree is on already.
    Never,
    Due,
    Done,
}

#[derive(Default)]
struct App {
    wake: Wake,
    /// Menus that `AXMenuOpened` named, and when.
    menus: Vec<(Element, Timestamp)>,
}

/// Finding the apps with status items: every app process, one per pass of
/// the loop at first, then only new ones, and those that had none again.
#[derive(Default)]
struct Extras {
    asking: Asking<i32>,
    owners: BTreeSet<i32>,
    last_scan: Option<Timestamp>,
    found: bool,
}

/// When the front window is walked again without a notification (D-030,
/// M3 plan open question 5).
struct Poll {
    target: Option<u32>,
    gap: Duration,
    fruitless: u32,
    due: Option<Timestamp>,
}

/// What woke the worker and where its time went, since the last log line.
#[derive(Default)]
struct Activity {
    wakeups: u32,
    timeouts: u32,
    notices: u32,
    /// `AXMenuOpened` notifications, which not every app may send.
    menus_opened: u32,
    relists: u32,
    relist_time: Duration,
    /// This thread's CPU time in the listings, and in the window server's
    /// list within them.
    relist_cpu: Duration,
    list_cpu: Duration,
    /// This thread's CPU time over the minute.
    cpu: Duration,
    /// Idle at the minute's end, and how often it changed in the minute.
    idle: bool,
    idle_changes: u32,
    walks: u32,
    walk_time: Duration,
    messages: u64,
    polls: u32,
    /// Polls that found a change: changes that came without a notification.
    polls_changed: u32,
    extras_asked: u32,
    extras_time: Duration,
    other_time: Duration,
    sources: HashMap<(Arc<str>, u32), u32>,
}

impl Activity {
    fn log(&self) {
        let ms = |d: Duration| format!("{:.1}", d.as_secs_f64() * 1000.0);
        let mut sources: Vec<_> = self.sources.iter().collect();
        sources.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let top = sources
            .iter()
            .take(ACTIVITY_SOURCES)
            .map(|((exe, kind), n)| format!("{exe} {} x{n}", observe::name_of(*kind)))
            .collect::<Vec<_>>()
            .join(", ");
        tracing::info!(
            wakeups = self.wakeups,
            timeouts = self.timeouts,
            notices = self.notices,
            menus_opened = self.menus_opened,
            relists = self.relists,
            relist_ms = ms(self.relist_time),
            relist_cpu_ms = ms(self.relist_cpu),
            list_cpu_ms = ms(self.list_cpu),
            cpu_ms = ms(self.cpu),
            idle = self.idle,
            idle_changes = self.idle_changes,
            walks = self.walks,
            walk_ms = ms(self.walk_time),
            messages = self.messages,
            polls = self.polls,
            polls_changed = self.polls_changed,
            extras_asked = self.extras_asked,
            extras_ms = ms(self.extras_time),
            other_ms = ms(self.other_time),
            top = %top,
            "worker in the last minute"
        );
    }
}

struct Worker {
    shared: Arc<Shared>,
    config: Config,
    watcher: Watcher,
    names: Names,
    sched: Scheduler<Target>,
    windows: HashMap<u32, Window>,
    apps: HashMap<i32, App>,
    /// What each of `apps` is watched for, and how far that has come.
    watches: Watches<Scope>,
    /// The menu bar's strips, one per display, by window server number.
    strips: Vec<(u32, ScreenRect)>,
    front_pid: Option<i32>,
    poll: Poll,
    /// Walks of an app's windows wanted later: after its tree was switched
    /// on.
    rewalks: Vec<(Timestamp, i32)>,
    extras: Extras,
    /// What the menu bar is made of, by app.
    bars: Bars<(Bar, i32)>,
    /// Notifications since each target's walk started, by kind.
    notices: HashMap<Target, HashMap<u32, u32>>,
    relist_due: Option<Timestamp>,
    last_list: Option<Timestamp>,
    /// When a menu opened, or a window was made, that hasn't shown yet.
    menu_expected: Option<Timestamp>,
    /// When a menu's window last showed or changed.
    menu_changed: Option<Timestamp>,
    /// When a menu opened whose window hasn't shown yet.
    menu_opening: Option<Timestamp>,
    /// Nobody has used the computer for `idle_after`.
    idle: bool,
    activity: Activity,
    activity_since: Instant,
    /// This thread's CPU time when the activity's minute began.
    activity_cpu: Duration,
}

impl Worker {
    fn new(shared: Arc<Shared>, config: Config, watcher: Watcher) -> Self {
        Self {
            sched: Scheduler::new(config.policy),
            bars: Bars::new(&config.policy),
            poll: Poll {
                target: None,
                gap: config.poll_every,
                fruitless: 0,
                due: None,
            },
            shared,
            config,
            watcher,
            names: Names::default(),
            windows: HashMap::new(),
            apps: HashMap::new(),
            watches: Watches::default(),
            strips: Vec::new(),
            front_pid: None,
            rewalks: Vec::new(),
            extras: Extras::default(),
            notices: HashMap::new(),
            relist_due: None,
            last_list: None,
            menu_expected: None,
            menu_changed: None,
            menu_opening: None,
            idle: false,
            activity: Activity::default(),
            activity_since: Instant::now(),
            activity_cpu: Duration::ZERO,
        }
    }

    fn run(&mut self, rx: &Receiver<Msg>) {
        loop {
            let now = Timestamp::now();
            let periodic = self
                .last_list
                .map_or(now, |t| t.saturating_add(self.relist_every(now)));
            let extras = (!self.extras.asking.is_empty()).then_some(now);
            let rewalk = self.rewalks.iter().map(|r| r.0).min();
            // Held walks wait for the menu, listed every
            // `MENU_EXPECTED_EVERY` meanwhile, or for the hold to end.
            let held = self.held_until(now);
            let walk = self.sched.next_wake().map(|w| held.map_or(w, |h| w.max(h)));
            let wake = [
                walk,
                self.relist_due,
                Some(periodic),
                // Parked while idle: due, but not walked.
                self.poll.due.filter(|_| !self.idle),
                rewalk,
                extras,
                self.bars_again_at(),
            ]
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
            let mut timed = Duration::ZERO;
            let periodic_due = self
                .last_list
                .is_none_or(|t| now >= t.saturating_add(self.relist_every(now)));
            if periodic_due || self.relist_due.is_some_and(|t| now >= t) {
                timed += self.relist_timed(now);
            }
            self.rewalks_due(now);
            self.poll_due(now);
            if self.bars_again_at().is_some_and(|t| now >= t) {
                self.sched.request(Target::MenuBar, now);
            }
            let mut next = self.next_walk(Timestamp::now());
            // An app may say that its window moved only once that is over, so
            // look where it is now. If it still moves, the walk waits again.
            if let Some(k) = next
                && (self.sched.is_moving(k) || self.missed(k))
            {
                timed += self.relist_timed(Timestamp::now());
                next = self.next_walk(Timestamp::now());
            }
            if let Some(k) = next {
                let t = Instant::now();
                let messages = ax::messages();
                self.walk(k);
                let took = t.elapsed();
                self.activity.walks += 1;
                self.activity.walk_time += took;
                self.activity.messages += ax::messages() - messages;
                timed += took;
            } else if !self.extras.asking.is_empty() {
                let t = Instant::now();
                self.extras_step();
                let took = t.elapsed();
                self.activity.extras_asked += 1;
                self.activity.extras_time += took;
                timed += took;
            }
            self.activity.other_time += woke.elapsed().saturating_sub(timed);
            if self.activity_since.elapsed() >= ACTIVITY_EVERY {
                self.activity.idle = self.idle;
                let cpu = desk::thread_cpu();
                self.activity.cpu = cpu.saturating_sub(self.activity_cpu);
                self.activity_cpu = cpu;
                std::mem::take(&mut self.activity).log();
                self.activity_since = Instant::now();
            }
        }
    }

    /// Whether `k` is a window whose last walk didn't find its element.
    fn missed(&self, k: Target) -> bool {
        matches!(k, Target::Window(id) if self
            .windows
            .get(&id)
            .is_some_and(|w| w.what == What::Window && w.misses > 0))
    }

    /// Lists the windows, for the log's numbers too. Gives how long it took.
    fn relist_timed(&mut self, now: Timestamp) -> Duration {
        let t = Instant::now();
        let cpu = desk::thread_cpu();
        self.relist(now);
        self.activity.relist_cpu += desk::thread_cpu().saturating_sub(cpu);
        let took = t.elapsed();
        self.activity.relists += 1;
        self.activity.relist_time += took;
        took
    }

    /// False when the worker should stop.
    fn handle(&mut self, msg: Msg) -> bool {
        match msg {
            Msg::Stop => return false,
            Msg::Relist => self.relist_soon(Timestamp::now()),
            Msg::Displays => {
                let now = Timestamp::now();
                self.relist_soon(now);
                self.rewalks
                    .extend(dock_rewalks(self.windows.values(), now));
            }
            Msg::Invalidate(monitor) => self.invalidate(monitor),
            Msg::Notice(n) => self.notice(n),
            Msg::Watched(t, how) => self.watched(t, how),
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

    /// How a try at watching an app went. The next one, if any, goes out
    /// with a listing (`relist_apps`).
    fn watched(&mut self, t: Try<Scope>, how: Watched) {
        let now = Timestamp::now();
        if !self.watches.tried(t, how, now) {
            return;
        }
        tracing::debug!(
            exe = %desk::exe_of(t.pid),
            scope = ?t.scope,
            watched = ?how,
            misses = t.misses,
            "app watched after a retry"
        );
        // What changed there until now came without a notification. A
        // window off the screen is walked when it's back.
        for (&id, w) in &self.windows {
            if w.pid == t.pid {
                self.sched.answers_again(Target::Window(id), now);
            }
        }
    }

    fn notice(&mut self, n: Notice) {
        self.activity.notices += 1;
        *self
            .activity
            .sources
            .entry((desk::exe_of(n.pid), n.kind))
            .or_default() += 1;
        match n.kind {
            kind::APP_ACTIVATED => {
                self.shared.emit(A11yEvent::ForegroundChanged);
                self.relist_soon(n.at);
                self.sched.request(Target::MenuBar, n.at);
            }
            kind::FOCUSED_WINDOW
            | kind::MAIN_WINDOW
            | kind::WINDOW_CREATED
            | kind::CREATED
            | kind::WINDOW_MOVED
            | kind::WINDOW_RESIZED
            | kind::MINIATURIZED
            | kind::DEMINIATURIZED
            | kind::MENU_CLOSED => self.relist_soon(n.at),
            kind::MENU_OPENED => {
                self.activity.menus_opened += 1;
                if let Some(menu) = n.menu {
                    let menus = &mut self.apps.entry(n.pid).or_default().menus;
                    if menus.len() >= MAX_MENUS {
                        menus.remove(0);
                    }
                    menus.push((menu.0, n.at));
                }
                self.menu_expected = Some(n.at);
                self.menu_opening = Some(n.at);
                self.relist_soon(n.at);
            }
            kind::FOCUS => self.shared.emit(A11yEvent::FocusChanged),
            _ => {}
        }
        // A window made, or what an app watched for status items' menus
        // only raised: such a menu opening, whose window may not show yet.
        let status = self.watches.scope(n.pid) == Some(Scope::Menus);
        if n.kind == kind::WINDOW_CREATED
            || status && matches!(n.kind, kind::FOCUSED_WINDOW | kind::FOCUS)
        {
            self.menu_expected = Some(n.at);
            self.relist_soon(n.at);
        }
        if !kind::is_content(n.kind) {
            tracing::debug!(exe = %desk::exe_of(n.pid), kind = observe::name_of(n.kind), "notice");
        }
        if !kind::is_content(n.kind) {
            return;
        }
        // The notification names an element, not its window: every window
        // of the app that shows is walked.
        let targets: Vec<Target> = self
            .windows
            .iter()
            .filter(|(_, w)| w.pid == n.pid && w.listed)
            .map(|(&id, _)| Target::Window(id))
            .collect();
        for t in targets {
            self.sched.event(t, n.kind, n.at);
            *self
                .notices
                .entry(t)
                .or_default()
                .entry(n.kind)
                .or_default() += 1;
        }
    }

    /// How often the windows are listed: more often while a menu shows,
    /// and most often while one that opened has yet to, or just showed or
    /// changed.
    fn relist_every(&self, now: Timestamp) -> Duration {
        let expected = self
            .menu_expected
            .is_some_and(|t| now < t.saturating_add(MENU_GRACE))
            || self
                .menu_changed
                .is_some_and(|t| now < t.saturating_add(MENU_SETTLE));
        let menu = self
            .windows
            .values()
            .any(|w| w.what == What::Menu && w.listed);
        if self.held_until(now).is_some() {
            MENU_OPENING_EVERY.min(self.config.relist_every)
        } else if expected {
            MENU_EXPECTED_EVERY.min(self.config.relist_every)
        } else if menu {
            MENU_RELIST_EVERY.min(self.config.relist_every)
        } else {
            self.config.relist_every
        }
    }

    fn invalidate(&mut self, monitor: Option<MonitorId>) {
        let now = Timestamp::now();
        // At the hotkey: walked where the windows are now.
        self.relist(now);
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
        for (&id, w) in &self.windows {
            if w.listed && area.is_none_or(|a| a.overlaps(&w.rect)) {
                self.sched.request(Target::Window(id), now);
            }
        }
        self.sched.request(Target::MenuBar, now);
    }

    /// All the displays together.
    fn everywhere(&self) -> ScreenRect {
        let state = lock(&self.shared.state);
        state
            .monitors
            .iter()
            .map(|m| m.rect)
            .reduce(|a, b| {
                ScreenRect::new(
                    a.left.min(b.left),
                    a.top.min(b.top),
                    a.right.max(b.right),
                    a.bottom.max(b.bottom),
                )
            })
            .unwrap_or_default()
    }

    fn relist(&mut self, now: Timestamp) {
        // Any opened menu is in this listing, and walked before windows.
        self.shared.menu_opened.store(false, Ordering::Relaxed);
        let cpu = desk::thread_cpu();
        let listed = desk::list();
        self.activity.list_cpu += desk::thread_cpu().saturating_sub(cpu);
        // What was expected shows once a window is new, or a menu window
        // changed. The menu bar's strips are never among the windows, so
        // they are never new.
        let fresh = |l: &&desk::Listed| {
            l.what != What::MenuBar
                && self
                    .windows
                    .get(&l.id)
                    .is_none_or(|w| !w.listed || (l.what == What::Menu && w.rect != l.rect))
        };
        if listed.iter().any(|l| fresh(&l)) {
            self.menu_expected = None;
        }
        if listed.iter().filter(fresh).any(|l| l.what == What::Menu) {
            self.menu_changed = Some(now);
            self.menu_opening = None;
        }
        let (windows, monitors) = {
            let mut state = lock(&self.shared.state);
            let windows = windows_now(&listed, state.dock_area);
            if *state.listing != windows {
                state.listing = Arc::new(windows.clone());
                state.layout += 1;
            }
            state.fullscreen = fullscreen(&listed, &state.monitors);
            let monitors: Vec<ScreenRect> = state.monitors.iter().map(|m| m.rect).collect();
            (windows, monitors)
        };
        let rects: Vec<ScreenRect> = windows.iter().map(|w| w.rect).collect();
        let visible: HashMap<u32, bool> = windows
            .iter()
            .zip(visible_windows(&rects, &monitors))
            .map(|(w, v)| (w.key, v))
            .collect();
        let dock_visible = dock_shows(&listed, &monitors);

        for w in self.windows.values_mut() {
            w.listed = false;
        }
        let mut strips = Vec::new();
        let mut like: HashMap<(i32, ScreenRect), usize> = HashMap::new();
        let mut pids: HashSet<i32> = HashSet::new();
        for l in &listed {
            if l.what == What::MenuBar {
                strips.push((l.id, l.rect));
                continue;
            }
            pids.insert(l.pid);
            let nth = if l.what == What::Window {
                let n = like.entry((l.pid, l.rect)).or_default();
                *n += 1;
                *n - 1
            } else {
                0
            };
            let target = Target::Window(l.id);
            let shows = match l.what {
                What::Dock => dock_visible,
                _ => visible.get(&l.id).copied().unwrap_or(false),
            };
            if let Some(w) = self.windows.get_mut(&l.id) {
                if l.what == What::Menu && w.rect != l.rect {
                    // Another menu in the same window, as when sliding along
                    // the menu bar, or one still opening: found and walked
                    // again.
                    tracing::debug!(
                        exe = %w.exe,
                        left = l.rect.left - w.rect.left,
                        top = l.rect.top - w.rect.top,
                        right = l.rect.right - w.rect.right,
                        bottom = l.rect.bottom - w.rect.bottom,
                        "a menu's window changed"
                    );
                    w.root = None;
                    w.found = None;
                    w.frame = None;
                    w.misses = 0;
                    self.sched.request(target, now);
                } else if l.what != What::Dock && !w.rect.same_size(&l.rect) {
                    self.sched.resized(target, now);
                }
                if w.unlisted_since.take().is_some() {
                    // Back from minimised or another Space.
                    self.sched.request(target, now);
                }
                if w.nth != nth {
                    w.nth = nth;
                    w.root = None;
                }
                if w.rect != l.rect {
                    self.sched.moved(target, now);
                    if w.found_before {
                        w.misses = 0;
                    }
                }
                w.rect = l.rect;
                w.listed = true;
            } else {
                let window = Window {
                    pid: l.pid,
                    exe: desk::exe_of(l.pid),
                    what: l.what,
                    rect: l.rect,
                    nth,
                    listed: true,
                    unlisted_since: None,
                    root: None,
                    subrole: None,
                    found: None,
                    frame: None,
                    misses: 0,
                    found_before: false,
                    stopped: false,
                };
                self.windows.insert(l.id, window);
                self.sched.add(target, now, 0);
                if l.what == What::Menu {
                    self.sched.set_gap(target, MENU_GAP);
                }
            }
            self.sched.set_visible(target, shows);
        }

        let mut forget = Vec::new();
        for (&id, w) in &mut self.windows {
            if w.listed {
                continue;
            }
            self.sched.set_visible(Target::Window(id), false);
            let since = *w.unlisted_since.get_or_insert(now);
            if now.duration_since(since) >= FORGET_AFTER {
                forget.push(id);
            }
        }
        for id in forget {
            self.forget(id);
        }

        self.relist_strips(strips, now);
        self.relist_apps(&listed, &pids, now);

        let front = front(&listed);
        let front_id = front.map(|l| l.id);
        if front_id != self.poll.target {
            self.poll = Poll {
                target: front_id,
                gap: self.config.poll_every,
                fruitless: 0,
                due: front_id.map(|_| now.saturating_add(self.config.poll_every)),
            };
            self.sched.set_foreground(front_id.map(Target::Window));
        }
        let front_pid = front.map(|l| l.pid);
        if front_pid != self.front_pid {
            self.front_pid = front_pid;
            self.sched.request(Target::MenuBar, now);
        }
        if self
            .extras
            .last_scan
            .is_none_or(|t| now >= t.saturating_add(EXTRAS_SCAN_EVERY))
        {
            self.scan_extras(now);
        }
        self.last_list = Some(now);
        self.relist_due = None;
        self.update_idle(now);
    }

    /// Idle after `idle_after` without input: the front window's walk
    /// without a notification parks, and calm windows back off further. At
    /// the first input after, the front window is walked at once.
    fn update_idle(&mut self, now: Timestamp) {
        let idle = desk::seconds_since_input() >= self.config.idle_after.as_secs_f64();
        if idle == self.idle {
            return;
        }
        self.idle = idle;
        self.sched.set_idle(idle);
        self.activity.idle_changes += 1;
        if !idle && self.poll.target.is_some() {
            self.poll.gap = self.config.poll_every;
            self.poll.fruitless = 0;
            self.poll.due = Some(now);
        }
    }

    fn relist_strips(&mut self, strips: Vec<(u32, ScreenRect)>, now: Timestamp) {
        let shows = !strips.is_empty();
        if shows && !self.sched.contains(Target::MenuBar) {
            self.sched.add(Target::MenuBar, now, 0);
        }
        self.sched.set_visible(Target::MenuBar, shows);
        if strips == self.strips {
            return;
        }
        let mut state = lock(&self.shared.state);
        for (id, _) in &self.strips {
            if !strips.iter().any(|(s, _)| s == id) && state.snapshots.remove(id).is_some() {
                state.changes += 1;
            }
        }
        drop(state);
        self.strips = strips;
        self.sched.request(Target::MenuBar, now);
    }

    /// Watches the apps that show windows, tries again those that couldn't
    /// be watched before, and forgets those that ended.
    fn relist_apps(&mut self, listed: &[desk::Listed], pids: &HashSet<i32>, now: Timestamp) {
        for &pid in pids {
            self.apps.entry(pid).or_default();
            if let Some(t) = self.watches.want(pid, Scope::All) {
                self.watcher.watch(t);
            }
        }
        for (pid, app) in &mut self.apps {
            let shows_menu = listed.iter().any(|l| l.pid == *pid && l.what == What::Menu);
            if !shows_menu {
                app.menus
                    .retain(|(_, at)| now.duration_since(*at) < MENU_GRACE);
            }
        }
        let watcher = &self.watcher;
        let watches = &mut self.watches;
        let owners = &self.extras.owners;
        self.apps.retain(|&pid, _| {
            let alive =
                pids.contains(&pid) || owners.contains(&pid) || desk::path_of(pid).is_some();
            if !alive && watches.forget(pid) {
                watcher.unwatch(pid);
            }
            alive
        });
        // With a listing, so that the wait for a retry wakes nothing.
        for t in self.watches.due(now) {
            self.watcher.watch(t);
        }
        let apps = &self.apps;
        desk::forget_exes_except(&|pid| {
            apps.contains_key(&pid) || listed.iter().any(|l| l.pid == pid)
        });
    }

    fn scan_extras(&mut self, now: Timestamp) {
        self.extras.last_scan = Some(now);
        let alive: HashSet<i32> = desk::processes().into_iter().collect();
        if alive.is_empty() {
            return;
        }
        let me = i32::try_from(std::process::id()).unwrap_or(-1);
        self.extras
            .asking
            .scan(&alive, now, |p| p != me && desk::is_app(p));
        self.bars.retain(|(_, p)| alive.contains(p));
        let before = self.extras.owners.len();
        self.extras.owners.retain(|p| alive.contains(p));
        if self.extras.owners.len() != before {
            self.sched.request(Target::MenuBar, now);
        }
    }

    /// Asks one app whether it has status items, or shows their menus.
    fn extras_step(&mut self) {
        let Some(pid) = self.extras.asking.pop(Timestamp::now()) else {
            return;
        };
        // One that has none, or gives an error, is asked again later.
        let owns = matches!(walk::extras_menu_bar(pid, &self.names), Ok(Some(_)));
        if owns {
            self.extras.asking.has_some(pid);
            self.extras.owners.insert(pid);
            self.extras.found = true;
        }
        let hosts = &self.config.menu_hosts;
        let host = !owns
            && !hosts.is_empty()
            && desk::bundle_id(pid).is_some_and(|id| hosts.contains(&id));
        if owns || host {
            self.apps.entry(pid).or_default();
            if self.watches.scope(pid).is_none()
                && let Some(t) = self.watches.want(pid, Scope::Menus)
            {
                self.watcher.watch(t);
            }
        }
        if self.extras.asking.is_empty() && std::mem::take(&mut self.extras.found) {
            tracing::debug!(owners = self.extras.owners.len(), "status items found");
            self.sched.request(Target::MenuBar, Timestamp::now());
        }
    }

    /// When the menu bar is walked again for a part that failed. `None`
    /// also while it doesn't show, or waits for a walk already.
    fn bars_again_at(&self) -> Option<Timestamp> {
        let t = Target::MenuBar;
        let free = self.sched.is_visible(t) && !self.sched.is_pending(t);
        self.bars.again_at().filter(|_| free)
    }

    fn rewalks_due(&mut self, now: Timestamp) {
        let due: Vec<i32> = self
            .rewalks
            .iter()
            .filter(|(t, _)| *t <= now)
            .map(|&(_, pid)| pid)
            .collect();
        if due.is_empty() {
            return;
        }
        self.rewalks.retain(|(t, _)| *t > now);
        for (&id, w) in &self.windows {
            if w.listed && due.contains(&w.pid) {
                self.sched.request(Target::Window(id), now);
            }
        }
    }

    fn poll_due(&mut self, now: Timestamp) {
        if self.idle {
            return;
        }
        let (Some(due), Some(id)) = (self.poll.due, self.poll.target) else {
            return;
        };
        if now < due {
            return;
        }
        let t = Target::Window(id);
        if !self.sched.is_pending(t) && !self.sched.is_walking(t) {
            self.sched.poll(t, now);
        }
        // Set again when that walk ends.
        self.poll.due = None;
    }

    /// After a walk of the front window, when to walk it again without a
    /// notification.
    fn after_front_walk(&mut self, id: u32, reason: Reason, changed: Option<usize>) {
        if self.poll.target != Some(id) {
            return;
        }
        if reason == Reason::Poll {
            self.activity.polls += 1;
        }
        match changed {
            Some(n) if n > 0 => {
                self.activity.polls_changed += u32::from(reason == Reason::Poll);
                self.poll.gap = self.config.poll_every;
                self.poll.fruitless = 0;
            }
            Some(_) if reason == Reason::Poll => {
                self.poll.fruitless += 1;
                if self.poll.fruitless >= self.config.poll_calm_after {
                    self.poll.gap = self
                        .poll
                        .gap
                        .saturating_mul(2)
                        .min(self.config.max_poll_gap);
                }
            }
            _ => {}
        }
        self.poll.due = Some(Timestamp::now().saturating_add(self.poll.gap));
    }

    fn forget(&mut self, id: u32) {
        self.windows.remove(&id);
        self.sched.remove(Target::Window(id));
        self.notices.remove(&Target::Window(id));
        let mut state = lock(&self.shared.state);
        if state.snapshots.remove(&id).is_some() {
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

    /// Until when windows aren't walked: a menu opened and its window
    /// hasn't shown yet ([`MENU_OPENING_HOLD`]).
    fn held_until(&self, now: Timestamp) -> Option<Timestamp> {
        self.menu_opening
            .map(|t| t.saturating_add(MENU_OPENING_HOLD))
            .filter(|&end| now < end)
    }

    /// The walk to start now: an open menu that is due, before anything
    /// else, since it is on top and takes a few milliseconds; otherwise
    /// the scheduler's pick, which puts the front window first. While
    /// walks are held ([`Self::held_until`]), only a menu.
    fn next_walk(&self, now: Timestamp) -> Option<Target> {
        let menu = self
            .windows
            .iter()
            .filter(|(_, w)| w.what == What::Menu && w.listed)
            .filter_map(|(&id, _)| {
                let t = Target::Window(id);
                self.sched
                    .due_at(t)
                    .filter(|&at| at <= now)
                    .map(|at| (at, t))
            })
            .min();
        if self.held_until(now).is_some() {
            return menu.map(|(_, t)| t);
        }
        menu.map(|(_, t)| t).or_else(|| self.sched.next(now))
    }

    fn take_notices(&mut self, t: Target) -> Vec<(&'static str, u32)> {
        let mut out: Vec<(&'static str, u32)> = self
            .notices
            .remove(&t)
            .unwrap_or_default()
            .into_iter()
            .map(|(k, n)| (observe::name_of(k), n))
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        out
    }

    fn walk(&mut self, t: Target) {
        match t {
            Target::Window(id) => self.walk_window(id),
            Target::MenuBar => self.walk_menu_bar(),
        }
    }

    /// The window's accessibility element, and whether it was remembered
    /// from before.
    fn root(&mut self, id: u32) -> Result<(Element, bool), WalkError> {
        let w = self.windows.get(&id).ok_or(WalkError::Gone)?;
        if let Some(root) = &w.root {
            return Ok((root.clone(), true));
        }
        let root = match w.what {
            What::Window => walk::find_window(w.pid, w.rect, w.nth, &self.names)?,
            What::Menu => {
                let opened: Vec<Element> = self
                    .apps
                    .get(&w.pid)
                    .map(|a| a.menus.iter().map(|(e, _)| e.clone()).collect())
                    .unwrap_or_default();
                let (menu, found, frame) = walk::find_menu(w.pid, w.rect, &opened, &self.names)?;
                // How far a menu's frame is from its window's, for the slack
                // that matching by frame needs.
                if let Some(f) = frame {
                    tracing::debug!(
                        exe = %w.exe,
                        owner = %ax::pid(&menu).map_or_else(|| "?".into(), desk::exe_of),
                        how = found.name(),
                        left = f.left - w.rect.left,
                        top = f.top - w.rect.top,
                        right = f.right - w.rect.right,
                        bottom = f.bottom - w.rect.bottom,
                        "menu found"
                    );
                }
                if let Some(w) = self.windows.get_mut(&id) {
                    w.found = Some(found);
                    w.frame = frame;
                }
                menu
            }
            What::Dock => ax::application(w.pid),
            What::MenuBar => return Err(WalkError::Gone),
        };
        if let Some(w) = self.windows.get_mut(&id) {
            w.root = Some(root.clone());
        }
        Ok((root, false))
    }

    fn walk_window(&mut self, id: u32) {
        let target = Target::Window(id);
        let Some(w) = self.windows.get(&id) else {
            self.sched.remove(target);
            return;
        };
        let (pid, exe, what, rect) = (w.pid, w.exe.clone(), w.what, w.rect);
        let started = Timestamp::now();
        let Some(why) = self.sched.started(target, started) else {
            return;
        };
        let notices = self.take_notices(target);
        let t = Instant::now();
        let messages = ax::messages();
        lock(&self.shared.state).walking = Some(target);

        let mut result = Err(WalkOutcome::NotFound);
        // The remembered element answered from somewhere else.
        let mut elsewhere = false;
        for _ in 0..2 {
            let (root, remembered) = match self.root(id) {
                Ok(r) => r,
                Err(e) => {
                    result = Err(match e {
                        WalkError::Timeout => WalkOutcome::Timeout,
                        WalkError::Failed(_) => WalkOutcome::Failed,
                        WalkError::Gone | WalkError::Elsewhere => WalkOutcome::NotFound,
                        WalkError::Moved => WalkOutcome::Moved,
                        WalkError::Interrupted => WalkOutcome::Interrupted,
                    });
                    break;
                }
            };
            // A menu is walked where it shows, and its element is checked
            // against the frame it had when found: a window can come to
            // show another menu, and a closed menu's element stays.
            let (clip, expect) = match what {
                What::Window => (rect, Some(rect)),
                What::Menu => {
                    let frame = self.windows.get(&id).and_then(|w| w.frame);
                    (walk::menu_area(rect, frame), frame)
                }
                What::Dock => (self.everywhere(), None),
                What::MenuBar => (rect, None),
            };
            // A window's walk stops for a menu that opens: the menu is on
            // top, and is walked first (`next_walk`).
            let shared = self.shared.clone();
            let mut listed_right = true;
            let stoppable = what != What::Menu && self.windows.get(&id).is_some_and(|w| !w.stopped);
            let stop = stoppable.then_some(&*shared.menu_opened);
            let found = walk::walk(
                &root,
                clip,
                expect,
                MAX_DEPTH,
                self.config.limits,
                stop,
                &self.names,
            )
            .and_then(|found| {
                // A menu whose window changed is walked again after the
                // next listing, and its first hints can't wait for that.
                if what == What::Window {
                    listed_right = walk::still_at(&root, &rect, &self.names)?;
                }
                Ok(found)
            });
            if !listed_right {
                self.relist_soon(Timestamp::now());
            }
            let lost = matches!(found, Err(WalkError::Gone | WalkError::Elsewhere));
            elsewhere |= matches!(found, Err(WalkError::Elsewhere));
            result = found.map_err(|e| match e {
                WalkError::Timeout => WalkOutcome::Timeout,
                WalkError::Gone => WalkOutcome::Gone,
                WalkError::Elsewhere | WalkError::Moved => WalkOutcome::Moved,
                WalkError::Interrupted => WalkOutcome::Interrupted,
                WalkError::Failed(_) => WalkOutcome::Failed,
            });
            if lost && let Some(w) = self.windows.get_mut(&id) {
                // Found again by bounds and order, once.
                w.root = None;
                if remembered {
                    continue;
                }
            }
            break;
        }

        let mut state = lock(&self.shared.state);
        state.walking = None;
        let stored = match &result {
            Ok(found) => {
                let rect = if what == What::Dock {
                    if state.dock_area != found.area {
                        // Rare: the Dock moved, grew or hid.
                        tracing::info!(area = ?found.area, "the Dock's items moved");
                    }
                    state.dock_area = found.area;
                    found.area.unwrap_or(rect)
                } else {
                    rect
                };
                let items = clickable(&found.raw, rect);
                let known = known(&found.raw, rect);
                let n = items.len();
                let (changed, same_known) = state.snapshots.get(&id).map_or((n, false), |old| {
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
                    complete: !found.truncated,
                };
                state.snapshots.insert(id, Arc::new(snapshot));
                state.generation += 1;
                Some((n, changed, rect))
            }
            Err(WalkOutcome::Interrupted) => None,
            Err(_) => {
                mark_incomplete(&mut state, id);
                None
            }
        };
        drop(state);
        self.shared.walked.notify_all();

        let mut report = WalkReport {
            exe,
            what,
            subrole: None,
            reason: why.reason,
            notices,
            started,
            duration: Duration::ZERO,
            outcome: WalkOutcome::Ok,
            elements: 0,
            messages: 0,
            clickable: 0,
            changed: 0,
            truncated: false,
            web_area: false,
            woke: None,
            found: None,
        };
        match (result, stored) {
            (Ok(found), Some((n, changed, rect))) => {
                let how = if what == What::Dock && n == 0 {
                    // The Dock always holds Finder and the Trash, so none
                    // found means it wasn't ready, as a minute after the
                    // screen was unlocked on 2026-12-06. Walked again
                    // after the backoff, as for a failed walk: its
                    // notifications can be an hour apart. A Dock that
                    // hides itself is walked once a minute at most.
                    Walked::Failed
                } else if changed > 0 {
                    Walked::Changed
                } else {
                    Walked::Same
                };
                self.sched.finished(target, how);
                if changed > 0 {
                    let monitor = self.monitor_of(&rect);
                    self.shared.emit(A11yEvent::StructureChanged { monitor });
                }
                self.after_front_walk(id, why.reason, Some(changed));
                let subrole = found.subrole.map(Arc::<str>::from);
                if let Some(w) = self.windows.get_mut(&id) {
                    w.subrole.clone_from(&subrole);
                    w.misses = 0;
                    w.found_before = true;
                }
                if what == What::Window {
                    report.woke = self.maybe_wake(pid, found.web_area);
                    // It answers: so may its part of the menu bar now.
                    self.bars.answers((Bar::Menus, pid));
                    self.bars.answers((Bar::Status, pid));
                }
                report.subrole = subrole;
                report.elements = found.elements;
                report.clickable = n;
                report.changed = changed;
                report.truncated = found.truncated;
                report.web_area = found.web_area;
            }
            (Err(WalkOutcome::Interrupted), _) => {
                // Walked again after the menu, as if it had changed: the
                // stopped walk saw nothing.
                self.shared.menu_opened.store(false, Ordering::Relaxed);
                self.sched.finished(target, Walked::Changed);
                self.sched.request(target, Timestamp::now());
                report.outcome = WalkOutcome::Interrupted;
            }
            (Err(WalkOutcome::Moved), _) => {
                // Listed again, then walked where it is once it stands still.
                self.sched.finished(target, Walked::Moved);
                self.relist_soon(Timestamp::now());
                if let Some(w) = self.windows.get_mut(&id) {
                    w.misses = 0;
                    w.found_before = true;
                }
                report.outcome = WalkOutcome::Moved;
            }
            (Err(outcome), _) => {
                report.outcome = outcome;
                let retries = match what {
                    What::Menu => MENU_RETRIES,
                    What::Window => WINDOW_RETRIES,
                    What::MenuBar | What::Dock => 0,
                };
                let retry = outcome == WalkOutcome::NotFound
                    && self.windows.get_mut(&id).is_some_and(|w| {
                        w.misses = w.misses.saturating_add(1);
                        w.misses <= retries
                    });
                if what == What::Menu && outcome == WalkOutcome::NotFound {
                    let misses = self.windows.get(&id).map_or(0, |w| w.misses);
                    tracing::debug!(exe = %report.exe, misses, "menu not found");
                }
                if retry {
                    // Perhaps its window moved: listed again first.
                    let now = Timestamp::now();
                    self.relist_soon(now);
                    let before = self.windows.get(&id).is_some_and(|w| w.found_before);
                    if what == What::Window && before {
                        self.sched.finished(target, Walked::Moved);
                        if elsewhere {
                            report.outcome = WalkOutcome::Moved;
                        }
                    } else {
                        self.sched.finished(target, Walked::Same);
                        self.sched.request(target, now);
                    }
                } else {
                    self.sched.finished(target, Walked::Failed);
                }
                self.after_front_walk(id, why.reason, None);
            }
            (Ok(_), None) => {}
        }
        if let Some(w) = self.windows.get_mut(&id) {
            w.stopped = report.outcome == WalkOutcome::Interrupted;
        }
        report.subrole = report
            .subrole
            .or_else(|| self.windows.get(&id).and_then(|w| w.subrole.clone()));
        if what == What::Menu {
            report.found = self
                .windows
                .get(&id)
                .and_then(|w| w.found)
                .map(MenuFound::name);
        }
        report.messages = ax::messages() - messages;
        report.duration = t.elapsed();
        self.send(report);
    }

    /// Switches the app's tree on after a walk found no web area, if it is
    /// in the config's list (D-030). Never switched back off.
    fn maybe_wake(&mut self, pid: i32, web_area: bool) -> Option<Woke> {
        let listed = &self.config.wake;
        let app = self.apps.entry(pid).or_default();
        if web_area {
            if app.wake != Wake::Done {
                app.wake = Wake::Never;
            }
            return None;
        }
        if app.wake == Wake::Unknown {
            let id = desk::bundle_id(pid);
            app.wake = if id.is_some_and(|id| listed.contains(&id)) {
                Wake::Due
            } else {
                Wake::Never
            };
        }
        if app.wake != Wake::Due {
            return None;
        }
        app.wake = Wake::Done;
        let woke = walk::wake(pid, &self.names);
        tracing::info!(
            exe = %desk::exe_of(pid),
            enhanced = woke.enhanced,
            status = woke.status,
            "switched an app's tree on"
        );
        let now = Timestamp::now();
        for after in REWALKS_AFTER_WAKE {
            self.rewalks.push((now.saturating_add(after), pid));
        }
        Some(woke)
    }

    /// The front app's menus and every app's status items as one walk,
    /// split by the display strip each item is on. The menus are walked to
    /// their titles, the status items into the groups MenuBarAgent puts
    /// Apple's in ([`Bar::depth`], D-076). An app that doesn't answer keeps
    /// the items it had, and is asked again after a while ([`Bars`]): the
    /// others' walks don't wait for that.
    fn walk_menu_bar(&mut self) {
        let target = Target::MenuBar;
        let started = Timestamp::now();
        let Some(why) = self.sched.started(target, started) else {
            return;
        };
        let notices = self.take_notices(target);
        let t = Instant::now();
        let messages = ax::messages();
        let clip = self.everywhere();
        let limits = self.config.limits;

        let app = walk::focused_app(&self.names).or(self.front_pid);
        let menus = app.map(|pid| (Bar::Menus, pid));
        let status = self.extras.owners.iter().map(|&pid| (Bar::Status, pid));
        let shown = menus.into_iter().chain(status).collect();
        let (mut elements, mut read, mut failed) = (0, 0usize, 0usize);
        for part in self.bars.show(shown, started) {
            let (kind, pid) = part;
            let bar = match kind {
                Bar::Menus => walk::menu_bar(pid, &self.names),
                Bar::Status => walk::extras_menu_bar(pid, &self.names),
            };
            let found = bar.and_then(|bar| match bar {
                Some(bar) => walk::walk(&bar, clip, None, kind.depth(), limits, None, &self.names),
                None => Ok(walk::Walked::default()),
            });
            match found {
                Ok(found) => {
                    read += 1;
                    elements += found.elements;
                    self.bars.read(part, found.raw, !found.truncated);
                }
                // It ended, and its items went with it.
                Err(_) if desk::path_of(pid).is_none() => self.bars.read(part, Vec::new(), true),
                Err(_) => {
                    failed += 1;
                    self.bars.failed(part, Timestamp::now());
                }
            }
        }
        let raw = self.bars.raw();
        let complete = self.bars.complete();
        let (mut n, mut changed) = (0, 0);
        let mut state = lock(&self.shared.state);
        for &(id, strip) in &self.strips {
            let (items, known) = on_strip(&raw, strip);
            n += items.len();
            let (c, same_known) = state
                .snapshots
                .get(&id)
                .map_or((items.len(), false), |old| {
                    (changed_count(&old.items, &items), old.known == known)
                });
            changed += c;
            if c > 0 || !same_known {
                state.changes += 1;
            }
            let snapshot = WindowSnapshot {
                rect: strip,
                items,
                known,
                taken_at: started,
                complete,
            };
            state.snapshots.insert(id, Arc::new(snapshot));
        }
        state.generation += 1;
        drop(state);
        self.shared.walked.notify_all();

        // Never `Failed`: the backoff is each app's own.
        let how = if changed > 0 {
            Walked::Changed
        } else {
            Walked::Same
        };
        self.sched.finished(target, how);
        if changed > 0 {
            self.shared
                .emit(A11yEvent::StructureChanged { monitor: None });
        }
        let exe = app.map_or_else(|| Arc::from("?"), desk::exe_of);
        self.send(WalkReport {
            exe,
            what: What::MenuBar,
            subrole: None,
            reason: why.reason,
            notices,
            started,
            duration: t.elapsed(),
            outcome: if read == 0 && failed > 0 {
                WalkOutcome::Timeout
            } else {
                WalkOutcome::Ok
            },
            elements,
            messages: ax::messages() - messages,
            clickable: n,
            changed,
            truncated: !complete,
            web_area: false,
            woke: None,
            found: None,
        });
    }

    fn send(&self, r: WalkReport) {
        log(&r);
        if let Some(tx) = &self.config.walks {
            let _ = tx.send(r);
        }
    }
}

fn log(r: &WalkReport) {
    let ms = r.duration.as_secs_f64() * 1000.0;
    if matches!(r.outcome, WalkOutcome::Timeout) {
        tracing::warn!(exe = %r.exe, what = ?r.what, ms, "AX walk gave up");
    } else {
        tracing::debug!(
            exe = %r.exe,
            what = ?r.what,
            reason = ?r.reason,
            ms,
            outcome = ?r.outcome,
            elements = r.elements,
            messages = r.messages,
            clickable = r.clickable,
            changed = r.changed,
            "walked"
        );
    }
}

/// The window keeps its older elements, marked as not current.
fn mark_incomplete(state: &mut State, id: u32) {
    if let Some(s) = state.snapshots.get_mut(&id)
        && s.complete
    {
        let mut older = WindowSnapshot::clone(s);
        older.complete = false;
        *s = Arc::new(older);
    }
}

/// The hints and the known area of one display's strip of the menu bar,
/// from the elements of every bar the menu bar's walk read: those whose
/// centre is on the strip.
pub(super) fn on_strip(raw: &[RawElement], strip: ScreenRect) -> (Vec<Item>, Vec<ScreenRect>) {
    let on: Vec<RawElement> = raw
        .iter()
        .filter(|e| {
            let (x, y) = e.bounds.center();
            strip.contains(x, y)
        })
        .copied()
        .collect();
    (clickable(&on, strip), known(&on, strip))
}

/// How many items appeared or went; one that changed, as by moving, counts
/// as both.
pub(super) fn changed_count(old: &[Item], new: &[Item]) -> usize {
    let old: HashSet<&Item> = old.iter().collect();
    let new: HashSet<&Item> = new.iter().collect();
    old.symmetric_difference(&new).count()
}

/// The walks of the Dock wanted after a display change at `now`, as
/// `(when, pid)` for `Worker::rewalks`: none when no Dock is listed.
fn dock_rewalks<'a>(
    windows: impl IntoIterator<Item = &'a Window>,
    now: Timestamp,
) -> Vec<(Timestamp, i32)> {
    let Some(pid) = windows
        .into_iter()
        .find(|w| w.what == What::Dock && w.listed)
        .map(|w| w.pid)
    else {
        return Vec::new();
    };
    DOCK_REWALKS_AFTER_DISPLAYS
        .iter()
        .map(|&after| (now.saturating_add(after), pid))
        .collect()
}

#[cfg(test)]
mod tests {
    use hootkey_core::Role;

    use super::*;
    use crate::clickable::Kind;

    fn window(pid: i32, what: What, listed: bool) -> Window {
        Window {
            pid,
            exe: Arc::from("x"),
            what,
            rect: ScreenRect::new(0, 0, 100, 100),
            nth: 0,
            listed,
            unlisted_since: None,
            root: None,
            subrole: None,
            found: None,
            frame: None,
            misses: 0,
            found_before: false,
            stopped: false,
        }
    }

    #[test]
    fn a_display_change_walks_the_dock_again_over_the_next_seconds() {
        let now = Timestamp(5_000_000_000);
        let windows = [
            window(10, What::Window, true),
            window(20, What::Dock, true),
            window(30, What::Menu, true),
        ];

        let wanted = dock_rewalks(&windows, now);

        let secs: Vec<u64> = wanted
            .iter()
            .map(|(t, _)| t.duration_since(now).as_secs())
            .collect();
        assert_eq!(secs, [1, 3, 10, 30]);
        assert!(wanted.iter().all(|&(_, pid)| pid == 20));
    }

    fn element(bounds: ScreenRect, kind: Kind) -> RawElement {
        RawElement {
            bounds,
            kind,
            enabled: true,
            has_action: kind.role().is_some(),
        }
    }

    /// Three of MenuBarAgent's status items on the Dell's strip, as the
    /// `live` example's scan read them on macOS 27.2 (D-076): each item's
    /// group spans the bar's 30 points, the item 22 of them.
    fn status_groups_and_items() -> (Vec<RawElement>, Vec<RawElement>, Vec<ScreenRect>) {
        let at = [(2577, 20), (2613, 26), (2721, 22)];
        let group = |(x, w): (i32, i32)| element(ScreenRect::new(x, 0, x + w, 30), Kind::Other);
        let item = |(x, w): (i32, i32)| ScreenRect::new(x, 4, x + w, 26);
        let bar = element(ScreenRect::new(2258, 0, 2988, 30), Kind::Other);
        let to_depth_1: Vec<RawElement> = std::iter::once(bar)
            .chain(at.into_iter().map(group))
            .collect();
        let to_depth_3: Vec<RawElement> = std::iter::once(bar)
            .chain(at.into_iter().flat_map(|a| {
                [
                    group(a),
                    element(item(a), Kind::Interactive(Role::MenuItem)),
                ]
            }))
            .collect();
        (to_depth_1, to_depth_3, at.into_iter().map(item).collect())
    }

    #[test]
    fn apples_status_items_get_no_hint_while_only_their_groups_are_walked() {
        let strip = ScreenRect::new(0, 0, 3008, 30);
        let (to_depth_1, _, _) = status_groups_and_items();

        let (items, known) = on_strip(&to_depth_1, strip);

        assert!(items.is_empty());
        // Small groups with nothing inside and no action: gaps under D.
        assert!(known.is_empty());
    }

    #[test]
    fn apples_status_items_get_a_hint_each_on_their_own_frame_inside_their_groups() {
        let strip = ScreenRect::new(0, 0, 3008, 30);
        let (_, to_depth_3, frames) = status_groups_and_items();

        let (items, mut known) = on_strip(&to_depth_3, strip);

        let hinted: Vec<ScreenRect> = items.iter().map(|i| i.bounds).collect();
        assert_eq!(hinted, frames);
        assert!(items.iter().all(|i| i.role == Role::MenuItem));
        // The groups hold the items, so they are no longer leaves: what is
        // known is the items, and only the strips above and below them
        // are left to vision.
        known.sort_by_key(|r| r.left);
        assert_eq!(known, frames);
    }

    #[test]
    fn status_items_count_on_the_strip_their_centre_is_on() {
        let (_, to_depth_3, _) = status_groups_and_items();
        let other = ScreenRect::new(-1680, 0, 0, 24);

        let (items, known) = on_strip(&to_depth_3, other);

        assert!(items.is_empty());
        assert!(known.is_empty());
    }

    #[test]
    fn without_a_listed_dock_nothing_is_walked_again() {
        let now = Timestamp(1);
        let windows = [
            window(10, What::Window, true),
            window(20, What::Dock, false),
        ];

        assert!(dock_rewalks(&windows, now).is_empty());
        assert!(dock_rewalks(&[], now).is_empty());
    }
}
