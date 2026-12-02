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
//!   them any more, the worker leaves every monitor alone.
//! - **Off:** with the background loop off (battery saver, `on-demand`),
//!   frames still go to the caches, so they know what is dirty at the
//!   hotkey, but nothing is read.
//!
//! Capture itself is switched by the power policy ([`crate::power`]):
//! [`Vision::apply`] sets each monitor's [`Switch`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hootkey_a11y::AccessibilityProvider;
use hootkey_capture::{
    Capture, CaptureError, CaptureThread, Frame, MonitorStream, PixelBuffer, PixelReader,
    ScreenCapture, Switch, WAIT,
};
use hootkey_core::{Monitor, MonitorId, Point, Rect, Timestamp};
use hootkey_tilecache::{Lookup, Read, TileCache, TileError, TileId, pixels};
use hootkey_vision::{Detection, Detector, TileImage, VisionProvider};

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
    /// much later can't show them: one refresh at 60 Hz, and a little.
    pub hide_margin: Duration,
    /// ... and if no frame comes, the screen didn't change where they were,
    /// so the loop goes on after this.
    pub hide_timeout: Duration,
    /// After a failed read, a monitor is left alone this long.
    pub retry_after: Duration,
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
        }
    }
}

/// How [`Vision::start`] starts.
pub struct Options {
    pub params: Params,
    /// Whether the background loop runs at first; [`Vision::apply`]
    /// changes it.
    pub background: bool,
    /// Runs first on the worker thread, to lower its priority.
    pub on_worker_start: Option<Box<dyn FnOnce() + Send>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            params: Params::default(),
            background: true,
            on_worker_start: None,
        }
    }
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("params", &self.params)
            .field("background", &self.background)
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
    hold: Hold,
    /// The newest frame that was news (see [`TileCache::frame`]).
    last_news: Timestamp,
}

struct Watched {
    id: MonitorId,
    /// The whole monitor, in its physical pixels: what is watched while
    /// accessibility has no gaps.
    screen: Rect,
    switch: Switch,
    state: Mutex<MonitorState>,
}

/// When the worker wakes. A sink or a call may only make it sooner.
#[derive(Debug, Default)]
struct Wake {
    at: Option<Timestamp>,
    stop: bool,
}

struct Shared {
    params: Params,
    monitors: Vec<Watched>,
    background: AtomicBool,
    wake: Mutex<Wake>,
    changed: Condvar,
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
            let mut s = lock(&w.state);
            if s.cache.frame(frame.presented_at, frame.dirty) {
                s.last_news = s.last_news.max(frame.presented_at);
            }
            if let Hold::Hidden { at } = s.hold
                && frame.presented_at >= at.saturating_add(self.params.hide_margin)
            {
                s.hold = Hold::Free;
            }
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
            lock(&w.state).hold = Hold::Shown;
        }
    }

    fn hints_hidden(&self, at: Timestamp) {
        for w in &self.monitors {
            let mut s = lock(&w.state);
            if s.hold == Hold::Shown {
                s.hold = Hold::Hidden { at };
            }
        }
        if self.background.load(Ordering::Acquire) {
            self.wake_by(at.saturating_add(self.params.hide_timeout));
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
    /// for something else that wants its frames.
    pub fn start(
        capture: &dyn ScreenCapture,
        monitors: &[Monitor],
        a11y: Arc<dyn AccessibilityProvider>,
        detector: Box<dyn Detector>,
        options: Options,
        mut tap: impl FnMut(&dyn MonitorStream) -> Option<Tap>,
    ) -> Result<Self, VisionError> {
        let now = Timestamp::now();
        let mut streams = Vec::new();
        let mut watched = Vec::new();
        let mut readers = Vec::new();
        for m in monitors {
            let stream = capture.open(m.id)?;
            readers.push(stream.reader()?);
            let cache = TileCache::new(m, options.params.cache, now)?;
            watched.push(Watched {
                id: m.id,
                screen: Rect::new(0, 0, m.size_px.0, m.size_px.1),
                switch: stream.switch(),
                state: Mutex::new(MonitorState {
                    cache,
                    hold: Hold::Free,
                    last_news: now,
                }),
            });
            let tap = tap(stream.as_ref());
            streams.push((stream, tap));
        }
        let shared = Arc::new(Shared {
            params: options.params,
            monitors: watched,
            background: AtomicBool::new(options.background),
            wake: Mutex::new(Wake::default()),
            changed: Condvar::new(),
            stats: Mutex::new(Stats::default()),
        });

        let worker = Worker {
            shared: shared.clone(),
            a11y,
            detector,
            readers,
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
                if let Some(f) = on_start {
                    f();
                }
                worker.run();
            })?;
        let mut vision = Self {
            shared: shared.clone(),
            worker: Some(handle),
            threads: Vec::new(),
        };
        // If one fails, dropping `vision` stops the rest.
        for (i, (stream, mut tap)) in streams.into_iter().enumerate() {
            let shared = shared.clone();
            let thread = CaptureThread::spawn(stream, WAIT, move |f| {
                if let Some(t) = &mut tap {
                    t(f);
                }
                shared.frame(i, f);
            })?;
            vision.threads.push(thread);
        }
        Ok(vision)
    }

    /// What the engine holds, to tell the loop about hints.
    pub fn handle(&self) -> VisionHandle {
        VisionHandle(self.shared.clone())
    }

    /// The monitors, in the order given.
    pub fn monitors(&self) -> impl Iterator<Item = MonitorId> + '_ {
        self.shared.monitors.iter().map(|w| w.id)
    }

    /// How long since a frame on `monitor` was news: changed a watched tile
    /// that is neither hot nor repeating. Counted from the start before the
    /// first.
    pub fn since_news(&self, monitor: MonitorId, now: Timestamp) -> Option<Duration> {
        let w = self.shared.monitors.iter().find(|w| w.id == monitor)?;
        Some(now.duration_since(lock(&w.state).last_news))
    }

    /// Each monitor's capture now.
    pub fn capture(&self) -> Vec<(MonitorId, Capture)> {
        self.shared
            .monitors
            .iter()
            .map(|w| (w.id, w.switch.get()))
            .collect()
    }

    /// Whether the background loop runs.
    pub fn background(&self) -> bool {
        self.shared.background.load(Ordering::Acquire)
    }

    /// Tiles that are repeating, over all monitors.
    pub fn repeating(&self) -> usize {
        self.shared
            .monitors
            .iter()
            .map(|w| lock(&w.state).cache.repeating())
            .sum()
    }

    /// Switches each monitor's capture and the background loop as `plan`
    /// says. Monitors it doesn't name are left as they are.
    pub fn apply(&self, plan: &PowerPlan) {
        for (id, capture) in &plan.capture {
            if let Some(w) = self.shared.monitors.iter().find(|w| w.id == *id)
                && w.switch.get() != *capture
            {
                w.switch.set(*capture);
            }
        }
        let was = self
            .shared
            .background
            .swap(plan.background, Ordering::AcqRel);
        if plan.background && !was {
            // What came while it was off may be due now.
            self.shared.wake_by(Timestamp::now());
        }
    }

    /// What the loop did since the last call.
    pub fn take_stats(&self) -> Stats {
        std::mem::take(&mut *self.shared.stats())
    }

    /// Stops the worker and every capture thread, and waits for them.
    fn shut_down(&mut self) {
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

/// The worker thread's own state.
struct Worker {
    shared: Arc<Shared>,
    a11y: Arc<dyn AccessibilityProvider>,
    detector: Box<dyn Detector>,
    readers: Vec<Box<dyn PixelReader>>,
    /// A monitor whose read failed is left alone until then.
    failed_until: Vec<Option<Timestamp>>,
    last_error: String,
    gaps: Vec<Option<Arc<[Rect]>>>,
    last_gaps: Option<Timestamp>,
    last_pass: Option<Timestamp>,
    buf: PixelBuffer,
    /// One tile's logical pixels.
    px: Vec<u8>,
    found: Vec<Detection>,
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

    /// One wake: a pass if one is allowed, and when to wake next.
    fn step(&mut self, now: Timestamp) -> Option<Timestamp> {
        if !self.shared.background.load(Ordering::Acquire) {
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
            let (due, areas) = match self.due(i, now, &mut next) {
                Some(d) => d,
                None => continue,
            };
            passed = true;
            if let Err(e) = self.read(i, &due, &areas, now) {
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
        // Closed or parked: the first image after it opens comes as a frame,
        // all dirty, and wakes the worker.
        if !w.switch.is_open() {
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
    ) -> Option<(Vec<TileId>, Vec<Rect>)> {
        let w = &self.shared.monitors[i];
        let mut s = lock(&w.state);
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
        let s = lock(&w.state);
        if s.hold != Hold::Free || !w.switch.is_open() {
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
            lock(&w.state).cache.watch(areas);
            self.gaps[i] = gaps;
        }
    }

    /// Reads monitor `i`'s due tiles in one read, hashes each, and searches
    /// those whose pixels are new.
    fn read(
        &mut self,
        i: usize,
        due: &[TileId],
        areas: &[Rect],
        now: Timestamp,
    ) -> Result<(), CaptureError> {
        let start = Instant::now();
        let image = self.readers[i].read(areas, &mut self.buf)?;
        let read_time = start.elapsed();
        self.failed_until[i] = None;
        let read = Read { at: now, image };
        let w = &self.shared.monitors[i];
        let start = Instant::now();
        let (mut tiles, mut searched) = (0, 0);
        for (&id, area) in due.iter().zip(areas) {
            // Areas come back in order, but one outside the image is left
            // out, so match them by area.
            let Some(src) = self.buf.iter().find(|p| p.area == *area) else {
                continue;
            };
            let (bounds, scale) = {
                let s = lock(&w.state);
                (s.cache.bounds(id), s.cache.scale())
            };
            let image = TileImage {
                bgra: src.bgra,
                stride: src.stride,
                width: src.area.w,
                height: src.area.h,
            };
            let origin = Point::new(src.area.x, src.area.y);
            pixels::downscale_from(&image, origin, scale, bounds, &mut self.px);
            let hash = pixels::hash(&self.px);
            tiles += 1;
            if lock(&w.state).cache.lookup(id, read, hash) == Lookup::Cached {
                continue;
            }
            self.found.clear();
            let tile = TileImage {
                bgra: &self.px,
                stride: bounds.w as usize * 4,
                width: bounds.w,
                height: bounds.h,
            };
            if let Err(e) = self.detector.detect(&tile, scale, &mut self.found) {
                // Stored empty all the same, so the tile isn't read again
                // and again.
                tracing::warn!(monitor = w.id.0, "vision: the search failed: {e}");
                self.found.clear();
            }
            searched += 1;
            let found = std::mem::take(&mut self.found);
            lock(&w.state).cache.store(id, read, hash, found);
        }
        let mut st = self.shared.stats();
        st.reads += 1;
        st.tiles_read += tiles;
        st.searched += searched;
        st.read_time += read_time;
        st.tile_time += start.elapsed();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
