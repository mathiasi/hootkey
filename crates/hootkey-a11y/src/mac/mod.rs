// SPDX-License-Identifier: GPL-3.0-or-later
//! The macOS accessibility provider: D-013 with D-030's changes.
//!
//! - A worker thread keeps one snapshot per on-screen window. It lists the
//!   windows from the window server in z-order and walks only what can be
//!   seen of those that show ([`walk`]). A window is walked when it first
//!   shows, after its app's notifications (debounced and rate-capped per
//!   window, [`Policy`]), and, for the front window, again after a while
//!   without any.
//! - A listener thread holds one `AXObserver` per app and tells the worker
//!   which app sent what. A notification names an element, not its window,
//!   so it schedules all of that app's visible windows. An app that can't
//!   be watched yet is tried again ([`crate::watch`]).
//! - Open menus, the menu bar (the front app's menu titles, and the status
//!   items, inside the groups MenuBarAgent puts Apple's in) and the Dock
//!   are walked too.
//! - [`AccessibilityProvider::snapshot`] never walks: it composes the
//!   newest per-window snapshots into per-monitor ones, in z-order. The
//!   window order alone decides what covers what (D-030).
//!
//! Accessibility and the window list give global points, from the top left
//! of the main display; snapshots are in each display's pixels (D-001).
//! Logs and [`WalkReport`]s carry executable names, roles, counts and
//! times: never window titles, element names or text.

mod ax;
mod desk;
pub mod inspect;
mod observe;
pub mod roles;
mod walk;
mod worker;

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hootkey_core::{GlobalPoint, Monitor, MonitorId, Rect, Role, Timestamp, WindowStack};

use crate::clickable::Item;
use crate::compose::{Composition, MonitorArea, WindowNow, WindowSnapshot, compose};
use crate::geom::ScreenRect;
use crate::schedule::{Policy, Reason};
use crate::visibility::visible_pieces;
use crate::watch::{Try, Watched};
use crate::{A11yError, A11yEvent, A11ySnapshot, AccessibilityProvider, Unavailable, Under};
use desk::{Listed, Listing, NORMAL_LAYER, OVERVIEW_LAYER};
pub use desk::{What, process_cycles, screen_locked, seconds_since_input};
use observe::{Listener, Notice, Scope};
pub use walk::{Bar, Limits, STATUS_DEPTH, Visit, Woke};

/// Whether this process may use accessibility.
pub fn is_trusted() -> bool {
    ax::is_trusted()
}

/// The executable name of the front window's app, such as `Finder`, for
/// logs. Never the window title.
pub fn front_exe() -> Option<String> {
    front(&desk::list()).map(|l| desk::exe_of(l.pid).to_string())
}

/// The executable name of a process, as [`front_exe`] gives it, for logs.
pub fn exe_of(pid: i32) -> String {
    desk::exe_of(pid).to_string()
}

#[derive(Clone, Debug)]
pub struct Config {
    pub policy: Policy,
    /// How long one message to an app may take (D-030: 2 s, since a walk
    /// stalled for up to 1.0 s in Spike H).
    pub messaging_timeout: Duration,
    /// The window list is read again at least this often, in case a
    /// notification was missed.
    pub relist_every: Duration,
    /// The gaps for vision's background loop are composed again at most
    /// this often, and only after something changed.
    pub gaps_every: Duration,
    /// The front window is walked again after this long without a walk
    /// (D-030)...
    pub poll_every: Duration,
    /// ...and after `poll_calm_after` of those walks in a row found
    /// nothing, the wait doubles each time, up to this (M3 plan, open
    /// question 5).
    pub max_poll_gap: Duration,
    pub poll_calm_after: u32,
    /// After this long without input, as capture parks (D-037), the front
    /// window isn't walked without a notification, and calm windows back
    /// off to `policy.idle_calm_gap`. At the next input, seen at the next
    /// listing, both go back and the front window is walked once (M3 plan,
    /// open question 6).
    pub idle_after: Duration,
    /// Apps whose trees are switched on, by bundle identifier (D-030):
    /// Chrome, and Obsidian, whose sleeping tree leaves its whole window to
    /// vision, which then hints its lines of text too (D-075).
    pub wake: Vec<String>,
    /// Apps that show other apps' status item menus, by bundle identifier:
    /// watched for menus from the start, like the apps with status items.
    /// Otherwise the first such menu waits for the window list, up to
    /// `relist_every`: Control Center shows MenuBarAgent's (M3 step 5).
    pub menu_hosts: Vec<String>,
    pub limits: Limits,
    /// Gets one report per walk, for logs.
    pub walks: Option<Sender<WalkReport>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            policy: Policy::default(),
            messaging_timeout: Duration::from_secs(2),
            relist_every: Duration::from_secs(2),
            gaps_every: Duration::from_secs(1),
            poll_every: Duration::from_secs(2),
            max_poll_gap: Duration::from_secs(10),
            poll_calm_after: 3,
            idle_after: Duration::from_secs(60),
            wake: vec!["com.google.Chrome".to_owned(), "md.obsidian".to_owned()],
            menu_hosts: vec!["com.apple.controlcenter".to_owned()],
            limits: Limits {
                max_time: Duration::from_secs(5),
                max_elements: 20_000,
            },
            walks: None,
        }
    }
}

/// The background compositions for the gaps, since the last ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GapStats {
    pub composed: u32,
    pub time: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkOutcome {
    Ok,
    /// The app didn't answer in time; the window keeps its older snapshot.
    Timeout,
    /// No accessibility element was found for the window.
    NotFound,
    /// Its element went while it was walked.
    Gone,
    /// It moved while it was being walked, or since it was listed; it is
    /// listed again, and walked once it stands still.
    Moved,
    /// A menu opened, so the walk stopped for it. The window keeps its
    /// snapshot and is walked again.
    Interrupted,
    Failed,
}

/// What one walk did. No titles, names or text.
#[derive(Clone, Debug)]
pub struct WalkReport {
    pub exe: Arc<str>,
    pub what: What,
    /// The window's subrole, such as `AXStandardWindow`.
    pub subrole: Option<Arc<str>>,
    pub reason: Reason,
    /// The notifications that wanted this walk, by name, since the
    /// window's walk before.
    pub notices: Vec<(&'static str, u32)>,
    pub started: Timestamp,
    pub duration: Duration,
    pub outcome: WalkOutcome,
    /// Elements read, and messages sent to the app for them.
    pub elements: usize,
    pub messages: u64,
    pub clickable: usize,
    /// Clickable elements that appeared, moved or went since the last walk.
    pub changed: usize,
    /// Stopped at a limit, so the snapshot is incomplete.
    pub truncated: bool,
    pub web_area: bool,
    /// The app's tree was switched on after this walk.
    pub woke: Option<Woke>,
    /// For an open menu, how its element was found: `notice` (named by
    /// `AXMenuOpened`), `position` (at the window's centre, among the app's
    /// windows) or `elsewhere` (at the centre, another app's, as for a
    /// status item's menu).
    pub found: Option<&'static str>,
}

/// What [`MacA11y::compose_now`] found, with its cost.
#[derive(Clone, Debug)]
pub struct Composed {
    pub monitors: Vec<(MonitorId, Arc<A11ySnapshot>)>,
    /// The front window then, and its stored walk that the hints came
    /// from: for a dump of them ([`MacA11y::walk_front`]).
    pub front: Option<FrontWindow>,
    pub windows: usize,
    pub unwalked: usize,
    /// Open menus listed, and those of them with a walk.
    pub menus: usize,
    pub menus_walked: usize,
    /// Windows shown as Mission Control's thumbnails, one hint each.
    pub thumbnails: usize,
    pub list_time: Duration,
    pub compose_time: Duration,
}

/// Where the `live` example's drill clicks, in points: the front app's menu
/// titles, every app's status items with the app's executable name and
/// which known item it is (Wi-Fi, Bluetooth, battery), and the front
/// window. Never on the hotkey path.
#[derive(Clone, Debug, Default)]
pub struct DrillTargets {
    pub titles: Vec<ScreenRect>,
    pub status: Vec<(Arc<str>, Option<&'static str>, ScreenRect)>,
    pub front: Option<ScreenRect>,
}

/// Per app with status items, what each item says about itself without
/// what it says ([`walk::status_shapes`]). For the `live` example's scan.
pub fn status_shapes() -> Vec<(Arc<str>, Vec<String>)> {
    let names = walk::Names::default();
    let me = i32::try_from(std::process::id()).ok();
    desk::processes()
        .into_iter()
        .filter(|&pid| Some(pid) != me && desk::is_app(pid))
        .filter_map(|pid| {
            let bar = walk::extras_menu_bar(pid, &names).ok().flatten()?;
            Some((desk::exe_of(pid), walk::status_shapes(&bar, &names)))
        })
        .collect()
}

/// One way of walking the menu bar, as the `live` example's scan compares
/// them: the status item bars to `depth`, the front app's menus to their
/// titles ([`walk::Bar`]).
#[derive(Clone, Debug, Default)]
pub struct MenuBarWalks {
    pub depth: usize,
    /// Each round's time: the bars asked for and walked, as the worker's
    /// walk of the menu bar does.
    pub times: Vec<Duration>,
    /// From the last round: the elements read, and the hints on the menu
    /// bar's strips, as the worker counts them.
    pub elements: usize,
    pub hints: usize,
    /// Per strip of the menu bar, from the last round: the share of its
    /// area that rule D leaves to vision, from 0 to 1.
    pub gaps: Vec<f64>,
    /// Per app with status items, from the last round.
    pub owners: Vec<StatusOwner>,
}

/// The share of `area` that no rect of `known` covers, counted point by
/// point.
fn gap_share(area: ScreenRect, known: &[ScreenRect]) -> f64 {
    let (w, h) = (area.width().max(0), area.height().max(0));
    if w == 0 || h == 0 {
        return 0.0;
    }
    let mut gap = 0i64;
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            if !known.iter().any(|k| k.contains(x, y)) {
                gap += 1;
            }
        }
    }
    gap as f64 / (w * h) as f64
}

/// What one app's status item bar gave in a walk of the menu bar.
#[derive(Clone, Debug)]
pub struct StatusOwner {
    pub exe: Arc<str>,
    /// Its status items' own elements ([`walk::status_items`]).
    pub items: usize,
    /// The hints on the menu bar's strips from its bar.
    pub hints: usize,
    /// Those on a status item's own frame.
    pub on_items: usize,
}

/// Walks the menu bar `rounds` times with the status item bars at each of
/// `depths`, taking turns, on the calling thread. For the `live`
/// example's scan; never on the hotkey path. Roles, frames and counts
/// only: the items' text is read only to find them.
pub fn menu_bar_walks(depths: &[usize], rounds: usize) -> Vec<MenuBarWalks> {
    let names = walk::Names::default();
    let me = i32::try_from(std::process::id()).ok();
    let owners: Vec<i32> = desk::processes()
        .into_iter()
        .filter(|&pid| Some(pid) != me && desk::is_app(pid))
        .filter(|&pid| matches!(walk::extras_menu_bar(pid, &names), Ok(Some(_))))
        .collect();
    let strips: Vec<ScreenRect> = desk::list()
        .into_iter()
        .filter(|l| l.what == What::MenuBar)
        .map(|l| l.rect)
        .collect();
    let Some(clip) = strips.iter().copied().reduce(|a, b| {
        ScreenRect::new(
            a.left.min(b.left),
            a.top.min(b.top),
            a.right.max(b.right),
            a.bottom.max(b.bottom),
        )
    }) else {
        return Vec::new();
    };
    let limits = Config::default().limits;
    let mut out: Vec<MenuBarWalks> = depths
        .iter()
        .map(|&depth| MenuBarWalks {
            depth,
            ..MenuBarWalks::default()
        })
        .collect();
    for _ in 0..rounds {
        for w in &mut out {
            let t = Instant::now();
            let mut bars = Vec::new();
            let front = walk::focused_app(&names).filter(|&pid| Some(pid) != me);
            if let Some(bar) = front.and_then(|pid| walk::menu_bar(pid, &names).ok()?) {
                bars.push((None, walk::Bar::Menus.depth(), bar));
            }
            for &pid in &owners {
                if let Ok(Some(bar)) = walk::extras_menu_bar(pid, &names) {
                    bars.push((Some(pid), w.depth, bar));
                }
            }
            let walked: Vec<_> = bars
                .into_iter()
                .filter_map(|(pid, depth, bar)| {
                    let found = walk::walk(&bar, clip, None, depth, limits, None, &names).ok()?;
                    Some((pid, bar, found))
                })
                .collect();
            w.times.push(t.elapsed());

            let hints = |raw: &[crate::clickable::RawElement]| -> Vec<Item> {
                strips
                    .iter()
                    .flat_map(|&strip| worker::on_strip(raw, strip).0)
                    .collect()
            };
            let all: Vec<_> = walked.iter().flat_map(|(_, _, f)| f.raw.clone()).collect();
            w.elements = walked.iter().map(|(_, _, f)| f.elements).sum();
            w.hints = hints(&all).len();
            w.gaps = strips
                .iter()
                .map(|&strip| gap_share(strip, &worker::on_strip(&all, strip).1))
                .collect();
            w.owners = walked
                .iter()
                .filter_map(|(pid, bar, found)| {
                    let items: Vec<ScreenRect> = walk::status_items(bar, &names)
                        .into_iter()
                        .map(|(_, f)| f)
                        .collect();
                    let hinted = hints(&found.raw);
                    let on_items = hinted
                        .iter()
                        .filter(|h| items.iter().any(|f| walk::same_rect(&h.bounds, f)))
                        .count();
                    Some(StatusOwner {
                        exe: desk::exe_of((*pid)?),
                        items: items.len(),
                        hints: hinted.len(),
                        on_items,
                    })
                })
                .collect();
        }
    }
    out
}

/// The open menus' windows now, by window number and frame. For the `live`
/// example's drill, which times when a menu shows. Never on the hotkey path.
pub fn menu_windows() -> Vec<(u32, ScreenRect)> {
    desk::list()
        .into_iter()
        .filter(|l| l.what == What::Menu)
        .map(|l| (l.id, l.rect))
        .collect()
}

/// Finds the [`DrillTargets`] now, on the calling thread.
pub fn drill_targets() -> DrillTargets {
    let names = walk::Names::default();
    let titles = walk::focused_app(&names)
        .and_then(|pid| walk::menu_bar(pid, &names).ok()?)
        .map(|bar| walk::children_frames(&bar, &names))
        .unwrap_or_default();
    let me = i32::try_from(std::process::id()).ok();
    let status = desk::processes()
        .into_iter()
        .filter(|&pid| Some(pid) != me && desk::is_app(pid))
        .filter_map(|pid| {
            let bar = walk::extras_menu_bar(pid, &names).ok().flatten()?;
            Some((desk::exe_of(pid), bar))
        })
        .flat_map(|(exe, bar)| {
            walk::status_items(&bar, &names)
                .into_iter()
                .map(move |(kind, f)| (exe.clone(), kind, f))
        })
        .collect();
    DrillTargets {
        titles,
        status,
        front: front(&desk::list()).map(|l| l.rect),
    }
}

/// A fresh walk of the front window against its snapshot: how stale its
/// hints are. For measurements only: [`MacA11y::check_front`] walks on the
/// calling thread.
#[derive(Clone, Debug)]
pub struct Freshness {
    pub exe: Arc<str>,
    /// How old the snapshot was; `None` without one.
    pub age: Option<Duration>,
    /// Clickable elements in the snapshot, and in the fresh walk.
    pub stored: usize,
    pub fresh: usize,
    /// Those in one but not the other: appeared, moved or gone.
    pub differ: usize,
    pub walk_time: Duration,
}

/// A window's stored walk, as compose took it for the hints.
#[derive(Clone, Copy, Debug)]
pub struct StoredWalk {
    /// When that walk started.
    pub taken_at: Timestamp,
    /// The window's frame then.
    pub window: ScreenRect,
    /// The clickable elements it found.
    pub items: usize,
    /// False when the newest walk failed, so this one is older.
    pub complete: bool,
}

impl StoredWalk {
    fn of(s: &WindowSnapshot) -> Self {
        Self {
            taken_at: s.taken_at,
            window: s.rect,
            items: s.items.len(),
            complete: s.complete,
        }
    }
}

/// The front window when the hints were composed.
#[derive(Clone, Copy, Debug)]
pub struct FrontWindow {
    /// Its window server number.
    pub id: u32,
    /// Its stored walk that compose used; `None` when it had none.
    pub stored: Option<StoredWalk>,
}

/// The front window, walked now with every element it read
/// ([`MacA11y::walk_front`]).
#[derive(Clone, Debug)]
pub struct FrontWalk {
    pub exe: String,
    pub window: ScreenRect,
    /// In walk order; each names its parent's index.
    pub visits: Vec<Visit>,
    /// The walk reached a limit, so some elements are missing.
    pub truncated: bool,
    /// Elements that couldn't be read, usually because they had just gone.
    pub errors: usize,
    pub walk_time: Duration,
}

impl Composed {
    fn get(&self, monitor: MonitorId) -> Option<Arc<A11ySnapshot>> {
        self.monitors
            .iter()
            .find(|(id, _)| *id == monitor)
            .map(|(_, s)| s.clone())
    }
}

/// What the worker walks: a window by its window server number, or the
/// menu bar, which is one walk for every display's strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Target {
    Window(u32),
    MenuBar,
}

enum Msg {
    Notice(Notice),
    /// How the listener's try at watching an app went.
    Watched(Try<Scope>, Watched),
    Invalidate(Option<MonitorId>),
    /// List the windows again.
    Relist,
    /// The monitors changed: list the windows again, and walk the Dock
    /// again over the next seconds.
    Displays,
    Stop,
}

#[derive(Default)]
struct State {
    /// By window server number. The menu bar's strips each have their own.
    snapshots: HashMap<u32, Arc<WindowSnapshot>>,
    walking: Option<Target>,
    monitors: Vec<MonitorArea>,
    generation: u64,
    /// Raised when a window's elements or known areas changed, or it went.
    changes: u64,
    /// The worker's newest listing, topmost first, and a count raised each
    /// time it differed from the one before.
    listing: Arc<Vec<WindowNow<u32>>>,
    layout: u64,
    /// By that listing ([`fullscreen`]): the monitor, and the app's process.
    fullscreen: Option<(MonitorId, i32)>,
    /// What the Dock's items take up. Its window covers the whole display.
    dock_area: Option<ScreenRect>,
}

impl State {
    fn gaps_key(&self) -> (u64, u64) {
        (self.changes, self.layout)
    }
}

/// The newest background composition, for [`AccessibilityProvider::gaps`].
struct Background {
    key: (u64, u64),
    at: Timestamp,
    gaps: Vec<(MonitorId, Arc<[Rect]>)>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Signalled whenever a walk ends.
    walked: Condvar,
    subscribers: Mutex<Vec<SyncSender<A11yEvent>>>,
    /// Set by the listener when an app says a menu opened; a walk of a
    /// window stops for it.
    menu_opened: Arc<AtomicBool>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn emit(&self, event: A11yEvent) {
        lock(&self.subscribers).retain(|tx| match tx.try_send(event) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        });
    }

    /// The windows on each monitor in `listing`, for vision's background
    /// loop (D-079). Nothing without a listing: no list isn't no windows.
    fn stacks(&self, listing: Option<Listing>) -> Vec<(MonitorId, Arc<WindowStack>)> {
        let Some(listing) = listing else {
            return Vec::new();
        };
        let state = lock(&self.state);
        let windows = windows_now(&listing.windows, state.dock_area);
        state
            .monitors
            .iter()
            .map(|m| (m.id, stack(&windows, m)))
            .collect()
    }
}

/// The windows as compose takes them. The Dock counts only where its
/// items are, once a walk found them.
fn windows_now(listed: &[Listed], dock_area: Option<ScreenRect>) -> Vec<WindowNow<u32>> {
    listed
        .iter()
        .filter_map(|l| {
            let rect = match l.what {
                What::Dock => dock_area?,
                _ => l.rect,
            };
            // The list leaves the desktop out.
            Some(WindowNow {
                key: l.id,
                rect,
                desktop: false,
            })
        })
        .collect()
}

/// Those of `windows` on `m`, for vision to tell which window it read a tile
/// from (D-079). `windows` are [`windows_now`]'s, both at the hotkey and for
/// the background loop: with the Dock at its window's frame in one and at
/// its items' in the other, all of it would count as another window. An
/// empty one is an empty desktop, which the list leaves out.
fn stack(windows: &[WindowNow<u32>], m: &MonitorArea) -> Arc<WindowStack> {
    Arc::new(m.stack(windows.iter().map(|w| (i64::from(w.key), w.rect))))
}

/// Mission Control's thumbnails (D-062), each as a snapshot of one button
/// over its frame: a click anywhere on a thumbnail picks its window. The
/// window list gives a thumbnail's frame as the window's, and its walks
/// fail. A window counts while Mission Control's backdrop is up where its
/// centre is, and it is below the backdrop. It must also have no walk, or
/// show smaller than its walk both ways, so that a window at its full size
/// keeps its elements whatever else shows at the backdrop's layer.
fn thumbnails(
    listed: &[Listed],
    overviews: &[ScreenRect],
    snapshots: &HashMap<u32, Arc<WindowSnapshot>>,
    at: Timestamp,
) -> Vec<(u32, Arc<WindowSnapshot>)> {
    if overviews.is_empty() {
        return Vec::new();
    }
    listed
        .iter()
        .filter(|l| l.what == What::Window && l.layer < OVERVIEW_LAYER)
        .filter(|l| {
            let (x, y) = l.rect.center();
            overviews.iter().any(|o| o.contains(x, y))
        })
        .filter(|l| {
            snapshots.get(&l.id).is_none_or(|s| {
                l.rect.width() < s.rect.width() && l.rect.height() < s.rect.height()
            })
        })
        .map(|l| {
            let snapshot = WindowSnapshot {
                rect: l.rect,
                items: vec![Item {
                    bounds: l.rect,
                    role: Role::Button,
                    own_action: false,
                }],
                known: vec![l.rect],
                taken_at: at,
                complete: true,
            };
            (l.id, Arc::new(snapshot))
        })
        .collect()
}

/// Whether the Dock's window shows: some of it on a monitor and not under
/// the windows above it. The Dock is walked by this, never by where its
/// last walk found its items. That walk can find them hidden, and then no
/// walk could ever move them: on 2026-12-06 one found no items, and for two
/// days after, the Dock's notifications never got it walked again, so where
/// it found them can't have counted as showing.
fn dock_shows(listed: &[Listed], monitors: &[ScreenRect]) -> bool {
    let Some(i) = listed.iter().position(|l| l.what == What::Dock) else {
        return false;
    };
    // Above it are menus, the menu bar's strips and the like: none is the
    // Dock, so each covers its whole rectangle.
    let rects: Vec<ScreenRect> = listed[..=i].iter().map(|l| l.rect).collect();
    monitors
        .iter()
        .any(|m| !visible_pieces(&rects, i, m).is_empty())
}

/// The topmost window at a point. The Dock counts only where its items are,
/// as in [`windows_now`]: its window covers its whole display, above apps'
/// windows, and took every click there (seen 2026-12-03).
fn topmost_at(listed: &[Listed], dock_area: Option<ScreenRect>, x: i32, y: i32) -> Option<&Listed> {
    listed.iter().find(|l| match l.what {
        What::Dock => dock_area.is_some_and(|a| a.contains(x, y)),
        _ => l.rect.contains(x, y),
    })
}

/// What is on top at a point in global points, rounded as a click there
/// is: the window, by its number and frame, as [`topmost_at`] finds it.
fn under_at(listed: &[Listed], dock_area: Option<ScreenRect>, p: GlobalPoint) -> Under {
    let (x, y) = (p.x.round() as i32, p.y.round() as i32);
    topmost_at(listed, dock_area, x, y).map_or(Under::Nothing, |l| Under::Window {
        id: i64::from(l.id),
        frame: l.rect,
    })
}

/// The front window: the topmost normal one. Menus and other windows above
/// the normal layer never are.
fn front(listed: &[Listed]) -> Option<&Listed> {
    listed
        .iter()
        .find(|l| l.what == What::Window && l.layer == NORMAL_LAYER)
}

/// The monitor that a full-screen app is in front on, and the app's process
/// (D-038): a window of the app in front is exactly as large as a display.
/// Windows of the app's own may lie on top of it, as its toolbar's may.
///
/// The menu bar keeps other windows smaller than the display, unless it is
/// set to hide itself: then a window that fills the display counts too.
fn fullscreen(listed: &[Listed], monitors: &[MonitorArea]) -> Option<(MonitorId, i32)> {
    let pid = front(listed)?.pid;
    listed
        .iter()
        .filter(|l| l.what == What::Window && l.layer == NORMAL_LAYER)
        .take_while(|l| l.pid == pid)
        .find_map(|l| monitors.iter().find(|m| m.rect == l.rect))
        .map(|m| (m.id, pid))
}

/// One invoke's composition, or why it had none.
type InvokeComposition = Result<Arc<Composed>, Unavailable>;

pub struct MacA11y {
    shared: Arc<Shared>,
    tx: Sender<Msg>,
    worker: Option<JoinHandle<()>>,
    listener: Listener,
    /// The engine asks once per monitor with the same deadline, so one
    /// composition, or one failed listing, serves the whole invoke.
    last: Mutex<Option<(Timestamp, InvokeComposition)>>,
    gaps_every: Duration,
    background: Mutex<Option<Background>>,
    gap_stats: Mutex<GapStats>,
}

impl std::fmt::Debug for MacA11y {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = lock(&self.shared.state);
        f.debug_struct("MacA11y")
            .field("windows", &state.snapshots.len())
            .field("generation", &state.generation)
            .finish_non_exhaustive()
    }
}

impl MacA11y {
    /// Starts the worker and the listener. Only one should run per process:
    /// the messaging timeout is the process's.
    pub fn start(monitors: &[Monitor], config: Config) -> Result<Self, A11yError> {
        if !ax::is_trusted() {
            return Err(A11yError::Os(
                "Accessibility is off for this app (Privacy & Security)".into(),
            ));
        }
        ax::set_timeout(config.messaging_timeout);
        let shared = Arc::new(Shared::default());
        lock(&shared.state).monitors = monitors.iter().map(MonitorArea::from_monitor).collect();
        let (tx, rx) = channel();
        let listener = Listener::start(tx.clone(), shared.menu_opened.clone())?;
        let watcher = listener.watcher();
        let worker_shared = shared.clone();
        let gaps_every = config.gaps_every;
        let worker = thread::Builder::new()
            .name("hootkey-a11y".into())
            .spawn(move || worker::run(worker_shared, &rx, config, watcher))
            .map_err(|e| A11yError::Os(format!("spawning the worker: {e}")))?;
        Ok(Self {
            shared,
            tx,
            worker: Some(worker),
            listener,
            last: Mutex::new(None),
            gaps_every,
            background: Mutex::new(None),
            gap_stats: Mutex::new(GapStats::default()),
        })
    }

    /// After a display change.
    pub fn set_monitors(&self, monitors: &[Monitor]) {
        {
            let mut state = lock(&self.shared.state);
            state.monitors = monitors.iter().map(MonitorArea::from_monitor).collect();
            // Until the next listing.
            state.fullscreen = None;
        }
        *lock(&self.last) = None;
        *lock(&self.background) = None;
        let _ = self.tx.send(Msg::Displays);
    }

    /// The executable name of the app whose window is topmost at a point,
    /// and what that window is, for logs. None on the desktop, which is in
    /// no listed window, and on the Dock until a walk has found its items.
    pub fn window_at(&self, x: i32, y: i32) -> Option<(String, What)> {
        let dock_area = lock(&self.shared.state).dock_area;
        topmost_at(&desk::list(), dock_area, x, y)
            .map(|l| (desk::exe_of(l.pid).to_string(), l.what))
    }

    /// The monitor a full-screen app is in front on, and the app's
    /// executable name, for logs. By the worker's newest listing, so it
    /// costs no listing of its own.
    pub fn fullscreen(&self) -> Option<(MonitorId, String)> {
        let (monitor, pid) = lock(&self.shared.state).fullscreen?;
        Some((monitor, desk::exe_of(pid).to_string()))
    }

    /// Whether the worker's thread has ended, which before this is dropped
    /// only a panic does. Snapshots are composed from its last walks from
    /// then on, so what changed since is missing or out of place, and while
    /// the window it was walking is in front, each waits for its deadline.
    /// Only another provider walks again.
    pub fn worker_panicked(&self) -> bool {
        self.worker.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// The background compositions since the last call, for the log.
    pub fn take_gap_stats(&self) -> GapStats {
        std::mem::take(&mut *lock(&self.gap_stats))
    }

    /// Composes the gaps from the worker's newest listing. `None` before
    /// the first listing.
    fn compose_background(&self, now: Timestamp) -> Option<Background> {
        let (windows, snapshots, monitors, generation, key) = {
            let state = lock(&self.shared.state);
            if state.listing.is_empty() {
                return None;
            }
            let windows = state.listing.clone();
            let snapshots: HashMap<u32, Arc<WindowSnapshot>> = windows
                .iter()
                .filter_map(|w| state.snapshots.get(&w.key).map(|s| (w.key, s.clone())))
                .collect();
            (
                windows,
                snapshots,
                state.monitors.clone(),
                state.generation,
                state.gaps_key(),
            )
        };
        let t = Instant::now();
        let c = compose(
            &windows,
            &snapshots,
            &monitors,
            generation,
            now,
            |_, _, _| true,
        );
        let mut stats = lock(&self.gap_stats);
        stats.composed += 1;
        stats.time += t.elapsed();
        Some(Background {
            key,
            at: now,
            gaps: c
                .monitors
                .into_iter()
                .map(|(id, s)| (id, Arc::from(s.gaps)))
                .collect(),
        })
    }

    /// Lists the windows and composes every monitor's snapshot now, on the
    /// calling thread, without waiting for a walk. No list isn't no
    /// windows: then nothing is composed.
    pub fn compose_now(&self) -> Result<Composed, Unavailable> {
        let t = Instant::now();
        let listing = desk::try_listing().ok_or(Unavailable::NoWindowList)?;
        Ok(Self::compose_listed(&self.shared, &listing, t, t.elapsed()))
    }

    fn compose_listed(
        shared: &Shared,
        listing: &Listing,
        t: Instant,
        list_time: Duration,
    ) -> Composed {
        let listed = &listing.windows;
        // A menu's window can show another menu, as when sliding along the
        // menu bar ([`walk::same_menu`]).
        let menus_at: HashMap<u32, ScreenRect> = listed
            .iter()
            .filter(|l| l.what == What::Menu)
            .map(|l| (l.id, l.rect))
            .collect();
        let (windows, mut snapshots, monitors, generation) = {
            let state = lock(&shared.state);
            let windows = windows_now(listed, state.dock_area);
            let snapshots: HashMap<u32, Arc<WindowSnapshot>> = windows
                .iter()
                .filter_map(|w| {
                    let s = state.snapshots.get(&w.key)?;
                    let here = menus_at
                        .get(&w.key)
                        .is_none_or(|r| walk::same_menu(&s.rect, r));
                    here.then(|| (w.key, s.clone()))
                })
                .collect();
            (windows, snapshots, state.monitors.clone(), state.generation)
        };
        let menus: Vec<u32> = listed
            .iter()
            .filter(|l| l.what == What::Menu)
            .map(|l| l.id)
            .collect();
        let menus_walked = menus.iter().filter(|id| snapshots.contains_key(id)).count();
        let now = Timestamp::now();
        let thumbnails = thumbnails(listed, &listing.overviews, &snapshots, now);
        let thumbnail_count = thumbnails.len();
        snapshots.extend(thumbnails);
        // The front window's snapshot as compose takes it: in Mission
        // Control, its thumbnail's.
        let front = front(listed).map(|f| FrontWindow {
            id: f.id,
            stored: snapshots.get(&f.id).map(|s| StoredWalk::of(s)),
        });
        let Composition {
            monitors: per_monitor,
            unwalked,
            ..
        } = compose(
            &windows,
            &snapshots,
            &monitors,
            generation,
            now,
            |_, _, _| true,
        );
        Composed {
            // One snapshot per monitor, in the monitors' order.
            monitors: per_monitor
                .into_iter()
                .zip(&monitors)
                .map(|((id, mut s), m)| {
                    s.windows = Some(stack(&windows, m));
                    (id, Arc::new(s))
                })
                .collect(),
            front,
            windows: windows.len(),
            unwalked,
            menus: menus.len(),
            menus_walked,
            thumbnails: thumbnail_count,
            list_time,
            compose_time: t.elapsed().saturating_sub(list_time),
        }
    }

    /// Walks the front window now, on the calling thread, and compares
    /// what it finds with the window's snapshot. For the `live` example's
    /// measure of stale hints; never on the hotkey path.
    pub fn check_front(&self) -> Option<Freshness> {
        let listed = desk::list();
        let f = front(&listed)?;
        let nth = listed
            .iter()
            .take_while(|l| l.id != f.id)
            .filter(|l| l.what == What::Window && l.pid == f.pid && l.rect == f.rect)
            .count();
        let names = walk::Names::default();
        let t = Instant::now();
        let root = walk::find_window(f.pid, f.rect, nth, &names).ok()?;
        let limits = Config::default().limits;
        let found = walk::walk(&root, f.rect, Some(f.rect), 200, limits, None, &names).ok()?;
        let walk_time = t.elapsed();
        let fresh = crate::clickable::clickable(&found.raw, f.rect);
        let stored = lock(&self.shared.state).snapshots.get(&f.id).cloned();
        let now = Timestamp::now();
        let (age, stored) = match stored {
            Some(s) => {
                // As compose does: a window that only moved takes its
                // elements along.
                let (dx, dy) = if s.rect.same_size(&f.rect) {
                    (f.rect.left - s.rect.left, f.rect.top - s.rect.top)
                } else {
                    (0, 0)
                };
                let items: Vec<_> = s
                    .items
                    .iter()
                    .map(|i| crate::clickable::Item {
                        bounds: i.bounds.offset(dx, dy),
                        ..*i
                    })
                    .collect();
                (Some(now.duration_since(s.taken_at)), items)
            }
            None => (None, Vec::new()),
        };
        Some(Freshness {
            exe: desk::exe_of(f.pid),
            age,
            stored: stored.len(),
            fresh: fresh.len(),
            differ: worker::changed_count(&stored, &fresh),
            walk_time,
        })
    }

    /// Walks the hotkey's front window again now, on the calling thread,
    /// recording every element it reads: for a dump of what the hints are
    /// on, which the user asks for. The same window by its number, or an
    /// error if it went. Never on the hotkey path.
    pub fn walk_front(&self, at_hotkey: FrontWindow) -> Result<FrontWalk, String> {
        // Accessibility finds a window by its app, frame and place among
        // the app's windows with that frame, not by its number: where it
        // was at both ends of the walk. Its place is counted with the
        // frames matched as `find_window` matches them, within 2 units.
        let place = |listed: &[Listed]| {
            let f = listed.iter().find(|l| l.id == at_hotkey.id)?;
            let nth = listed
                .iter()
                .take_while(|l| l.id != f.id)
                .filter(|l| {
                    l.what == What::Window && l.pid == f.pid && walk::same_rect(&l.rect, &f.rect)
                })
                .count();
            Some((f.pid, f.rect, nth))
        };
        let (pid, rect, nth) = place(&desk::list()).ok_or("the hotkey's front window went")?;
        let names = walk::Names::default();
        let t = Instant::now();
        let root = walk::find_window(pid, rect, nth, &names).map_err(|e| format!("{e:?}"))?;
        let limits = Config::default().limits;
        let (walked, visits) = walk::walk_recorded(&root, rect, Some(rect), 200, limits, &names)
            .map_err(|e| format!("{e:?}"))?;
        let walk_time = t.elapsed();
        if place(&desk::list()) != Some((pid, rect, nth)) {
            // Another window may have been found in its place.
            return Err("the hotkey's front window moved or went during the walk".into());
        }
        Ok(FrontWalk {
            exe: desk::exe_of(pid).to_string(),
            window: rect,
            visits,
            truncated: walked.truncated,
            errors: walked.errors,
            walk_time,
        })
    }

    /// Walks each open menu now, on the calling thread, and compares what it
    /// finds with the walk a hotkey press would use. For the `live`
    /// example's drill; never on the hotkey path.
    pub fn check_menus(&self) -> Vec<Freshness> {
        let listed = desk::list();
        let names = walk::Names::default();
        let limits = Config::default().limits;
        listed
            .iter()
            .filter(|l| l.what == What::Menu)
            .map(|l| {
                let t = Instant::now();
                let fresh = walk::find_menu(l.pid, l.rect, &[], &names)
                    .ok()
                    .and_then(|(menu, _, frame)| {
                        let clip = walk::menu_area(l.rect, frame);
                        walk::walk(&menu, clip, frame, 200, limits, None, &names).ok()
                    })
                    .map(|found| crate::clickable::clickable(&found.raw, l.rect))
                    .unwrap_or_default();
                let walk_time = t.elapsed();
                let stored = lock(&self.shared.state)
                    .snapshots
                    .get(&l.id)
                    .filter(|s| walk::same_menu(&s.rect, &l.rect))
                    .cloned();
                let now = Timestamp::now();
                let (age, stored) = match stored {
                    Some(s) => (Some(now.duration_since(s.taken_at)), s.items.to_vec()),
                    None => (None, Vec::new()),
                };
                Freshness {
                    exe: desk::exe_of(l.pid),
                    age,
                    stored: stored.len(),
                    fresh: fresh.len(),
                    differ: worker::changed_count(&stored, &fresh),
                    walk_time,
                }
            })
            .collect()
    }

    /// The composition the newest invoke used, for its log line; `None`
    /// when it had none.
    pub fn last_composed(&self) -> Option<Arc<Composed>> {
        lock(&self.last)
            .as_ref()
            .and_then(|(_, c)| c.as_ref().ok().cloned())
    }

    /// The hotkey's composition: one listing, then the walks it waits for
    /// until `deadline`. No list isn't no windows.
    fn compose_for(&self, deadline: Timestamp) -> InvokeComposition {
        let t = Instant::now();
        let listing = desk::try_listing().ok_or(Unavailable::NoWindowList)?;
        let list_time = t.elapsed();
        self.wait_for_walks(&listing.windows, deadline);
        let c = Arc::new(Self::compose_listed(&self.shared, &listing, t, list_time));
        if c.menus_walked < c.menus {
            // Walked for the next press, not this one (D-013).
            let _ = self.tx.send(Msg::Relist);
        }
        Ok(c)
    }

    /// Waits until `deadline` at most while the front window, or a menu or
    /// other window above it, is being walked, so a walk that is nearly
    /// done can still be used.
    fn wait_for_walks(&self, listed: &[Listed], deadline: Timestamp) {
        let Some(front) = listed
            .iter()
            .position(|l| l.what == What::Window && l.layer == NORMAL_LAYER)
        else {
            return;
        };
        let above: Vec<u32> = listed[..=front].iter().map(|l| l.id).collect();
        let waits =
            |t: Option<Target>| matches!(t, Some(Target::Window(id)) if above.contains(&id));
        let mut state = lock(&self.shared.state);
        while waits(state.walking) {
            let now = Timestamp::now();
            if now >= deadline {
                break;
            }
            state = self
                .shared
                .walked
                .wait_timeout(state, deadline.duration_since(now))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl AccessibilityProvider for MacA11y {
    fn snapshot(
        &self,
        monitor: MonitorId,
        deadline: Timestamp,
    ) -> Result<Arc<A11ySnapshot>, Unavailable> {
        let cached = lock(&self.last)
            .as_ref()
            .filter(|(d, _)| *d == deadline)
            .map(|(_, c)| c.clone());
        let composed = match cached {
            Some(c) => c,
            None => {
                let c = self.compose_for(deadline);
                *lock(&self.last) = Some((deadline, c.clone()));
                c
            }
        }?;
        composed.get(monitor).ok_or(Unavailable::UnknownMonitor)
    }

    fn invalidate(&self, monitor: Option<MonitorId>) {
        let _ = self.tx.send(Msg::Invalidate(monitor));
    }

    fn subscribe(&self) -> Receiver<A11yEvent> {
        let (tx, rx) = sync_channel(64);
        lock(&self.shared.subscribers).push(tx);
        rx
    }

    /// One window listing, as the hotkey path's, and a lookup per point.
    /// `None` without a listing: no list isn't no windows.
    fn under(&self, points: &[GlobalPoint]) -> Option<Vec<Under>> {
        let listed = desk::try_listing()?.windows;
        let dock_area = lock(&self.shared.state).dock_area;
        Some(
            points
                .iter()
                .map(|&p| under_at(&listed, dock_area, p))
                .collect(),
        )
    }

    /// One window listing, as the hotkey's.
    fn windows(&self) -> Vec<(MonitorId, Arc<WindowStack>)> {
        self.shared.stacks(desk::try_listing())
    }

    fn gaps(&self, monitor: MonitorId) -> Option<Arc<[Rect]>> {
        let mut background = lock(&self.background);
        let now = Timestamp::now();
        let key = lock(&self.shared.state).gaps_key();
        let again = background
            .as_ref()
            .is_none_or(|b| b.key != key && now >= b.at.saturating_add(self.gaps_every));
        if again && let Some(b) = self.compose_background(now) {
            *background = Some(b);
        }
        background
            .as_ref()?
            .gaps
            .iter()
            .find(|(id, _)| *id == monitor)
            .map(|(_, g)| g.clone())
    }
}

impl Drop for MacA11y {
    fn drop(&mut self) {
        self.listener.stop();
        let _ = self.tx.send(Msg::Stop);
        if let Some(worker) = self.worker.take() {
            // At most one message long: the messaging timeout.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::{Point, StackedWindow};

    use super::*;

    fn listed(id: u32, layer: i32, what: What, rect: ScreenRect) -> Listed {
        Listed {
            id,
            pid: 1,
            layer,
            rect,
            what,
        }
    }

    #[test]
    fn the_dock_counts_only_where_its_items_are() {
        let display = ScreenRect::new(0, 0, 1000, 800);
        let list = [
            listed(1, 24, What::MenuBar, ScreenRect::new(0, 0, 1000, 24)),
            listed(2, 20, What::Dock, display),
            listed(3, 0, What::Window, ScreenRect::new(10, 30, 500, 500)),
        ];
        let without: Vec<u32> = windows_now(&list, None).iter().map(|w| w.key).collect();
        assert_eq!(without, [1, 3]);
        let area = ScreenRect::new(300, 740, 700, 800);
        let with = windows_now(&list, Some(area));
        assert_eq!((with[1].key, with[1].rect), (2, area));
    }

    #[test]
    fn a_point_is_the_docks_only_on_its_items() {
        let list = [
            listed(1, 24, What::MenuBar, ScreenRect::new(0, 0, 1000, 24)),
            listed(2, 20, What::Dock, ScreenRect::new(0, 0, 1000, 800)),
            listed(3, 0, What::Window, ScreenRect::new(10, 30, 500, 500)),
        ];
        let dock = Some(ScreenRect::new(300, 740, 700, 800));
        let at = |x, y, dock| topmost_at(&list, dock, x, y).map(|l| l.id);
        assert_eq!(at(100, 100, dock), Some(3), "in a window");
        assert_eq!(at(500, 760, dock), Some(2), "on the Dock's items");
        assert_eq!(at(800, 600, dock), None, "on the desktop");
        assert_eq!(at(500, 10, dock), Some(1), "on the menu bar");
        assert_eq!(at(500, 760, None), None, "the Dock not walked yet");
    }

    #[test]
    fn what_is_under_a_point_is_the_topmost_window_with_its_frame() {
        let window = ScreenRect::new(10, 30, 500, 500);
        let list = [
            listed(1, 24, What::MenuBar, ScreenRect::new(0, 0, 1000, 24)),
            listed(2, 20, What::Dock, ScreenRect::new(0, 0, 1000, 800)),
            listed(3, 0, What::Window, window),
        ];
        let dock = Some(ScreenRect::new(300, 740, 700, 800));
        let under = |x, y| under_at(&list, dock, GlobalPoint::new(x, y));
        assert_eq!(
            under(100.4, 99.6),
            Under::Window {
                id: 3,
                frame: window
            }
        );
        assert_eq!(under(800.0, 600.0), Under::Nothing, "the desktop");
        // Rounded as the click is: 9.5 goes to 10, inside the window.
        assert_eq!(under(9.5, 100.0), under(10.0, 100.0));
        assert_eq!(under(9.4, 100.0), Under::Nothing);
    }

    #[test]
    fn the_dock_shows_by_its_window_not_where_its_items_were() {
        let display = ScreenRect::new(0, 0, 1000, 800);
        let monitors = [display];
        let list = [
            listed(1, 24, What::MenuBar, ScreenRect::new(0, 0, 1000, 24)),
            listed(2, 20, What::Dock, display),
            listed(3, 0, What::Window, ScreenRect::new(0, 24, 1000, 740)),
        ];
        // A walk found the Dock's items in two rows of pixels at the
        // bottom: too thin to count as showing, so judged by them the
        // Dock would never be walked again.
        let sliver = ScreenRect::new(300, 798, 700, 800);
        let windows = windows_now(&list, Some(sliver));
        let rects: Vec<ScreenRect> = windows.iter().map(|w| w.rect).collect();
        assert_eq!(
            crate::visibility::visible_windows(&rects, &monitors),
            [true, false, true]
        );
        assert!(dock_shows(&list, &monitors));
    }

    #[test]
    fn the_dock_doesnt_show_under_a_window_over_its_whole_display() {
        let display = ScreenRect::new(0, 0, 1000, 800);
        let list = [
            listed(1, 2000, What::Window, display),
            listed(2, 20, What::Dock, display),
        ];
        assert!(!dock_shows(&list, &[display]));
        assert!(!dock_shows(&list[..1], &[display]), "no Dock listed");
        assert!(dock_shows(&list[1..], &[display]));
    }

    #[test]
    fn menus_and_the_dock_are_never_the_front_window() {
        let r = ScreenRect::new(0, 0, 100, 100);
        let list = [
            listed(1, 101, What::Menu, r),
            listed(2, 20, What::Dock, r),
            listed(3, 3, What::Window, r),
            listed(4, 0, What::Window, r),
        ];
        assert_eq!(front(&list).map(|l| l.id), Some(4));
    }

    fn walked(rect: ScreenRect, items: &[ScreenRect]) -> Arc<WindowSnapshot> {
        Arc::new(WindowSnapshot {
            rect,
            items: items
                .iter()
                .map(|&bounds| Item {
                    bounds,
                    role: Role::Link,
                    own_action: false,
                })
                .collect(),
            known: Vec::new(),
            taken_at: Timestamp::now(),
            complete: true,
        })
    }

    /// The Dell in Mission Control on 2026-12-09, in points: Chrome's
    /// window, walked at 3008×1574, shown at 949×497; Notes', never walked,
    /// at 591×294.
    struct MissionControl {
        display: ScreenRect,
        dock: ScreenRect,
        list: Vec<Listed>,
        snapshots: HashMap<u32, Arc<WindowSnapshot>>,
        chrome: ScreenRect,
        notes: ScreenRect,
    }

    fn mission_control() -> MissionControl {
        let display = ScreenRect::new(0, 0, 3008, 1692);
        let menu_bar = ScreenRect::new(0, 0, 3008, 30);
        let dock = ScreenRect::new(800, 1610, 2200, 1692);
        let full = ScreenRect::new(0, 30, 3008, 1604);
        let chrome = ScreenRect::new(1571, 1094, 2520, 1591);
        let notes = ScreenRect::new(2349, 103, 2940, 397);
        let list = vec![
            listed(1, 24, What::MenuBar, menu_bar),
            listed(2, 20, What::Dock, display),
            listed(3, 0, What::Window, chrome),
            listed(4, 0, What::Window, notes),
        ];
        // One of Chrome's links lies where its thumbnail now is.
        let link = ScreenRect::new(1600, 1200, 1700, 1230);
        let snapshots = HashMap::from([
            (1, walked(menu_bar, &[])),
            (2, walked(dock, &[])),
            (3, walked(full, &[link])),
        ]);
        MissionControl {
            display,
            dock,
            list,
            snapshots,
            chrome,
            notes,
        }
    }

    #[test]
    fn mission_controls_windows_are_thumbnails() {
        let mc = mission_control();
        let at = Timestamp::now();
        let keys = |overviews: &[ScreenRect]| -> Vec<u32> {
            thumbnails(&mc.list, overviews, &mc.snapshots, at)
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        };
        assert_eq!(keys(&[mc.display]), [3, 4]);
        assert!(keys(&[]).is_empty(), "Mission Control isn't up");
        let other = ScreenRect::new(3008, 642, 4688, 1692);
        assert!(keys(&[other]).is_empty(), "up on another display");

        let (_, chrome) = &thumbnails(&mc.list, &[mc.display], &mc.snapshots, at)[0];
        assert_eq!(chrome.rect, mc.chrome);
        assert_eq!(chrome.items.len(), 1);
        assert_eq!(chrome.items[0].bounds, mc.chrome);
        assert!(chrome.complete);
    }

    #[test]
    fn a_window_as_large_as_its_walk_keeps_its_elements() {
        let mut mc = mission_control();
        mc.snapshots.insert(4, walked(mc.notes, &[]));
        let keys: Vec<u32> = thumbnails(&mc.list, &[mc.display], &mc.snapshots, Timestamp::now())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, [3], "Notes is at the size it was walked at");
    }

    #[test]
    fn a_thumbnail_gets_one_hint_at_its_centre() {
        let mc = mission_control();
        let monitor = MonitorArea {
            id: MonitorId(2),
            rect: mc.display,
            cell_px: 16,
            px_per_unit: 2,
        };
        let windows = windows_now(&mc.list, Some(mc.dock));
        let compose_with = |snapshots: &HashMap<u32, Arc<WindowSnapshot>>| {
            compose(
                &windows,
                snapshots,
                &[monitor],
                1,
                Timestamp::now(),
                |_, _, _| true,
            )
        };

        // As before: Chrome's link at its old place, cut to the thumbnail,
        // and Notes unwalked.
        let before = compose_with(&mc.snapshots);
        assert_eq!(before.unwalked, 1);
        assert_eq!(before.monitors[0].1.elements.len(), 1);
        assert!(!before.monitors[0].1.complete);

        let mut snapshots = mc.snapshots.clone();
        snapshots.extend(thumbnails(
            &mc.list,
            &[mc.display],
            &snapshots,
            Timestamp::now(),
        ));
        let after = compose_with(&snapshots);
        assert_eq!(after.unwalked, 0);
        let s = &after.monitors[0].1;
        assert!(s.complete);
        let clicks: Vec<(i32, i32)> = s
            .elements
            .iter()
            .map(|e| (e.click_point.x, e.click_point.y))
            .collect();
        let local = |r: ScreenRect| {
            let (x, y) = r.center();
            (x * 2, y * 2)
        };
        assert_eq!(clicks, [local(mc.chrome), local(mc.notes)]);
        assert!(s.elements.iter().all(|e| e.role == Role::Button));
    }

    /// The Dell, the main display, with the built-in one to its right: both
    /// with 2 pixels per point.
    const DELL: MonitorArea = MonitorArea {
        id: MonitorId(2),
        rect: ScreenRect::new(0, 0, 3008, 1692),
        cell_px: 16,
        px_per_unit: 2,
    };
    const BUILT_IN: MonitorArea = MonitorArea {
        id: MonitorId(1),
        rect: ScreenRect::new(3008, 642, 4688, 1692),
        ..DELL
    };

    #[test]
    fn a_full_screen_app_is_the_front_apps_window_as_large_as_a_display() {
        const CHROME: i32 = 7;
        const OTHER: i32 = 8;
        let both = [DELL, BUILT_IN];
        let window = |pid, rect| Listed {
            pid,
            ..listed(1, NORMAL_LAYER, What::Window, rect)
        };
        let video = window(CHROME, DELL.rect);
        let toolbar = window(CHROME, ScreenRect::new(0, 0, 3008, 60));
        let below_menu_bar = ScreenRect::new(0, 30, 3008, 1692);
        let on_dell = Some((DELL.id, CHROME));

        assert_eq!(fullscreen(std::slice::from_ref(&video), &both), on_dell);
        assert_eq!(
            fullscreen(&[toolbar, video.clone()], &both),
            on_dell,
            "its own toolbar on top"
        );
        assert_eq!(
            fullscreen(&[window(CHROME, BUILT_IN.rect)], &both),
            Some((BUILT_IN.id, CHROME))
        );
        assert_eq!(
            fullscreen(&[window(CHROME, below_menu_bar)], &both),
            None,
            "a window that fills the display under the menu bar"
        );
        assert_eq!(
            fullscreen(&[window(OTHER, below_menu_bar), video.clone()], &both),
            None,
            "another app in front"
        );
        assert_eq!(fullscreen(&[], &both), None);

        // An open menu, the menu bar and a floating panel are never the app
        // in front.
        let above = [
            listed(
                2,
                desk::MENU_LAYER,
                What::Menu,
                ScreenRect::new(9, 9, 99, 99),
            ),
            listed(3, 24, What::MenuBar, ScreenRect::new(0, 0, 3008, 30)),
            listed(4, 3, What::Window, ScreenRect::new(50, 50, 90, 90)),
        ];
        let with: Vec<Listed> = above.into_iter().chain([video]).collect();
        assert_eq!(fullscreen(&with, &both), on_dell);
    }

    /// What the provider shares with its worker, with both displays.
    fn shared(dock_area: Option<ScreenRect>) -> Shared {
        let shared = Shared::default();
        {
            let mut state = lock(&shared.state);
            state.monitors = vec![DELL, BUILT_IN];
            state.dock_area = dock_area;
        }
        shared
    }

    fn listing(windows: Vec<Listed>) -> Listing {
        Listing {
            windows,
            overviews: Vec::new(),
        }
    }

    /// The windows the hotkey's snapshots have, per monitor.
    fn at_hotkey(shared: &Shared, listing: &Listing) -> Vec<(MonitorId, Option<Arc<WindowStack>>)> {
        MacA11y::compose_listed(shared, listing, Instant::now(), Duration::ZERO)
            .monitors
            .into_iter()
            .map(|(id, s)| (id, s.windows.clone()))
            .collect()
    }

    /// The windows on one monitor for the background loop.
    fn in_background(shared: &Shared, listing: &Listing, monitor: MonitorId) -> Arc<WindowStack> {
        let stacks = shared.stacks(Some(listing.clone()));
        let (_, stack) = stacks.iter().find(|(id, _)| *id == monitor).unwrap();
        stack.clone()
    }

    #[test]
    fn a_snapshot_has_the_windows_of_its_monitor_in_its_pixels() {
        let shared = shared(Some(ScreenRect::new(800, 1610, 2200, 1692)));
        let list = listing(vec![
            listed(1, 24, What::MenuBar, ScreenRect::new(0, 0, 3008, 30)),
            listed(2, 20, What::Dock, DELL.rect),
            listed(3, 0, What::Window, ScreenRect::new(2908, 700, 3108, 900)),
            listed(4, 0, What::Window, ScreenRect::new(100, 100, 600, 500)),
        ]);
        let stack = |windows: &[(i64, Rect)]| {
            let windows = windows
                .iter()
                .map(|&(id, frame)| StackedWindow { id, frame });
            Some(Arc::new(WindowStack::new(windows.collect())))
        };
        let expected = [
            (
                DELL.id,
                stack(&[
                    (1, Rect::new(0, 0, 6016, 60)),
                    // Where its items are, not its window.
                    (2, Rect::new(1600, 3220, 2800, 164)),
                    (3, Rect::new(5816, 1400, 400, 400)),
                    (4, Rect::new(200, 200, 1000, 800)),
                ]),
            ),
            // Window 3 is across both displays.
            (BUILT_IN.id, stack(&[(3, Rect::new(-200, 116, 400, 400))])),
        ];
        assert_eq!(at_hotkey(&shared, &list), expected);
    }

    #[test]
    fn the_background_loop_has_the_same_windows_as_the_hotkey() {
        let mc = mission_control();
        // Before a walk has found the Dock's items, and after.
        for dock_area in [None, Some(mc.dock)] {
            let shared = shared(dock_area);
            let list = listing(mc.list.clone());
            let background: Vec<_> = shared
                .stacks(Some(list.clone()))
                .into_iter()
                .map(|(id, s)| (id, Some(s)))
                .collect();
            assert_eq!(background.len(), 2);
            assert_eq!(background, at_hotkey(&shared, &list), "{dock_area:?}");
        }
    }

    /// The list leaves the desktop out, so it can be empty, unlike Windows'.
    #[test]
    fn an_empty_desktop_has_no_windows_but_no_list_says_nothing() {
        let shared = shared(None);
        let empty = Some(Arc::new(WindowStack::default()));
        let expected = [(DELL.id, empty.clone()), (BUILT_IN.id, empty)];
        assert_eq!(at_hotkey(&shared, &listing(Vec::new())), expected);

        let known = |l| shared.stacks(l).into_iter().map(|(id, _)| id);
        let ids: Vec<MonitorId> = known(Some(listing(Vec::new()))).collect();
        assert_eq!(ids, [DELL.id, BUILT_IN.id]);
        assert_eq!(known(None).count(), 0);
    }

    /// Vision leaves out a box in a changed tile when another window is on
    /// top at its click point, or the same one with another frame (D-079).
    #[test]
    fn after_a_switch_or_in_mission_control_another_window_is_on_top() {
        let mc = mission_control();
        let shared = shared(Some(mc.dock));
        let window = |id, rect| listed(id, 0, What::Window, rect);
        let full = ScreenRect::new(0, 30, 3008, 1604);
        let side = ScreenRect::new(0, 30, 1000, 1604);
        let dock = listed(2, 20, What::Dock, DELL.rect);
        let on_dell = |windows| in_background(&shared, &listing(windows), DELL.id);

        let before = on_dell(vec![dock.clone(), window(3, side), window(4, full)]);
        let after = on_dell(vec![dock, window(4, full), window(3, side)]);
        // In the Dell's pixels: where both windows are, where only the
        // larger is, and on the Dock.
        assert!(!before.same_at(&after, Point::new(1000, 1600)));
        assert!(before.same_at(&after, Point::new(4000, 1600)));
        assert!(before.same_at(&after, Point::new(3000, 3300)));

        let shown_small = on_dell(mc.list.clone());
        let (x, y) = mc.chrome.center();
        let thumbnail = Point::new(x * 2, y * 2);
        let chrome_full = on_dell(vec![window(3, full)]);
        assert_eq!(chrome_full.top(thumbnail).map(|w| w.id), Some(3));
        assert_eq!(shown_small.top(thumbnail).map(|w| w.id), Some(3));
        assert!(!chrome_full.same_at(&shown_small, thumbnail));
    }
}
