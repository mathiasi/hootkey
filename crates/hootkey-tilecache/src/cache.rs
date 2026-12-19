// SPDX-License-Identifier: GPL-3.0-or-later
//! One monitor's tiles over time (docs/PLAN.md, "Tiles"): what changed
//! since each tile was read, which tiles are due a read, and each tile's
//! last results by hash. Frames come in as dirty rects with their time, and
//! reads as hashes, so none of it needs capture or a detector to test.
//!
//! A tile is
//! - **clean** when its newest result is for what is on screen;
//! - **dirty** since the first change no read has seen. It is **settled**
//!   once its last change is 150 ms old;
//! - **hot** when it changed in most of the monitor's frames over the last
//!   second, and in at least 7 of them. It is then read only on demand,
//!   until it has been still for a second.
//!
//! In the background, a tile is due once it is dirty, settled and not hot,
//! and at most once a second. A tile whose reads keep finding pixels it
//! held before, such as a blinking caret, is **repeating**: each such read
//! doubles the time to its next background read, up to 16 s, and a read
//! with new pixels ends it. At the hotkey, every tile that isn't clean is
//! read, nearest the cursor first. Those reads leave the background's
//! schedule alone.
//!
//! **Our own hints** are in the frames from their show until just after
//! they are hidden, and our overlay presents its whole monitor, so what
//! else changed in those frames can't be told apart. Their tiles are dirty
//! as with any frame. But those frames don't make a tile hot or keep it
//! so, a read that then finds a tile's pixels unchanged isn't a repeat,
//! and a tile changed only in them is read a second after its last
//! background read, not after a repeating tile's longer wait (D-049).
//!
//! While capture is closed, changes go unseen: [`TileCache::lost`] makes
//! every tile dirty, and **blind** until a read of an image from after it,
//! so a result from before is never taken for what is on screen.
//!
//! **Two scales.** Frames and reads are in the pixels of capture's images;
//! gaps and the cursor are in the monitor's own. They are the same on
//! Windows, but the Mac's images have one pixel per point, while a Retina
//! monitor has two (D-050). Tiles and results are in logical pixels, so each
//! side is mapped to them by its own scale.
//!
//! A dirty tile's result may be of something no longer there too. The cache
//! can't tell, but its owner may: [`TileCache::joined_without`] leaves out
//! what it says is gone, such as what was in another window (D-079).

use std::sync::Arc;
use std::time::Duration;

use hootkey_core::{Monitor, Point, Rect, Timestamp};
use hootkey_vision::{Detection, DetectionKind, TileImage, Wanted};

use crate::seams::{self, Piece, TileDetections};
use crate::{TileError, TileGrid, pixels};

/// What the cache is tuned by. The defaults are the plan's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    /// Tile size and overlap, in logical pixels (D-035).
    pub tile: u32,
    pub overlap: u32,
    /// A tile is settled once its last change is this old.
    pub settle: Duration,
    /// A tile is hot when it changed in more than half of the monitor's
    /// frames over this long...
    pub hot_window: Duration,
    /// ...and in at least this many of them. A tile that changes 6 times
    /// in a second can still settle after each change (6 × 150 ms < 1 s);
    /// one that changes 7 times can't. A blinking caret changes twice.
    pub hot_min: u32,
    /// At most one background read of a tile in this long.
    pub read_interval: Duration,
    /// A repeating tile's background reads, `read_interval` apart at
    /// first, are twice as far apart after each read that found pixels it
    /// held before, up to this. A caret blinking in a tile is then read
    /// once in this long, about 1 ms each (Spike G): 0.006% of a core at
    /// 16 s, against 0.1% at once a second (PLAN.md, step 6).
    pub repeat_max: Duration,
    /// Results kept per tile, by hash.
    pub results: usize,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            tile: TileGrid::DEFAULT_TILE,
            overlap: TileGrid::DEFAULT_OVERLAP,
            settle: Duration::from_millis(150),
            hot_window: Duration::from_secs(1),
            hot_min: 7,
            read_interval: Duration::from_secs(1),
            repeat_max: Duration::from_secs(16),
            results: 4,
        }
    }
}

/// A tile of one cache, in [`TileGrid::tiles`]'s order: rows from the top,
/// each from the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId(usize);

impl TileId {
    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileState {
    /// Its newest result is for what is on screen.
    Clean,
    /// Changed at `since`, after the image its newest result came from.
    Dirty { since: Timestamp, settled: bool },
    /// Changing in most frames: read only on demand. Once read, and until
    /// it changes again, it is clean.
    Hot { since: Timestamp },
}

/// One read of a tile's pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Read {
    /// When the read was made. The rate limit counts from here.
    pub at: Timestamp,
    /// When the image it read was put on screen, as the reader returns it.
    /// Changes up to then are in what it read.
    pub image: Timestamp,
    /// Made at the hotkey. Such a read cleans the tile and gives its result
    /// like any other, but leaves the background's schedule alone: it
    /// counts neither for the rate limit nor as a repeat. Otherwise each
    /// hotkey would put off the background's next read of the tiles it
    /// read, and with hotkeys a second apart the background would never
    /// get to them (D-046).
    pub at_hotkey: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// The tile held these pixels before, and their result is current
    /// again: nothing to detect.
    Cached,
    /// New pixels: detect, and hand the result to [`TileCache::store`].
    New,
}

/// Frames remembered for hot tiles, one bit each in a tile: a second's
/// worth at up to 128 frames a second; at more, the newest 128.
const FRAMES: u32 = u128::BITS;

/// Reads in a row that found pixels a tile held before, from which it
/// counts as repeating (see [`TileCache::repeating`]).
const REPEATING: u32 = 2;

/// The times of the monitor's last [`FRAMES`] frames.
#[derive(Clone, Debug)]
struct Frames {
    at: [Timestamp; FRAMES as usize],
    /// Frames so far; frame `n` is at `at[n % FRAMES]`.
    count: u64,
}

impl Frames {
    /// Adds a frame, and returns its number.
    fn push(&mut self, at: Timestamp) -> u64 {
        let n = self.count;
        self.at[(n % u64::from(FRAMES)) as usize] = at;
        self.count += 1;
        n
    }

    fn time(&self, n: u64) -> Option<Timestamp> {
        (n < self.count && self.count - n <= u64::from(FRAMES))
            .then(|| self.at[(n % u64::from(FRAMES)) as usize])
    }

    /// How many of the remembered frames came in the `window` up to `now`.
    fn within(&self, now: Timestamp, window: Duration) -> u32 {
        let kept = self.count.min(u64::from(FRAMES));
        (1..=kept)
            .map(|k| self.at[((self.count - k) % u64::from(FRAMES)) as usize])
            .take_while(|&t| now.duration_since(t) < window)
            .count() as u32
    }
}

#[derive(Clone, Debug)]
struct Entry {
    hash: u64,
    /// In the tile's own logical pixels, as the detector returns them.
    detections: Vec<Detection>,
}

#[derive(Clone, Debug)]
struct Tile {
    /// In the monitor's logical pixels.
    bounds: Rect,
    /// What to read for it, in the image's pixels.
    area_px: Rect,
    /// Read in the background, and at the hotkey.
    watched: bool,
    /// Its newest change, in our hints' frames too: what it settles from.
    last_change: Option<Timestamp>,
    /// Its newest change outside our hints' frames: what it cools from
    /// when hot.
    last_own: Option<Timestamp>,
    /// The first change no read has seen; `None` when clean.
    since: Option<Timestamp>,
    /// The image its newest result was read from.
    image: Option<Timestamp>,
    read_at: Option<Timestamp>,
    /// Bit `k` is set if it changed in frame `frame - k`.
    changes: u128,
    frame: u64,
    hot: bool,
    /// Reads in a row that found pixels it held before.
    repeats: u32,
    /// Its newest change came in a frame of the whole screen, such as the
    /// first image after capture opened again. A read that then finds the
    /// pixels it last had isn't a repeat: nothing changed here.
    whole: bool,
    /// Its changes since its newest result all came in frames our own
    /// hints may have been in.
    ours: bool,
    /// Capture stopped since its newest result's image: that result may be
    /// of something no longer there.
    blind: bool,
    /// Newest first; the first is current.
    results: Vec<Entry>,
}

impl Tile {
    fn changed(&mut self, frame: u64, at: Timestamp, recent: u32, p: &Params) {
        // Still for a whole window: it has cooled.
        if self
            .last_own
            .is_some_and(|l| at.duration_since(l) >= p.hot_window)
        {
            self.hot = false;
        }
        let gap = frame.saturating_sub(self.frame);
        let kept = if gap >= u64::from(FRAMES) {
            0
        } else {
            self.changes << gap
        };
        self.changes = kept | 1;
        self.frame = frame;
        self.ours = false;
        self.last_change = Some(self.last_change.map_or(at, |l| l.max(at)));
        self.last_own = Some(self.last_own.map_or(at, |l| l.max(at)));
        // A read may already have seen it, if the frame came late.
        if self.since.is_none() && self.image.is_none_or(|i| at > i) {
            self.since = Some(at);
        }
        let n = recent.clamp(1, FRAMES);
        let mask = if n == FRAMES { u128::MAX } else { (1 << n) - 1 };
        let changes = (self.changes & mask).count_ones();
        if changes >= p.hot_min && 2 * changes > n {
            self.hot = true;
        }
    }

    /// Changed in a frame our own hints may have been in: dirty, since
    /// anything else in the frame may have changed it too, but not toward
    /// being hot, nor keeping it so.
    fn changed_under_hints(&mut self, at: Timestamp) {
        let clean = self.since.is_none();
        self.last_change = Some(self.last_change.map_or(at, |l| l.max(at)));
        if self.since.is_none() && self.image.is_none_or(|i| at > i) {
            self.since = Some(at);
        }
        if self.since.is_some() {
            self.ours = self.ours || clean;
        }
        // Whatever a read then finds is no sign of the tile's own changes.
        self.whole = true;
    }

    fn is_hot(&self, now: Timestamp, p: &Params) -> bool {
        self.hot
            && self
                .last_own
                .is_some_and(|l| now.duration_since(l) < p.hot_window)
    }

    fn settled(&self, now: Timestamp, p: &Params) -> bool {
        self.last_change
            .is_none_or(|l| now.duration_since(l) >= p.settle)
    }

    /// When a background read may next be made, if one is needed.
    fn due_at(&self, p: &Params) -> Option<Timestamp> {
        if !self.watched {
            return None;
        }
        let since = self.since?;
        let mut at = self
            .last_change
            .map_or(since, |l| l.saturating_add(p.settle));
        // A hot tile is due once it has been still for a whole window.
        if self.hot
            && let Some(l) = self.last_own
        {
            at = at.max(l.saturating_add(p.hot_window));
        }
        if let Some(r) = self.read_at {
            // Our hints' frames don't put it behind its repeats' wait.
            let interval = if self.ours {
                p.read_interval
            } else {
                self.interval(p)
            };
            at = at.max(r.saturating_add(interval));
        }
        Some(at)
    }

    /// The least time between two background reads: a second, doubled for
    /// each read in a row that found pixels seen before, up to
    /// `repeat_max`.
    fn interval(&self, p: &Params) -> Duration {
        let doubled = p.read_interval.saturating_mul(1u32 << self.repeats.min(16));
        doubled.min(p.repeat_max.max(p.read_interval))
    }

    fn read(&mut self, at: Timestamp) {
        self.read_at = Some(self.read_at.map_or(at, |r| r.max(at)));
    }

    /// Its current result was read from the image put on screen at `image`.
    fn saw(&mut self, image: Timestamp, frames: &Frames) {
        self.image = Some(image);
        self.since = match self.last_change {
            Some(l) if l > image => Some(self.first_change_after(image, frames).unwrap_or(l)),
            _ => None,
        };
        if self.since.is_none() {
            self.ours = false;
        }
    }

    fn first_change_after(&self, image: Timestamp, frames: &Frames) -> Option<Timestamp> {
        (0..u64::from(FRAMES))
            .rev()
            .filter(|&k| (self.changes >> k) & 1 == 1)
            .filter_map(|k| frames.time(self.frame.checked_sub(k)?))
            .find(|&t| t > image)
    }
}

/// One monitor's tiles: their states and their last results. Owned by the
/// thread that reads and searches them.
#[derive(Debug)]
pub struct TileCache {
    params: Params,
    logical: (u32, u32),
    /// The monitor's physical pixels per logical one.
    scale: f32,
    /// The image's pixels per logical one, and its size in them.
    capture_scale: f32,
    image: (u32, u32),
    tiles: Vec<Tile>,
    frames: Frames,
    /// A frame's dirty rects in logical pixels, kept to save allocating.
    dirty: Vec<Rect>,
    /// When capture last stopped.
    lost: Option<Timestamp>,
    joined: Arc<[Detection]>,
    /// The tiles' detections that `joined` is made of.
    pieces: Vec<Piece>,
    rejoin: bool,
}

impl TileCache {
    /// Every tile starts dirty since `at`, with nothing read.
    /// `capture_scale` is how many of its images' pixels capture has per
    /// logical one: the monitor's own scale if it gives the monitor's
    /// pixels.
    pub fn new(
        monitor: &Monitor,
        capture_scale: f32,
        params: Params,
        at: Timestamp,
    ) -> Result<Self, TileError> {
        // Below 1, a tile would be read from fewer pixels than it has.
        let at_least_1 = |s: f32| if s.is_finite() && s >= 1.0 { s } else { 1.0 };
        let (scale, capture_scale) = (at_least_1(monitor.scale), at_least_1(capture_scale));
        let (s, c) = (f64::from(scale), f64::from(capture_scale));
        let (w, h) = monitor.size_px;
        let logical = (
            (f64::from(w) / s).round() as u32,
            (f64::from(h) / s).round() as u32,
        );
        // Not from `logical`, which is rounded: at the monitor's own scale
        // this is its size exactly.
        let image = (
            (f64::from(w) * c / s).round() as u32,
            (f64::from(h) * c / s).round() as u32,
        );
        let grid = TileGrid::new(logical, params.tile, params.overlap)?;
        let tiles = grid
            .tiles()
            .map(|bounds| Tile {
                bounds,
                area_px: physical(&bounds, c, image),
                watched: true,
                last_change: None,
                last_own: None,
                since: Some(at),
                image: None,
                read_at: None,
                changes: 0,
                frame: 0,
                hot: false,
                repeats: 0,
                whole: false,
                ours: false,
                blind: false,
                results: Vec::new(),
            })
            .collect();
        Ok(Self {
            params,
            logical,
            scale,
            capture_scale,
            image,
            tiles,
            frames: Frames {
                at: [Timestamp::default(); FRAMES as usize],
                count: 0,
            },
            dirty: Vec::new(),
            lost: None,
            joined: Arc::from([]),
            pieces: Vec::new(),
            rejoin: false,
        })
    }

    pub fn params(&self) -> &Params {
        &self.params
    }

    /// The size of capture's images, in their own pixels.
    pub fn image_size(&self) -> (u32, u32) {
        self.image
    }

    /// The monitor's size in logical pixels, which tiles are in.
    pub fn logical_size(&self) -> (u32, u32) {
        self.logical
    }

    /// The monitor's physical pixels per logical one: for gaps, the cursor
    /// and what is done with the results.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The image's pixels per logical one: for frames, reads and the
    /// detector.
    pub fn capture_scale(&self) -> f32 {
        self.capture_scale
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn ids(&self) -> impl Iterator<Item = TileId> + use<> {
        (0..self.tiles.len()).map(TileId)
    }

    /// The tile, in the monitor's logical pixels. Panics if `id` isn't one
    /// of this cache's, as do the other methods that take one.
    pub fn bounds(&self, id: TileId) -> Rect {
        self.tiles[id.0].bounds
    }

    /// What to read for the tile, in the image's pixels: every one its
    /// logical pixels cover, within the image.
    pub fn area_px(&self, id: TileId) -> Rect {
        self.tiles[id.0].area_px
    }

    /// A frame put on screen at `at` changed `dirty`, in the image's pixels,
    /// move rects included.
    pub fn frame(&mut self, at: Timestamp, dirty: &[Rect]) {
        self.set_dirty(dirty);
        let n = self.frames.push(at);
        let recent = self.frames.within(at, self.params.hot_window);
        let (w, h) = self.image;
        let whole = dirty.iter().any(|r| {
            r.x <= 0
                && r.y <= 0
                && i64::from(r.x) + i64::from(r.w) >= i64::from(w)
                && i64::from(r.y) + i64::from(r.h) >= i64::from(h)
        });
        for t in &mut self.tiles {
            if self
                .dirty
                .iter()
                .any(|r| r.intersection(&t.bounds).is_some())
            {
                t.changed(n, at, recent, &self.params);
                t.whole = whole;
            }
        }
    }

    /// A frame as with [`TileCache::frame`], put on screen while our own
    /// hints may have been on it (D-049). Its tiles are dirty, but it
    /// doesn't make them hot or keep them so, and isn't counted among the
    /// monitor's frames.
    pub fn frame_under_hints(&mut self, at: Timestamp, dirty: &[Rect]) {
        self.set_dirty(dirty);
        for t in &mut self.tiles {
            if self
                .dirty
                .iter()
                .any(|r| r.intersection(&t.bounds).is_some())
            {
                t.changed_under_hints(at);
            }
        }
    }

    /// `dirty`, in the image's pixels, as logical rects within the monitor.
    fn set_dirty(&mut self, dirty: &[Rect]) {
        let s = f64::from(self.capture_scale);
        self.dirty.clear();
        self.dirty
            .extend(dirty.iter().filter_map(|r| logical(r, s, self.logical)));
    }

    /// Capture stopped at `at`: what changes from then on goes unseen. Every
    /// tile is dirty from `at`, and blind until a read of an image put on
    /// screen after it. The first such read that finds a tile's old pixels
    /// isn't a repeat, as with a frame of the whole screen.
    pub fn lost(&mut self, at: Timestamp) {
        self.lost = Some(self.lost.map_or(at, |l| l.max(at)));
        for t in &mut self.tiles {
            t.last_change = Some(t.last_change.map_or(at, |l| l.max(at)));
            t.since = t.since.or(Some(at));
            t.whole = true;
            t.ours = false;
            t.blind = true;
        }
        self.rejoin = true;
    }

    /// When capture last stopped, if it ever did.
    pub fn lost_at(&self) -> Option<Timestamp> {
        self.lost
    }

    /// Whether the tile's newest result may be of something no longer
    /// there: capture stopped since, and no read has seen the screen.
    pub fn blind(&self, id: TileId) -> bool {
        self.tiles[id.0].blind
    }

    /// The read's image is from after capture last stopped: what was read
    /// is what is on screen.
    fn sees(&mut self, id: TileId, image: Timestamp) {
        let t = &mut self.tiles[id.0];
        if t.blind && self.lost.is_none_or(|l| image > l) {
            t.blind = false;
            self.rejoin = true;
        }
    }

    /// Tiles the background reads, and at the hotkey: those that overlap
    /// `areas`, in the monitor's physical pixels (the gaps). All of them
    /// until it is called.
    pub fn watch(&mut self, areas: &[Rect]) {
        let s = f64::from(self.scale);
        let areas: Vec<Rect> = areas
            .iter()
            .filter_map(|r| logical(r, s, self.logical))
            .collect();
        for t in &mut self.tiles {
            t.watched = areas.iter().any(|a| a.intersection(&t.bounds).is_some());
        }
    }

    pub fn state(&self, id: TileId, now: Timestamp) -> TileState {
        let t = &self.tiles[id.0];
        match t.since {
            None => TileState::Clean,
            Some(since) if t.is_hot(now, &self.params) => TileState::Hot { since },
            Some(since) => TileState::Dirty {
                since,
                settled: t.settled(now, &self.params),
            },
        }
    }

    /// The tiles to read in the background now: watched, dirty, settled,
    /// not hot, and not read in the last second. They can share one read
    /// (D-009).
    pub fn due(&self, now: Timestamp) -> Vec<TileId> {
        self.tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| t.due_at(&self.params).is_some_and(|d| d <= now))
            .map(|(i, _)| TileId(i))
            .collect()
    }

    /// When the next tile will be due, which may be now or past; `None` if
    /// no watched tile is dirty. Only a frame makes it sooner.
    pub fn next_due(&self) -> Option<Timestamp> {
        self.tiles
            .iter()
            .filter_map(|t| t.due_at(&self.params))
            .min()
    }

    /// Tiles that are repeating: their reads keep finding pixels they held
    /// before, so they are read less and less often.
    pub fn repeating(&self) -> usize {
        self.tiles.iter().filter(|t| t.repeats >= REPEATING).count()
    }

    /// The tiles to read at the hotkey: watched and not clean, hot or
    /// unsettled ones too, nearest `cursor` (the monitor's physical pixels)
    /// first.
    pub fn on_demand(&self, cursor: Point) -> Vec<TileId> {
        let s = f64::from(self.scale);
        let (cx, cy) = (f64::from(cursor.x) / s, f64::from(cursor.y) / s);
        let mut ids: Vec<(f64, TileId)> = self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| t.watched && t.since.is_some())
            .map(|(i, t)| (distance(&t.bounds, cx, cy), TileId(i)))
            .collect();
        ids.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// Why each of `ids` isn't clean at `now`, such as those of
    /// [`TileCache::on_demand`]: each counted in the first of [`Wanted`]'s
    /// reasons that holds for it. Clean tiles aren't counted.
    pub fn why(&self, ids: &[TileId], now: Timestamp) -> Wanted {
        let p = &self.params;
        let mut w = Wanted::default();
        for t in ids.iter().map(|id| &self.tiles[id.0]) {
            if t.since.is_none() {
                continue;
            }
            let n = if t.blind {
                &mut w.blind
            } else if t.ours {
                &mut w.ours
            } else if t.is_hot(now, p) {
                &mut w.hot
            } else if !t.settled(now, p) {
                &mut w.unsettled
            } else if t.due_at(p).is_some_and(|d| d > now) {
                &mut w.waiting
            } else {
                &mut w.due
            };
            *n += 1;
        }
        w
    }

    /// The tile's logical pixels, from `src`: part of the image, whose
    /// top-left pixel is `origin` in it, such as what was read for
    /// [`TileCache::area_px`]. Hash them with [`pixels::hash`].
    pub fn tile_pixels(&self, id: TileId, src: &TileImage<'_>, origin: Point, out: &mut Vec<u8>) {
        pixels::downscale_from(
            src,
            origin,
            self.capture_scale,
            self.tiles[id.0].bounds,
            out,
        );
    }

    /// A read of the tile found pixels that hash to `hash`. If the tile
    /// held them before, among its last results, that result is current
    /// again. A background read that finds them counts as a repeat, unless
    /// they are its current result and its newest change was a frame of
    /// the whole screen. A background read counts for the rate limit either
    /// way; a read at the hotkey counts for neither.
    pub fn lookup(&mut self, id: TileId, read: Read, hash: u64) -> Lookup {
        let t = &mut self.tiles[id.0];
        if !read.at_hotkey {
            t.read(read.at);
        }
        let Some(k) = t.results.iter().position(|e| e.hash == hash) else {
            return Lookup::New;
        };
        if !read.at_hotkey {
            if k > 0 || !t.whole {
                t.repeats = t.repeats.saturating_add(1);
            }
            t.whole = false;
        }
        if k > 0 {
            t.results[..=k].rotate_right(1);
            self.rejoin = true;
        }
        t.saw(read.image, &self.frames);
        self.sees(id, read.image);
        Lookup::Cached
    }

    /// What the detector found in the tile's pixels, in its own logical
    /// pixels: now the tile's current result. The oldest of its results
    /// goes when it has more than four. New pixels end its repeats, from a
    /// read at the hotkey too. A background read counts for the rate limit.
    pub fn store(&mut self, id: TileId, read: Read, hash: u64, detections: Vec<Detection>) {
        let keep = self.params.results.max(1);
        let t = &mut self.tiles[id.0];
        if !read.at_hotkey {
            t.read(read.at);
            t.whole = false;
        }
        t.repeats = 0;
        t.results.retain(|e| e.hash != hash);
        t.results.insert(0, Entry { hash, detections });
        t.results.truncate(keep);
        t.saw(read.image, &self.frames);
        self.rejoin = true;
        self.sees(id, read.image);
    }

    /// The tile's current result, in its own logical pixels; empty if it
    /// was never read.
    pub fn detections(&self, id: TileId) -> &[Detection] {
        self.tiles[id.0]
            .results
            .first()
            .map_or(&[], |e| &e.detections)
    }

    /// The hash of the pixels the tile's current result is for.
    pub fn hash(&self, id: TileId) -> Option<u64> {
        self.tiles[id.0].results.first().map(|e| e.hash)
    }

    /// The elements in every tile's current result as one list, joined at
    /// the seams, in the monitor's logical pixels. Words aren't joined: no
    /// hint is made of one, and they are more than half of what is found
    /// (#91). Dirty tiles give their last result, and blind ones none. It is
    /// joined again only after that changed.
    pub fn joined(&mut self) -> Arc<[Detection]> {
        if self.rejoin {
            let (joined, pieces) = self.join(|_, _| true);
            self.joined = joined.into();
            self.pieces = pieces;
            self.rejoin = false;
        }
        Arc::clone(&self.joined)
    }

    /// The elements that `keep` takes, asked with each one's tile and its
    /// place there, joined at the seams.
    fn join(&self, keep: impl Fn(usize, usize) -> bool) -> (Vec<Detection>, Vec<Piece>) {
        let tiles: Vec<TileDetections<'_>> = self
            .tiles
            .iter()
            .map(|t| TileDetections {
                tile: t.bounds,
                detections: match t.results.first() {
                    Some(e) if !t.blind => &e.detections,
                    _ => &[],
                },
            })
            .collect();
        seams::join_pieces(self.logical, &tiles, |t, k| {
            tiles[t].detections[k].kind == DetectionKind::Element && keep(t, k)
        })
    }

    /// [`TileCache::joined`] without what is `gone`, and what that left out
    /// of it. `gone` is asked of each element of each tile that isn't
    /// clean, with the element in the monitor's logical pixels. A clean
    /// tile's are of what is on screen, so they always stay.
    ///
    /// One joined from several is clicked in its own middle, so each of
    /// those tiles is asked of it too, and the detection of one that says it
    /// is gone goes. One that some tile still sees, in whole or in part,
    /// isn't among those left out.
    pub fn joined_without(
        &mut self,
        mut gone: impl FnMut(TileId, &Detection) -> bool,
    ) -> (Arc<[Detection]>, Vec<Detection>) {
        let all = self.joined();
        // Which detections go, of each tile that has any and isn't clean.
        let mut goes: Vec<Vec<bool>> = self
            .tiles
            .iter()
            .enumerate()
            .map(|(i, t)| match t.results.first() {
                Some(e) if !t.blind && t.since.is_some() => e
                    .detections
                    .iter()
                    .map(|d| {
                        d.kind == DetectionKind::Element
                            && gone(TileId(i), &on_monitor(d, &t.bounds))
                    })
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        let mut again = goes.iter().flatten().any(|&g| g);
        // What stays and its pieces, once anything goes.
        let mut stay: Option<(Vec<Detection>, Vec<Piece>)> = None;
        // Each round leaves out one more at least, so it ends.
        loop {
            if again {
                stay = Some(self.join(|t, k| !goes[t].get(k).is_some_and(|&g| g)));
            }
            let (list, pieces) = match &stay {
                Some((list, pieces)) => (&list[..], &pieces[..]),
                None => (&all[..], &self.pieces[..]),
            };
            let mut of = vec![0u32; list.len()];
            for p in pieces {
                of[p.of] += 1;
            }
            again = false;
            for p in pieces.iter().filter(|p| of[p.of] > 1) {
                if let Some(g) = goes[p.tile].get_mut(p.index)
                    && gone(TileId(p.tile), &list[p.of])
                {
                    *g = true;
                    again = true;
                }
            }
            if !again {
                break;
            }
        }
        let Some((stay, _)) = stay else {
            return (all, Vec::new());
        };
        let mut left_out = vec![true; all.len()];
        for p in &self.pieces {
            left_out[p.of] &= goes[p.tile].get(p.index).is_some_and(|&g| g);
        }
        let left_out = all.iter().zip(left_out).filter(|&(_, out)| out);
        let left_out = left_out.map(|(d, _)| *d).collect();
        (stay.into(), left_out)
    }
}

/// A detection in `tile`'s own pixels, in the monitor's logical ones.
fn on_monitor(d: &Detection, tile: &Rect) -> Detection {
    let (b, c) = (d.bounds, d.click_point);
    Detection {
        bounds: Rect::new(tile.x + b.x, tile.y + b.y, b.w, b.h),
        click_point: Point::new(tile.x + c.x, tile.y + c.y),
        ..*d
    }
}

/// The logical pixels that `r`, at `s` pixels per logical one, touches,
/// within `size`.
fn logical(r: &Rect, s: f64, size: (u32, u32)) -> Option<Rect> {
    let x0 = (f64::from(r.x) / s).floor();
    let y0 = (f64::from(r.y) / s).floor();
    let x1 = ((f64::from(r.x) + f64::from(r.w)) / s).ceil();
    let y1 = ((f64::from(r.y) + f64::from(r.h)) / s).ceil();
    let r = Rect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32);
    r.intersection(&Rect::new(0, 0, size.0, size.1))
}

/// The pixels that a logical rect covers, at `s` per logical one, within
/// `size`.
fn physical(r: &Rect, s: f64, size: (u32, u32)) -> Rect {
    let x0 = (f64::from(r.x) * s).floor();
    let y0 = (f64::from(r.y) * s).floor();
    let x1 = ((f64::from(r.x) + f64::from(r.w)) * s).ceil();
    let y1 = ((f64::from(r.y) + f64::from(r.h)) * s).ceil();
    let r = Rect::new(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32);
    r.intersection(&Rect::new(0, 0, size.0, size.1))
        .unwrap_or_default()
}

/// From a point to the nearest pixel of `r`; zero inside it.
fn distance(r: &Rect, x: f64, y: f64) -> f64 {
    let (x0, y0) = (f64::from(r.x), f64::from(r.y));
    let (x1, y1) = (x0 + f64::from(r.w), y0 + f64::from(r.h));
    let dx = (x0 - x).max(x - x1).max(0.0);
    let dy = (y0 - y).max(y - y1).max(0.0);
    dx.hypot(dy)
}

#[cfg(test)]
mod tests;
