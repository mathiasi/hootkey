// SPDX-License-Identifier: GPL-3.0-or-later
//! Vision's background loop (PLAN.md, "Background loop and power"): each
//! monitor's capture thread hands its frames to that monitor's tile cache,
//! and one worker thread reads, hashes and searches the tiles that settled.
//!
//! - **The worker sleeps until the next tile is due.** A frame wakes it only
//!   if it makes a tile due sooner than the worker meant to wake, so a still
//!   screen, or one where only hot tiles change, doesn't wake it at all.
//! - **Tiles of one monitor due together share one read** (D-009), and
//!   there are **at most 4 passes a second**.
//! - **Gaps** are asked of accessibility at most once a second, on a pass;
//!   until it has them, every tile is watched.
//! - **Our own hints:** from a show until the first frame that can't show
//!   them any more, or [`Params::hide_timeout`] after the hide if none
//!   comes, the worker leaves every monitor alone. The frames in
//!   between dirty their tiles, but don't make them hot or put them behind
//!   a repeating tile's wait (D-049).
//! - **Off:** with the background loop off (battery saver, `on-demand`),
//!   frames still go to the caches, so they know what is dirty at the
//!   hotkey, but nothing is read in the background.
//! - **At the hotkey** ([`VisionProvider::refresh`]), the worker drops
//!   what it is doing and reads the tiles of the target monitor that are
//!   in a gap and not clean, nearest the cursor first. A read can't be
//!   stopped, so it reads them in chunks, each only as many as fit before
//!   the deadline with their hashing and search, by what reads and tiles
//!   have cost on that monitor (D-046). Tiles not done by the deadline give
//!   their last result, and those not read stay dirty. With the background
//!   loop off, gaps are asked after it, so the next hotkey has them.
//! - **The worker's priority** is low, but for the hotkey's reads: whoever
//!   asks raises it ([`Options::raise_worker`]), and the raise goes with the
//!   answer.
//! - **Another window there now:** each tile's result is kept with the
//!   windows that were listed when it was read. At the hotkey, a box in a
//!   tile that changed since is left out if another window is on top at its
//!   click point now, or the same one with another frame, on every monitor
//!   (D-079). In the background the windows are listed for each monitor just
//!   before its read. What the hotkey reads is kept with the windows the
//!   engine has for that hotkey, so nothing is listed while it waits.
//!
//! Capture itself is switched by the power policy ([`crate::power`]):
//! [`Vision::apply`] sets each monitor's [`Switch`]. While a monitor's
//! capture is closed or parked, its tiles are blind: they give nothing at
//! the hotkey until a read sees the screen again. So are they once its
//! stream ended by itself, which the switch tells ([`Switch::take_lost`]):
//! nothing is read in the background until its next frame. On Windows it
//! also tells when a monitor was turned, as every box is then in the wrong
//! place. A monitor whose stream can't be opened has none until one is added
//! ([`Vision::add`]), and the others go on without it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hootkey_a11y::AccessibilityProvider;
use hootkey_capture::rects::whole_image_pays;
use hootkey_capture::{
    Capture, CaptureError, CaptureThread, Frame, MonitorStream, PixelBuffer, PixelReader, Refusal,
    ScreenCapture, Switch, WAIT,
};
use hootkey_core::space::{Image, Logical, Tile};
use hootkey_core::{Monitor, MonitorId, Point, Rect, Scale, Timestamp, WindowStack};
use hootkey_tilecache::{Lookup, Read, TileCache, TileError, TileId, pixels};
use hootkey_vision::{
    Detection, DetectionKind, Detector, Refresh, TileImage, VisionProvider, VisionSnapshot,
};

use crate::power::PowerPlan;

/// What the loop is tuned by. The defaults are the plan's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub cache: hootkey_tilecache::Params,
    /// Passes start at least this far apart: at most 4 a second.
    pub pass_gap: Duration,
    /// Gaps are asked again at most this often.
    pub gaps_every: Duration,
    /// After the hints are taken down, a frame put on screen at least this
    /// much later can't show them: one refresh at 60 Hz, and a little. A Mac
    /// takes longer, and its app sets its own.
    pub hide_margin: Duration,
    /// ... and if no such frame comes, the loop goes on after this. Either
    /// the screen didn't change where they were, or the frame of the hide
    /// itself came within the margin and none after it, as on a Mac's still
    /// screen. Whether the hide is on screen by then isn't checked.
    pub hide_timeout: Duration,
    /// After a failed read, a monitor is left alone this long.
    pub retry_after: Duration,
    /// What reads and tiles are taken to cost on a monitor until the worker
    /// has timed its own there.
    pub costs: Costs,
    /// A read at the hotkey is planned to be done, with its tiles' hashing
    /// and search, this long before the deadline.
    pub read_margin: Duration,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            cache: hootkey_tilecache::Params::default(),
            pass_gap: Duration::from_millis(250),
            gaps_every: Duration::from_secs(1),
            hide_margin: Duration::from_millis(20),
            hide_timeout: Duration::from_millis(250),
            retry_after: Duration::from_secs(1),
            costs: Costs::default(),
            // Reads ran 0.6–1.5 ms over the line fitted to their monitor's
            // reads at p90 in step 9's log. Past the margin, a slow read
            // eats into its tiles' hashing, which stops at the deadline
            // (D-046).
            read_margin: Duration::from_millis(1),
        }
    }
}

/// What a read and a tile cost (D-046): a read `fixed`, and `per_tile` for
/// each tile in it; then each tile's downscaling, hashing and search
/// `tile`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Costs {
    pub fixed: Duration,
    pub per_tile: Duration,
    pub tile: Duration,
}

impl Default for Costs {
    /// On the high side of step 9's log, so the first reads are small: a
    /// read cost 0.8–1.5 ms and 0.10–0.20 ms a tile on the three monitors,
    /// and a tile 0.04 ms, or 0.45 at 150%, where downscaling isn't a copy.
    fn default() -> Self {
        Self {
            fixed: Duration::from_micros(1500),
            per_tile: Duration::from_micros(250),
            tile: Duration::from_micros(500),
        }
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// What reads and tiles cost on one monitor, learned from the worker's own
/// reads there, in the background and at the hotkey. In ms.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Learned {
    /// A line through the reads' times against their tile counts, fitted by
    /// least squares, newer reads weighing more: the sums of the weights,
    /// and of each weight times n, n², t and n·t.
    sums: [f64; 5],
    /// The line until reads have been timed.
    start: (f64, f64),
    /// A tile's downscaling, hashing and search, on average.
    tile: f64,
}

impl Learned {
    /// Each read or tile timed counts this much against all before it, so
    /// the last 10 or so count most.
    const NEW: f64 = 0.1;
    /// The starting line counts as reads of 1 and 32 tiles, each of this
    /// weight, so it holds until reads of different sizes have been timed.
    const START: [(f64, f64); 2] = [(1.0, 0.05), (32.0, 0.05)];

    fn new(c: Costs) -> Self {
        Self {
            sums: [0.0; 5],
            start: (ms(c.fixed), ms(c.per_tile)),
            tile: ms(c.tile),
        }
    }

    fn add(sums: &mut [f64; 5], weight: f64, n: f64, t: f64) {
        sums[0] += weight;
        sums[1] += weight * n;
        sums[2] += weight * n * n;
        sums[3] += weight * t;
        sums[4] += weight * n * t;
    }

    /// A read of `tiles` took `took`.
    fn read(&mut self, tiles: usize, took: Duration) {
        if tiles == 0 {
            return;
        }
        for s in &mut self.sums {
            *s *= 1.0 - Self::NEW;
        }
        Self::add(&mut self.sums, 1.0, tiles as f64, ms(took));
    }

    /// A tile's downscaling, hashing and search took `took`.
    fn tile(&mut self, took: Duration) {
        self.tile += Self::NEW * (ms(took) - self.tile);
    }

    /// A read's fixed cost and its cost per tile, in ms.
    fn line(&self) -> (f64, f64) {
        let mut s = self.sums;
        let (fixed, per_tile) = self.start;
        for (n, weight) in Self::START {
            Self::add(&mut s, weight, n, fixed + per_tile * n);
        }
        // Never zero: the starting line has two tile counts.
        let det = s[0] * s[2] - s[1] * s[1];
        let per_tile = if det > 0.0 {
            ((s[0] * s[4] - s[1] * s[3]) / det).max(0.0)
        } else {
            per_tile
        };
        let fixed = ((s[3] - per_tile * s[1]) / s[0]).max(0.0);
        (fixed, per_tile)
    }

    /// How many tiles one read may take, for them to be read, hashed and
    /// searched within `time`.
    fn fits(&self, time: Duration) -> usize {
        let (fixed, per_tile) = self.line();
        let left = ms(time) - fixed;
        if left <= 0.0 {
            return 0;
        }
        // Saturates, if nothing seems to cost anything.
        (left / (per_tile + self.tile)).floor() as usize
    }
}

/// Keeps the worker thread's priority raised until it's dropped, on any
/// thread.
pub type Raised = Box<dyn Send>;

/// Raises the worker thread's priority, from another thread.
pub type RaiseWorker = Box<dyn Fn() -> Raised + Send>;

/// How [`Vision::start`] starts.
pub struct Options {
    pub params: Params,
    /// The images' scale. `None` if they are of the monitor's own pixels, as
    /// on Windows; 1 on the Mac, whose images are at its points (D-050).
    pub capture_scale: Option<Scale<Image>>,
    /// Whether the background loop runs at first; [`Vision::apply`]
    /// changes it.
    pub background: bool,
    /// What each monitor's capture does at first; [`Vision::apply`] changes
    /// it. Parked, nothing is captured until then.
    pub capture: Capture,
    /// Runs first on the worker thread, to lower its priority.
    pub on_worker_start: Option<Box<dyn FnOnce() + Send>>,
    /// Raises it again for the hotkey: called on the hotkey's own thread,
    /// since the worker may be in the middle of a read. The raise lasts until
    /// the worker is done with that hotkey or the engine took what there was,
    /// or until a newer hotkey's has begun. It isn't called, and no raise
    /// lasts, once the worker thread may be gone.
    pub raise_worker: Option<RaiseWorker>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            params: Params::default(),
            capture_scale: None,
            background: true,
            capture: Capture::Open,
            on_worker_start: None,
            raise_worker: None,
        }
    }
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("params", &self.params)
            .field("capture_scale", &self.capture_scale)
            .field("background", &self.background)
            .field("capture", &self.capture)
            .finish_non_exhaustive()
    }
}

/// Something else that wants a monitor's frames, on its capture thread:
/// `--measure`'s marker. Made from the stream before its thread starts, so
/// it can take a reader of its own.
pub type Tap = Box<dyn FnMut(&Frame<'_>) + Send>;

#[derive(Debug, thiserror::Error)]
pub enum VisionError {
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error(transparent)]
    Tiles(#[from] TileError),
    #[error("starting a thread: {0}")]
    Thread(#[from] std::io::Error),
}

/// What the background loop did, since [`Vision::take_stats`] last asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames the capture threads handed over.
    pub frames: u64,
    /// Times the worker woke up.
    pub wakes: u64,
    /// Passes that read something.
    pub passes: u64,
    /// GPU reads: one per monitor and pass.
    pub reads: u64,
    pub tiles_read: u64,
    /// Tiles whose pixels were new, and so searched.
    pub searched: u64,
    /// Reads that failed, such as with capture closed.
    pub read_errors: u64,
    pub read_time: Duration,
    /// Downscaling, hashing and searching.
    pub tile_time: Duration,
}

/// Our own hints, and a monitor's loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Free,
    /// Hints may be on screen.
    Shown,
    /// They were taken down at `at`.
    Hidden {
        at: Timestamp,
    },
}

/// A monitor's part, shared between its capture thread and the worker.
struct MonitorState {
    cache: TileCache,
    /// The windows each tile's current result was read from, by the tile's
    /// index. `None` until they are known: then the result isn't judged.
    read_from: Vec<Option<Arc<WindowStack>>>,
    press: Press,
    hold: Hold,
    /// The stream ended by itself, with its switch open, and no frame has
    /// come since: there is no image to read. Nor is there before the first
    /// frame of one that was added later.
    ended: bool,
}

/// The newest hotkey that a monitor was refreshed at.
#[derive(Debug, Default)]
struct Press {
    /// The windows there at the hotkey, once the engine gave them.
    windows: Option<Arc<WindowStack>>,
    /// What was read for it before that.
    read: Vec<TileId>,
}

impl MonitorState {
    /// Tile `id`'s current result is of `read`. `from` are the windows a
    /// background read was made from, if they are known; one at the hotkey
    /// is from that hotkey's.
    fn read_from(&mut self, id: TileId, read: Read, from: Option<&Arc<WindowStack>>) {
        let from = if read.at_hotkey {
            if self.press.windows.is_none() {
                self.press.read.push(id);
            }
            self.press.windows.as_ref()
        } else {
            from
        };
        self.read_from[id.index()] = from.cloned();
    }

    /// The engine's windows for the hotkey this monitor was refreshed at.
    fn at_hotkey(&mut self, now: &Arc<WindowStack>) {
        for id in self.press.read.drain(..) {
            self.read_from[id.index()] = Some(now.clone());
        }
        self.press.windows = Some(now.clone());
    }
}

struct Watched {
    id: MonitorId,
    /// The whole monitor: what is watched while accessibility has no gaps.
    screen: Rect,
    /// The size of its images, in their own pixels, which what is read is
    /// in.
    image: (u32, u32),
    /// Its stream's. None until one could be opened.
    switch: Mutex<Option<Switch>>,
    /// Its newest stream's, until the worker takes it.
    reader: Mutex<Option<Box<dyn PixelReader>>>,
    /// Locked with [`Watched::state`].
    state: Mutex<MonitorState>,
}

impl Watched {
    /// Its state, which knows by then if its stream ended by itself. That is
    /// taken with the state locked, so that whoever takes it has it in there
    /// before the next stream's first frame.
    fn state(&self) -> MutexGuard<'_, MonitorState> {
        let mut s = lock(&self.state);
        if let Some(at) = lock(&self.switch).as_ref().and_then(Switch::take_lost) {
            s.cache.lost(at);
            s.ended = true;
        }
        s
    }

    fn is_open(&self) -> bool {
        lock(&self.switch).as_ref().is_some_and(Switch::is_open)
    }

    fn switch(&self) -> Option<Switch> {
        lock(&self.switch).clone()
    }
}

/// When the worker wakes. A sink or a call may only make it sooner.
#[derive(Debug, Default)]
struct Wake {
    at: Option<Timestamp>,
    stop: bool,
}

/// A refresh asked at the hotkey.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ask {
    /// Counts asks, so the worker's answer goes with its own.
    n: u64,
    monitor: usize,
    at: Timestamp,
    deadline: Timestamp,
}

/// The newest ask, and how far the worker got with it.
#[derive(Default)]
struct Demand {
    asks: u64,
    /// Asked, and the worker hasn't started on it: with the tiles to read,
    /// nearest the cursor first.
    waiting: Option<(Ask, Vec<TileId>)>,
    /// Gone once the engine took what there was: the worker stops.
    current: Option<Answer>,
    /// [`Options::raise_worker`], until the worker is told to stop or
    /// panicked.
    raise: Option<RaiseWorker>,
    /// The worker ended, so no answer comes any more.
    ended: bool,
}

/// How far the worker got with an ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    /// It hasn't started on it.
    Asked,
    /// It is on it, with this many tiles in the read under way, if one is.
    Working { reading: u32 },
    /// It is done with it, or it ended and never will be.
    Finished,
}

struct Answer {
    ask: Ask,
    /// `wanted` is set when asked, the rest by the worker.
    refresh: Refresh,
    /// Tiles whose new result is in.
    done: u32,
    progress: Progress,
    /// Keeps the worker's priority raised, until it's finished or taken.
    raised: Option<Raised>,
}

struct Shared {
    params: Params,
    monitors: Vec<Watched>,
    background: AtomicBool,
    /// Vision at the hotkey: off with `vision = "off"`.
    hotkey: AtomicBool,
    wake: Mutex<Wake>,
    changed: Condvar,
    demand: Mutex<Demand>,
    stats: Mutex<Stats>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Has the worker wake by `at`.
    fn wake_by(&self, at: Timestamp) {
        let mut w = lock(&self.wake);
        if w.at.is_none_or(|t| t > at) {
            w.at = Some(at);
            self.changed.notify_one();
        }
    }

    fn stats(&self) -> MutexGuard<'_, Stats> {
        lock(&self.stats)
    }

    /// A frame from monitor `i`'s capture thread.
    fn frame(&self, i: usize, frame: &Frame<'_>) {
        let Some(w) = self.monitors.get(i) else {
            return;
        };
        let due = {
            let mut s = w.state();
            // Our hints may be in it: from the show until a frame put on
            // screen `hide_margin` after the hide, which frees the monitor.
            let ours = match s.hold {
                Hold::Free => false,
                Hold::Shown => true,
                Hold::Hidden { at } => {
                    frame.presented_at < at.saturating_add(self.params.hide_margin)
                }
            };
            if ours {
                s.cache.frame_under_hints(frame.presented_at, frame.dirty);
            } else {
                s.cache.frame(frame.presented_at, frame.dirty);
                s.hold = Hold::Free;
            }
            s.ended = false;
            match s.hold {
                Hold::Free => s.cache.next_due(),
                _ => None,
            }
        };
        self.stats().frames += 1;
        if let Some(due) = due
            && self.background.load(Ordering::Acquire)
        {
            self.wake_by(due);
        }
    }

    fn hints_shown(&self) {
        for w in &self.monitors {
            w.state().hold = Hold::Shown;
        }
    }

    fn hints_hidden(&self, at: Timestamp) {
        for w in &self.monitors {
            let mut s = w.state();
            if s.hold == Hold::Shown {
                s.hold = Hold::Hidden { at };
            }
        }
        if self.background.load(Ordering::Acquire) {
            self.wake_by(at.saturating_add(self.params.hide_timeout));
        }
    }

    fn index(&self, monitor: MonitorId) -> Option<usize> {
        self.monitors.iter().position(|w| w.id == monitor)
    }

    fn refresh(
        &self,
        monitor: MonitorId,
        cursor: Option<Point>,
        at: Timestamp,
        deadline: Timestamp,
    ) {
        if !self.hotkey.load(Ordering::Acquire) {
            return;
        }
        let Some(i) = self.index(monitor) else {
            return;
        };
        let w = &self.monitors[i];
        let cursor = cursor.unwrap_or_else(|| w.screen.center());
        // Here rather than on the worker, which may be busy: so that what it
        // meant to read is known even if it never gets to it.
        let (ids, why) = {
            let mut s = w.state();
            let ids = s.cache.on_demand(cursor);
            let why = s.cache.why(&ids, at);
            s.press = Press::default();
            (ids, why)
        };
        {
            let mut d = lock(&self.demand);
            d.asks += 1;
            let ask = Ask {
                n: d.asks,
                monitor: i,
                at,
                deadline,
            };
            d.current = Some(Answer {
                ask,
                refresh: Refresh {
                    wanted: u32::try_from(ids.len()).unwrap_or(u32::MAX),
                    why,
                    ..Refresh::default()
                },
                done: 0,
                progress: if d.ended {
                    Progress::Finished
                } else {
                    Progress::Asked
                },
                // Before the one it replaces goes, and its raise with it.
                raised: d.raise.as_ref().map(|raise| raise()),
            });
            d.waiting = Some((ask, ids));
        }
        self.wake_by(Timestamp::now());
    }

    /// The worker's thread is ending, by a panic if it wasn't told to stop: no
    /// hotkey waits for it from now on, and none raises it.
    fn worker_ended(&self) {
        let mut d = lock(&self.demand);
        d.ended = true;
        d.raise = None;
        d.waiting = None;
        if let Some(a) = &mut d.current {
            a.raised = None;
            let ended = Timestamp::now().duration_since(a.ask.at);
            match a.progress {
                // It never started: not before the end.
                Progress::Asked => (a.refresh.started, a.refresh.ended) = (ended, ended),
                Progress::Working { .. } => a.refresh.ended = ended,
                Progress::Finished => {}
            }
            a.progress = Progress::Finished;
        }
    }

    /// Waits for the refresh of monitor `i`, if one is under way, until it
    /// is done or its deadline; then the worker stops on it.
    ///
    /// The wait is spun. Windows rounds a timed wait up to its clock tick,
    /// so in step 8's run a 10 ms deadline was met at 10.2–15.0 ms. The
    /// engine has nothing else to do meanwhile, and it is never longer than
    /// the budget.
    fn wait_for(&self, i: usize) -> Option<Refresh> {
        let mut d = lock(&self.demand);
        let current = d.current.as_ref();
        let ask = current.filter(|a| a.ask.monitor == i)?.ask;
        loop {
            let a = d.current.as_ref()?;
            let finished = a.progress == Progress::Finished;
            if a.ask.n != ask.n || finished || Timestamp::now() >= ask.deadline {
                break;
            }
            drop(d);
            thread::yield_now();
            d = lock(&self.demand);
        }
        let now = Timestamp::now();
        if d.waiting.as_ref().is_some_and(|(w, _)| w.n == ask.n) {
            d.waiting = None;
        }
        let a = d.current.take()?;
        let mut r = a.refresh;
        let ended = now.duration_since(ask.at);
        match a.progress {
            // It never started: not before the end.
            Progress::Asked => (r.started, r.ended) = (ended, ended),
            Progress::Working { reading } => {
                r.ended = ended;
                r.reading = reading;
            }
            Progress::Finished => {}
        }
        r.late = r.wanted.saturating_sub(a.done);
        Some(r)
    }

    fn snapshot(&self, monitor: MonitorId, now: Option<&Arc<WindowStack>>) -> VisionSnapshot {
        if !self.hotkey.load(Ordering::Acquire) {
            return VisionSnapshot::default();
        }
        let Some(i) = self.index(monitor) else {
            return VisionSnapshot::default();
        };
        let refresh = self.wait_for(i);
        let (stay, gone, s) = {
            let mut state = self.monitors[i].state();
            let state = &mut *state;
            let s = state.cache.scale();
            if refresh.is_some()
                && let Some(now) = now
            {
                state.at_hotkey(now);
            }
            let (stay, gone) = match now {
                Some(now) => state.cache.joined_without(|id, d| {
                    // What was read from a window that isn't there now.
                    state.read_from[id.index()]
                        .as_ref()
                        .is_some_and(|then| !then.same_at(now, d.click_point.to_pixels(s)))
                }),
                None => (state.cache.joined(), Vec::new()),
            };
            (stay, gone, s)
        };
        let boxes = |found: &[Detection<Logical>]| {
            found
                .iter()
                .filter(|d| d.kind == DetectionKind::Element)
                .map(|d| d.to_box(s))
                .collect()
        };
        VisionSnapshot {
            boxes: boxes(&stay),
            dropped: boxes(&gone),
            refresh,
        }
    }
}

/// What the engine holds to tell the loop about hints: cheap to clone, and
/// dropping it stops nothing.
#[derive(Clone)]
pub struct VisionHandle(Arc<Shared>);

impl std::fmt::Debug for VisionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VisionHandle")
            .field("monitors", &self.0.monitors.len())
            .finish()
    }
}

impl VisionProvider for VisionHandle {
    fn hints_shown(&self) {
        self.0.hints_shown();
    }

    fn hints_hidden(&self, at: Timestamp) {
        self.0.hints_hidden(at);
    }

    fn refresh(
        &self,
        monitor: MonitorId,
        cursor: Option<Point>,
        at: Timestamp,
        deadline: Timestamp,
    ) {
        self.0.refresh(monitor, cursor, at, deadline);
    }

    fn snapshot(&self, monitor: MonitorId, now: Option<&Arc<WindowStack>>) -> VisionSnapshot {
        self.0.snapshot(monitor, now)
    }
}

/// A monitor's stream, and what [`Vision`] uses it with. Opening one may make
/// a GPU device, so an app opens those it adds later off its main thread.
pub struct Opened {
    stream: Box<dyn MonitorStream>,
    reader: Box<dyn PixelReader>,
    tap: Option<Tap>,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("monitor", &self.monitor())
            .finish_non_exhaustive()
    }
}

impl Opened {
    /// `tap` is asked for something else that wants its frames.
    pub fn open(
        capture: &dyn ScreenCapture,
        monitor: MonitorId,
        tap: impl FnOnce(&dyn MonitorStream) -> Option<Tap>,
    ) -> Result<Self, CaptureError> {
        let stream = capture.open(monitor)?;
        let reader = stream.reader()?;
        let tap = tap(stream.as_ref());
        Ok(Self {
            stream,
            reader,
            tap,
        })
    }

    pub fn monitor(&self) -> MonitorId {
        self.stream.monitor()
    }
}

/// What a capture thread hands its frames to.
type Sink = Box<dyn FnMut(&Frame<'_>) + Send>;

/// Starts a stream's capture thread: [`capture_thread`], or a test's.
type Spawn<'a> = &'a mut dyn FnMut(Box<dyn MonitorStream>, Sink) -> std::io::Result<CaptureThread>;

fn capture_thread(stream: Box<dyn MonitorStream>, sink: Sink) -> std::io::Result<CaptureThread> {
    CaptureThread::spawn(stream, WAIT, sink)
}

/// Capture of every monitor, its tile caches and the worker, until
/// dropped. Dropping it waits for each capture thread's wait to end, up to
/// a second ([`WAIT`]), so an app drops it off its main thread.
pub struct Vision {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    threads: Vec<CaptureThread>,
}

impl std::fmt::Debug for Vision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vision")
            .field("monitors", &self.shared.monitors.len())
            .finish_non_exhaustive()
    }
}

impl Vision {
    /// Opens a stream of each monitor, with a capture thread each, and
    /// starts the worker with `detector`. `tap` is asked once per stream
    /// for something else that wants its frames. Monitors that can't be
    /// captured are [`missing`](Self::missing) then; it fails if none can.
    pub fn start(
        capture: &dyn ScreenCapture,
        monitors: &[Monitor],
        a11y: Arc<dyn AccessibilityProvider>,
        detector: Box<dyn Detector>,
        options: Options,
        tap: impl FnMut(&dyn MonitorStream) -> Option<Tap>,
    ) -> Result<Self, VisionError> {
        let spawn = &mut capture_thread;
        Self::start_with(capture, monitors, a11y, detector, options, tap, spawn)
    }

    fn start_with(
        capture: &dyn ScreenCapture,
        monitors: &[Monitor],
        a11y: Arc<dyn AccessibilityProvider>,
        detector: Box<dyn Detector>,
        options: Options,
        mut tap: impl FnMut(&dyn MonitorStream) -> Option<Tap>,
        spawn: Spawn<'_>,
    ) -> Result<Self, VisionError> {
        let go_on_without = |failed: &[(MonitorId, VisionError)]| {
            for (id, e) in failed {
                tracing::warn!(
                    monitor = id.0,
                    "it can't be captured, so vision goes on without it: {e}"
                );
            }
        };
        let now = Timestamp::now();
        let mut streams = Vec::new();
        let mut failed = Vec::new();
        for m in monitors {
            match Opened::open(capture, m.id, &mut tap) {
                Ok(o) => streams.push(o),
                Err(e) => failed.push((m.id, e.into())),
            }
        }
        if streams.is_empty()
            && let Some((_, e)) = failed.pop()
        {
            return Err(e);
        }
        go_on_without(&failed);
        let mut watched = Vec::new();
        for m in monitors {
            let own = || Scale::new(m.scale);
            let capture_scale = options.capture_scale.unwrap_or_else(own);
            let mut cache = TileCache::new(m, capture_scale, options.params.cache, now)?;
            let missing = failed.iter().any(|(id, _)| *id == m.id);
            if missing {
                cache.lost(now);
            }
            watched.push(Watched {
                id: m.id,
                screen: m.bounds(),
                image: cache.image_size(),
                switch: Mutex::default(),
                reader: Mutex::default(),
                state: Mutex::new(MonitorState {
                    read_from: vec![None; cache.len()],
                    press: Press::default(),
                    cache,
                    hold: Hold::Free,
                    ended: missing,
                }),
            });
        }
        let shared = Arc::new(Shared {
            params: options.params,
            monitors: watched,
            background: AtomicBool::new(options.background),
            hotkey: AtomicBool::new(true),
            wake: Mutex::new(Wake::default()),
            changed: Condvar::new(),
            demand: Mutex::new(Demand {
                raise: options.raise_worker,
                ..Demand::default()
            }),
            stats: Mutex::new(Stats::default()),
        });

        let worker = Worker {
            shared: shared.clone(),
            a11y,
            detector,
            readers: monitors.iter().map(|_| None).collect(),
            learned: vec![Learned::new(options.params.costs); monitors.len()],
            failed_until: vec![None; monitors.len()],
            last_error: String::new(),
            gaps: vec![None; monitors.len()],
            last_gaps: None,
            last_pass: None,
            buf: PixelBuffer::default(),
            px: Vec::new(),
            found: Vec::new(),
        };
        let on_start = options.on_worker_start;
        let handle = thread::Builder::new()
            .name("hootkey-vision".into())
            .spawn(move || {
                let _ending = Ending(worker.shared.clone());
                if let Some(f) = on_start {
                    f();
                }
                worker.run();
            })?;
        let mut vision = Self {
            shared,
            worker: Some(handle),
            threads: Vec::new(),
        };
        let mut failed = Vec::new();
        for o in streams {
            let id = o.monitor();
            if let Err(e) = vision.add_with(o, options.capture, spawn) {
                failed.push((id, e));
            }
        }
        if vision.threads.is_empty()
            && let Some((_, e)) = failed.pop()
        {
            return Err(e);
        }
        go_on_without(&failed);
        Ok(vision)
    }

    /// Starts the capture thread of a monitor that had none, which is one of
    /// those given at the start. `capture` is what it does until
    /// [`Vision::apply`] changes it. If it fails, the monitor is
    /// [`missing`](Self::missing) still.
    pub fn add(&mut self, opened: Opened, capture: Capture) -> Result<(), VisionError> {
        self.add_with(opened, capture, &mut capture_thread)
    }

    fn add_with(
        &mut self,
        opened: Opened,
        capture: Capture,
        spawn: Spawn<'_>,
    ) -> Result<(), VisionError> {
        let Opened {
            stream,
            reader,
            mut tap,
        } = opened;
        let id = stream.monitor();
        let i = self
            .shared
            .index(id)
            .ok_or(CaptureError::UnknownMonitor(id))?;
        let switch = stream.switch();
        switch.set(capture);
        // Before its thread starts, whose first frame wakes the worker.
        let w = &self.shared.monitors[i];
        *lock(&w.reader) = Some(reader);
        *lock(&w.switch) = Some(switch);
        let shared = self.shared.clone();
        let sink = move |f: &Frame<'_>| {
            if let Some(t) = &mut tap {
                t(f);
            }
            shared.frame(i, f);
        };
        match spawn(stream, Box::new(sink)) {
            Ok(thread) => {
                self.threads.push(thread);
                Ok(())
            }
            Err(e) => {
                // The worker may have its reader by now, and swaps it for the
                // next one.
                *lock(&w.switch) = None;
                *lock(&w.reader) = None;
                let mut s = w.state();
                s.cache.lost(Timestamp::now());
                s.ended = true;
                Err(e.into())
            }
        }
    }

    /// The monitors that couldn't be captured, and still have no stream.
    pub fn missing(&self) -> Vec<MonitorId> {
        let monitors = self.shared.monitors.iter();
        monitors
            .filter(|w| w.switch().is_none())
            .map(|w| w.id)
            .collect()
    }

    /// What the engine holds, to tell the loop about hints.
    pub fn handle(&self) -> VisionHandle {
        VisionHandle(self.shared.clone())
    }

    /// The monitors that have a stream, in the order given.
    pub fn monitors(&self) -> impl Iterator<Item = MonitorId> + '_ {
        self.switches().map(|(id, _)| id)
    }

    fn switches(&self) -> impl Iterator<Item = (MonitorId, Switch)> + '_ {
        let monitors = self.shared.monitors.iter();
        monitors.filter_map(|w| Some((w.id, w.switch()?)))
    }

    /// Each monitor's capture now.
    pub fn capture(&self) -> Vec<(MonitorId, Capture)> {
        self.switches().map(|(id, s)| (id, s.get())).collect()
    }

    /// Whether the background loop runs.
    pub fn background(&self) -> bool {
        self.shared.background.load(Ordering::Acquire)
    }

    /// Whether vision reads at the hotkey, and its hints are shown.
    pub fn hotkey(&self) -> bool {
        self.shared.hotkey.load(Ordering::Acquire)
    }

    /// Tiles that are repeating, over all monitors.
    pub fn repeating(&self) -> usize {
        self.shared
            .monitors
            .iter()
            .map(|w| w.state().cache.repeating())
            .sum()
    }

    /// Switches each monitor's capture, the background loop and vision at
    /// the hotkey as `plan` says. Monitors it doesn't name are left as they
    /// are.
    pub fn apply(&self, plan: &PowerPlan) {
        for (id, capture) in &plan.capture {
            if let Some(w) = self.shared.monitors.iter().find(|w| w.id == *id)
                && let Some(switch) = w.switch()
                && switch.get() != *capture
            {
                let was_open = switch.is_open();
                switch.set(*capture);
                if was_open && !switch.is_open() {
                    w.state().cache.lost(Timestamp::now());
                }
            }
        }
        self.shared.hotkey.store(plan.hotkey, Ordering::Release);
        let was = self
            .shared
            .background
            .swap(plan.background, Ordering::AcqRel);
        if plan.background && !was {
            // What came while it was off may be due now.
            self.shared.wake_by(Timestamp::now());
        }
    }

    /// Whether the user's side ended a stream since the last call, or kept
    /// it from starting. A stop counts more than a missing permission: it was
    /// aimed at what runs now.
    pub fn take_refused(&self) -> Option<Refusal> {
        let taken = self.switches().map(|(_, s)| s.take_refused());
        // All of them, since each is told only once.
        taken.fold(None, |sum, r| match (sum, r) {
            (Some(Refusal::Stopped), _) | (_, None) => sum,
            (_, r) => r,
        })
    }

    /// Whether the worker's thread or a capture thread has ended, which
    /// before this is dropped only a panic does. From then on nothing is
    /// read, or nothing new is seen of that thread's monitor: the hotkey gets
    /// what was found before, without a wait. Only another [`Vision::start`]
    /// mends it.
    pub fn thread_panicked(&self) -> bool {
        self.worker.as_ref().is_some_and(JoinHandle::is_finished)
            || self.threads.iter().any(CaptureThread::has_ended)
    }

    /// What the loop did since the last call.
    pub fn take_stats(&self) -> Stats {
        std::mem::take(&mut *self.shared.stats())
    }

    /// Stops the worker and every capture thread, and waits for them.
    fn shut_down(&mut self) {
        {
            // While the thread is there for sure. The engine may ask again
            // later, through its handle.
            let mut d = lock(&self.shared.demand);
            d.raise = None;
            if let Some(a) = &mut d.current {
                a.raised = None;
            }
        }
        lock(&self.shared.wake).stop = true;
        self.shared.changed.notify_all();
        for t in &self.threads {
            t.stop();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        self.threads.clear();
    }
}

impl Drop for Vision {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// Held by the worker's thread, so that its end is told however it ends.
struct Ending(Arc<Shared>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.worker_ended();
    }
}

/// The worker thread's own state.
struct Worker {
    shared: Arc<Shared>,
    a11y: Arc<dyn AccessibilityProvider>,
    detector: Box<dyn Detector>,
    /// Taken from [`Watched::reader`] once there.
    readers: Vec<Option<Box<dyn PixelReader>>>,
    /// What reads and tiles cost on each monitor.
    learned: Vec<Learned>,
    /// A monitor whose read failed is left alone until then.
    failed_until: Vec<Option<Timestamp>>,
    last_error: String,
    gaps: Vec<Option<Arc<[Rect]>>>,
    last_gaps: Option<Timestamp>,
    last_pass: Option<Timestamp>,
    buf: PixelBuffer,
    /// One tile's logical pixels.
    px: Vec<u8>,
    found: Vec<Detection<Tile>>,
}

fn earliest(a: Option<Timestamp>, b: Option<Timestamp>) -> Option<Timestamp> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl Worker {
    fn run(mut self) {
        loop {
            {
                let mut w = lock(&self.shared.wake);
                loop {
                    if w.stop {
                        return;
                    }
                    let now = Timestamp::now();
                    match w.at {
                        Some(at) if at <= now => break,
                        Some(at) => {
                            let left = at.duration_since(now);
                            w = self
                                .shared
                                .changed
                                .wait_timeout(w, left)
                                .unwrap_or_else(PoisonError::into_inner)
                                .0;
                        }
                        None => {
                            w = self
                                .shared
                                .changed
                                .wait(w)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    }
                }
                w.at = None;
            }
            self.shared.stats().wakes += 1;
            let next = self.step(Timestamp::now());
            let mut w = lock(&self.shared.wake);
            w.at = earliest(w.at, next);
        }
    }

    fn stopping(&self) -> bool {
        lock(&self.shared.wake).stop
    }

    /// The hotkey asked, and the worker hasn't started on it.
    fn asked(&self) -> bool {
        lock(&self.shared.demand).waiting.is_some()
    }

    /// One wake: the hotkey's refresh if one was asked, else a pass if one
    /// is allowed; and when to wake next.
    fn step(&mut self, now: Timestamp) -> Option<Timestamp> {
        let ask = lock(&self.shared.demand).waiting.take();
        let background = self.shared.background.load(Ordering::Acquire);
        if let Some((ask, ids)) = ask {
            self.answer(ask, &ids);
            let now = Timestamp::now();
            if !background {
                // For the next hotkey: nothing else asks for them.
                self.refresh_gaps(now);
                return None;
            }
            // Hints are about to show: what the pass would read now may
            // be them, and it waits for them anyway.
            return Some(now.saturating_add(self.shared.params.pass_gap));
        }
        if !background {
            return None;
        }
        let gap = self.shared.params.pass_gap;
        if let Some(last) = self.last_pass
            && now < last.saturating_add(gap)
        {
            return Some(last.saturating_add(gap));
        }
        self.refresh_gaps(now);

        let mut next = None;
        let mut passed = false;
        for i in 0..self.shared.monitors.len() {
            if self.stopping() {
                return None;
            }
            // The hotkey's refresh comes first: it is answered on the next
            // wake, at once.
            if self.asked() {
                break;
            }
            let (due, areas) = match self.due(i, now, &mut next) {
                Some(d) => d,
                None => continue,
            };
            passed = true;
            // Just before its read, not once for the pass: the monitors before
            // it may have taken long. And not after it: a window is listed
            // before its first frame comes.
            let from = on_monitor(&self.a11y.windows(), self.shared.monitors[i].id);
            if let Err(e) = self.read(i, &due, &areas, now, from.as_ref()) {
                self.failed(i, now, &e);
            }
        }
        if passed {
            self.last_pass = Some(now);
            self.shared.stats().passes += 1;
        }
        for i in 0..self.shared.monitors.len() {
            next = earliest(next, self.next_due(i));
        }
        if passed {
            next = next.map(|n| n.max(now.saturating_add(gap)));
        }
        next
    }

    /// Whether monitor `i` may be read now: free of hints, capturing, and
    /// not failing. When it may be later, `next` hears of it.
    fn readable(
        &self,
        i: usize,
        s: &mut MonitorState,
        now: Timestamp,
    ) -> Result<(), Option<Timestamp>> {
        let w = &self.shared.monitors[i];
        if let Hold::Hidden { at } = s.hold {
            let until = at.saturating_add(self.shared.params.hide_timeout);
            if now < until {
                return Err(Some(until));
            }
            s.hold = Hold::Free;
        }
        if s.hold == Hold::Shown {
            // `hints_hidden` wakes the worker.
            return Err(None);
        }
        // Closed, parked or ended: the first image after it opens comes as a
        // frame, all dirty, and wakes the worker.
        if !w.is_open() || s.ended {
            return Err(None);
        }
        if let Some(until) = self.failed_until[i]
            && now < until
        {
            return Err(Some(until));
        }
        Ok(())
    }

    /// Monitor `i`'s tiles due now and what to read for them, if any.
    fn due(
        &mut self,
        i: usize,
        now: Timestamp,
        next: &mut Option<Timestamp>,
    ) -> Option<(Vec<TileId>, Vec<Rect<Image>>)> {
        let w = &self.shared.monitors[i];
        let mut s = w.state();
        if let Err(later) = self.readable(i, &mut s, now) {
            *next = earliest(*next, later);
            return None;
        }
        let due = s.cache.due(now);
        if due.is_empty() {
            return None;
        }
        let areas = due.iter().map(|&id| s.cache.area_px(id)).collect();
        Some((due, areas))
    }

    fn next_due(&self, i: usize) -> Option<Timestamp> {
        let w = &self.shared.monitors[i];
        let s = w.state();
        if s.hold != Hold::Free || !w.is_open() || s.ended {
            return None;
        }
        let due = s.cache.next_due()?;
        Some(self.failed_until[i].map_or(due, |f| due.max(f)))
    }

    fn failed(&mut self, i: usize, now: Timestamp, e: &CaptureError) {
        self.failed_until[i] = Some(now.saturating_add(self.shared.params.retry_after));
        self.shared.stats().read_errors += 1;
        let e = e.to_string();
        if e != self.last_error {
            let id = self.shared.monitors[i].id.0;
            tracing::info!(monitor = id, "vision: a read failed: {e}");
            self.last_error = e;
        }
    }

    /// Asks accessibility for gaps, at most once every `gaps_every`.
    fn refresh_gaps(&mut self, now: Timestamp) {
        let every = self.shared.params.gaps_every;
        if self
            .last_gaps
            .is_some_and(|t| now < t.saturating_add(every))
        {
            return;
        }
        self.last_gaps = Some(now);
        for (i, w) in self.shared.monitors.iter().enumerate() {
            let gaps = self.a11y.gaps(w.id);
            let same = match (&self.gaps[i], &gaps) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            };
            if same {
                continue;
            }
            let areas: &[Rect] = gaps.as_deref().unwrap_or(std::slice::from_ref(&w.screen));
            w.state().cache.watch(areas);
            self.gaps[i] = gaps;
        }
    }

    /// Reads `areas` of monitor `i`'s image into `self.buf`.
    fn read_areas(&mut self, i: usize, areas: &[Rect<Image>]) -> Result<Timestamp, CaptureError> {
        let reader = &mut self.readers[i];
        // Also in place of one whose capture thread couldn't start.
        if let Some(new) = lock(&self.shared.monitors[i].reader).take() {
            *reader = Some(new);
        }
        match reader {
            Some(r) => r.read(areas, &mut self.buf),
            None => Err(CaptureError::NoImage),
        }
    }

    /// Reads monitor `i`'s due tiles in one read, hashes each, and searches
    /// those whose pixels are new. `from` are the windows on it now.
    fn read(
        &mut self,
        i: usize,
        due: &[TileId],
        areas: &[Rect<Image>],
        now: Timestamp,
        from: Option<&Arc<WindowStack>>,
    ) -> Result<(), CaptureError> {
        let start = Instant::now();
        let image = self.read_areas(i, areas)?;
        let read_time = start.elapsed();
        self.timed(i, areas, read_time);
        self.failed_until[i] = None;
        let read = Read {
            at: now,
            image,
            at_hotkey: false,
        };
        let start = Instant::now();
        let (mut tiles, mut searched) = (0, 0);
        for (&id, area) in due.iter().zip(areas) {
            // The rest stay dirty, and are due again.
            if self.asked() {
                break;
            }
            let Some(work) = self.tile(i, id, area, read, from) else {
                continue;
            };
            tiles += 1;
            searched += u64::from(work.search.is_some());
        }
        let mut st = self.shared.stats();
        st.reads += 1;
        st.tiles_read += tiles;
        st.searched += searched;
        st.read_time += read_time;
        st.tile_time += start.elapsed();
        Ok(())
    }

    /// Tile `id` of monitor `i`, from the newest read: downscaled, hashed,
    /// and searched if its pixels are new. `None` if the read left it out.
    /// `from` are the windows a background read was made from, if they are
    /// known.
    fn tile(
        &mut self,
        i: usize,
        id: TileId,
        area: &Rect<Image>,
        read: Read,
        from: Option<&Arc<WindowStack>>,
    ) -> Option<TileWork> {
        let w = &self.shared.monitors[i];
        // Areas come back in order, but one outside the image is left out,
        // so match them by area.
        let src = self.buf.iter().find(|p| p.area == *area)?;
        let start = Instant::now();
        let (bounds, scale) = {
            let s = w.state();
            (s.cache.bounds(id), s.cache.capture_scale())
        };
        let image = TileImage {
            bgra: src.bgra,
            stride: src.stride,
            width: src.area.w,
            height: src.area.h,
        };
        let origin = Point::at(src.area.x, src.area.y);
        pixels::downscale_from(&image, origin, scale, bounds, &mut self.px);
        let hash = pixels::hash(&self.px);
        let cached = {
            let mut s = w.state();
            let cached = s.cache.lookup(id, read, hash) == Lookup::Cached;
            if cached {
                s.read_from(id, read, from);
            }
            cached
        };
        let hashed = start.elapsed();
        if cached {
            self.learned[i].tile(hashed);
            return Some(TileWork {
                hash: hashed,
                search: None,
            });
        }
        let start = Instant::now();
        self.found.clear();
        let tile = TileImage {
            bgra: &self.px,
            stride: bounds.w as usize * 4,
            width: bounds.w,
            height: bounds.h,
        };
        if let Err(e) = self.detector.detect(&tile, scale, &mut self.found) {
            // Stored empty all the same, so the tile isn't read again and
            // again.
            tracing::warn!(monitor = w.id.0, "vision: the search failed: {e}");
            self.found.clear();
        }
        let found = std::mem::take(&mut self.found);
        {
            let mut s = w.state();
            s.cache.store(id, read, hash, found);
            s.read_from(id, read, from);
        }
        let searched = start.elapsed();
        self.learned[i].tile(hashed + searched);
        Some(TileWork {
            hash: hashed,
            search: Some(searched),
        })
    }

    /// A read of `areas` on monitor `i` took `took`. One that copied the
    /// whole image doesn't count, as its time doesn't follow the tiles in it,
    /// nor does one that opened the image first.
    fn timed(&mut self, i: usize, areas: &[Rect<Image>], took: Duration) {
        if !self.buf.opened_first() && !whole_image_pays(areas, self.shared.monitors[i].image) {
            self.learned[i].read(self.buf.len(), took);
        }
    }

    /// How many of `areas`, monitor `i`'s next tiles to read at the
    /// hotkey, the next read takes ([`chunk`]).
    fn chunk(&self, i: usize, areas: &[Rect<Image>], deadline: Timestamp, first: bool) -> usize {
        let left = deadline
            .duration_since(Timestamp::now())
            .saturating_sub(self.shared.params.read_margin);
        let image = self.shared.monitors[i].image;
        chunk(&self.learned[i], left, first, areas, image)
    }

    /// Changes the answer to ask `n` with `f`, unless the engine took it
    /// or a newer ask came. Whether to go on.
    fn progress(&self, n: u64, f: impl FnOnce(&mut Answer)) -> bool {
        let mut d = lock(&self.shared.demand);
        match d.current.as_mut() {
            Some(a) if a.ask.n == n => {
                f(a);
                true
            }
            _ => false,
        }
    }

    /// The end of the answer to `ask`, which the engine may be waiting for.
    fn finish(&self, ask: &Ask) {
        let ended = Timestamp::now().duration_since(ask.at);
        self.progress(ask.n, |a| {
            a.progress = Progress::Finished;
            a.raised = None;
            a.refresh.ended = ended;
        });
    }

    /// The hotkey's refresh: `ids`, the monitor's tiles that are watched
    /// and not clean, nearest the cursor first. They are read in chunks of
    /// what fits ([`Worker::chunk`]), each hashed and searched in that order,
    /// until the deadline, or until the engine took what there was. Tiles
    /// not read stay dirty.
    fn answer(&mut self, ask: Ask, ids: &[TileId]) {
        let i = ask.monitor;
        let now = Timestamp::now();
        let started = now.duration_since(ask.at);
        let (areas, hold, lost) = {
            let s = self.shared.monitors[i].state();
            let areas: Vec<Rect<Image>> = ids.iter().map(|&id| s.cache.area_px(id)).collect();
            (areas, s.hold, s.cache.lost_at())
        };
        let go_on = self.progress(ask.n, |a| {
            a.progress = Progress::Working { reading: 0 };
            a.refresh.started = started;
        });
        // Our own hints may still be in the image: from the show until a
        // frame that can't show them came, which frees the hold, or until
        // none came for long enough (see `readable`). A read then would be
        // thrown away, so it isn't made.
        let hints = match hold {
            Hold::Free => false,
            Hold::Hidden { at } => now < at.saturating_add(self.shared.params.hide_timeout),
            Hold::Shown => true,
        };
        if hints || !go_on {
            self.finish(&ask);
            return;
        }
        let mut next = 0;
        while next < ids.len() {
            let n = self.chunk(i, &areas[next..], ask.deadline, next == 0);
            if n == 0 {
                break;
            }
            let chunk = next..next + n;
            let reading = u32::try_from(n).unwrap_or(u32::MAX);
            if !self.progress(ask.n, |a| a.progress = Progress::Working { reading }) {
                break;
            }
            let at = Timestamp::now();
            let start = Instant::now();
            let result = self.read_areas(i, &areas[chunk.clone()]);
            let read_time = start.elapsed();
            let image = match result {
                Ok(image) => {
                    self.timed(i, &areas[chunk.clone()], read_time);
                    // From before capture last stopped, as a closed stream
                    // keeps it: nothing it shows is new.
                    lost.is_none_or(|l| image > l).then_some(image)
                }
                Err(e) => {
                    // Such as just after capture opened again, without an
                    // image yet. The background has its own retries.
                    tracing::debug!(
                        monitor = self.shared.monitors[i].id.0,
                        "vision: no read at the hotkey: {e}"
                    );
                    self.shared.stats().read_errors += 1;
                    None
                }
            };
            let read_tiles = u32::try_from(self.buf.len()).unwrap_or(u32::MAX);
            let mut go_on = self.progress(ask.n, |a| {
                a.progress = Progress::Working { reading: 0 };
                if image.is_some() {
                    a.refresh.reads += 1;
                    a.refresh.read += read_tiles;
                    a.refresh.read_time += read_time;
                }
            });
            let Some(image) = image else {
                break;
            };
            let read = Read {
                at,
                image,
                at_hotkey: true,
            };
            for (&id, area) in ids[chunk.clone()].iter().zip(&areas[chunk]) {
                if !go_on || Timestamp::now() >= ask.deadline {
                    go_on = false;
                    break;
                }
                let Some(work) = self.tile(i, id, area, read, None) else {
                    continue;
                };
                go_on = self.progress(ask.n, |a| {
                    a.done += 1;
                    a.refresh.hashed += 1;
                    a.refresh.hash_time += work.hash;
                    if let Some(t) = work.search {
                        a.refresh.searched += 1;
                        a.refresh.search_time += t;
                    }
                });
            }
            if !go_on {
                break;
            }
            next += n;
        }
        self.finish(&ask);
    }
}

/// `monitor`'s windows in what [`AccessibilityProvider::windows`] listed.
fn on_monitor(
    windows: &[(MonitorId, Arc<WindowStack>)],
    monitor: MonitorId,
) -> Option<Arc<WindowStack>> {
    windows
        .iter()
        .find(|(id, _)| *id == monitor)
        .map(|(_, w)| w.clone())
}

/// How many of `areas`, the next tiles to read at the hotkey from an image
/// of `image` pixels, the next read takes (D-046): those that fit in
/// `left`, with their hashing and search. The first read takes what fits in
/// half of it, so the nearest tiles are in even if it runs long, but at
/// least one tile if one fits at all. Never so many that the reader would
/// copy the whole image, whose time doesn't follow the tiles in it.
fn chunk(
    learned: &Learned,
    left: Duration,
    first: bool,
    areas: &[Rect<Image>],
    image: (u32, u32),
) -> usize {
    let n = if first {
        learned.fits(left / 2).max(learned.fits(left).min(1))
    } else {
        learned.fits(left)
    };
    let mut n = n.min(areas.len());
    while n > 0 && whole_image_pays(&areas[..n], image) {
        n -= 1;
    }
    n
}

/// What one tile cost.
#[derive(Clone, Copy, Debug)]
struct TileWork {
    /// Downscaling, hashing and looking it up.
    hash: Duration,
    /// Searching it, if its pixels were new.
    search: Option<Duration>,
}

#[cfg(test)]
mod tests;
