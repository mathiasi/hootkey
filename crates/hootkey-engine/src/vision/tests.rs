// SPDX-License-Identifier: GPL-3.0-or-later
//! The loop against a capture whose frames come when a test sends them,
//! and a detector that counts its searches. Times are real, so the waits
//! below are generous.

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, Sender, channel};

use hootkey_a11y::mock::MockA11y;
use hootkey_core::merge::VisionBox;
use hootkey_core::{GlobalPoint, StackedWindow, space};
use hootkey_vision::{DetectError, DetectionKind};

use super::*;
use crate::power::PowerPlan;

const W: u32 = 1280;
const H: u32 = 800;
/// Every image, whole.
const IMAGE: Rect<space::Image> = Rect::at(0, 0, W, H);
/// In the first tile alone (0..224 px from the top left).
const CARET: Rect<space::Image> = Rect::at(10, 10, 3, 29);
/// In the bottom right tile alone.
const FAR: Rect<space::Image> = Rect::at(1200, 720, 10, 10);

fn monitor(id: u32) -> Monitor {
    Monitor {
        id: MonitorId(id),
        name: format!("fake {id}"),
        size_px: (W, H),
        scale: 1.0,
        origin: GlobalPoint::new(f64::from((id - 1) * W), 0.0),
        px_per_global: 1.0,
        primary: id == 1,
    }
}

/// Monitor 1 as a Mac's display: 200%, with images at its points, `W` × `H`
/// (D-050). It has the same tiles as [`monitor`].
fn at_200_percent() -> Monitor {
    Monitor {
        size_px: (2 * W, 2 * H),
        scale: 2.0,
        px_per_global: 2.0,
        ..monitor(1)
    }
}

/// Short times, so tests are quick.
fn params() -> Params {
    Params {
        cache: hootkey_tilecache::Params {
            settle: Duration::from_millis(30),
            read_interval: Duration::from_millis(100),
            repeat_max: Duration::from_millis(100),
            ..hootkey_tilecache::Params::default()
        },
        pass_gap: Duration::from_millis(50),
        gaps_every: Duration::from_millis(50),
        hide_margin: Duration::from_millis(10),
        hide_timeout: Duration::from_millis(300),
        retry_after: Duration::from_millis(100),
        ..Params::default()
    }
}

/// What the fake reader was asked to read, read by read; how long it takes
/// per area; and whether reads are held.
#[derive(Clone, Default)]
struct Reads {
    areas: Arc<Mutex<Vec<Vec<Rect<space::Image>>>>>,
    per_area: Arc<Mutex<Duration>>,
    held: Arc<(Mutex<bool>, Condvar)>,
}

impl Reads {
    /// Keeps the worker in its next read, which is in `areas` by then, until
    /// this is dropped. Drop it before the [`Vision`], which waits for the
    /// worker.
    fn hold(&self) -> Held {
        *lock(&self.held.0) = true;
        Held(self.held.clone())
    }

    fn wait_while_held(&self) {
        let (held, let_go) = &*self.held;
        drop(let_go.wait_while(lock(held), |h| *h).unwrap());
    }
}

struct Held(Arc<(Mutex<bool>, Condvar)>);

impl Drop for Held {
    fn drop(&mut self) {
        *lock(&self.0.0) = false;
        self.0.1.notify_all();
    }
}

/// What a stream does next.
enum Feed {
    /// What changed, and the screen after it if it changed.
    Frame {
        dirty: Vec<Rect<space::Image>>,
        image: Option<Vec<u8>>,
    },
    /// It ends by itself, as the Mac's may (`HeldStream`): its image goes,
    /// it tells its switch, and it waits on.
    End,
    /// The capture thread panics.
    Panic,
}

type Image = Arc<Mutex<Option<(Vec<u8>, Timestamp)>>>;

struct FakeCapture {
    monitors: Vec<Monitor>,
    feeds: Mutex<HashMap<MonitorId, Receiver<Feed>>>,
    images: HashMap<MonitorId, Image>,
    reads: Arc<AtomicUsize>,
    log: Reads,
}

impl ScreenCapture for FakeCapture {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError> {
        Ok(self.monitors.clone())
    }

    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError> {
        let rx = lock(&self.feeds)
            .remove(&monitor)
            .ok_or(CaptureError::UnknownMonitor(monitor))?;
        Ok(Box::new(FakeStream {
            monitor,
            rx,
            image: self.images[&monitor].clone(),
            switch: Switch::new(),
            dirty: Vec::new(),
            reads: self.reads.clone(),
            log: self.log.clone(),
        }))
    }
}

struct FakeStream {
    monitor: MonitorId,
    rx: Receiver<Feed>,
    image: Image,
    switch: Switch,
    dirty: Vec<Rect<space::Image>>,
    reads: Arc<AtomicUsize>,
    log: Reads,
}

impl MonitorStream for FakeStream {
    fn monitor(&self) -> MonitorId {
        self.monitor
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError> {
        if !self.switch.wait_open(timeout) {
            return Ok(None);
        }
        // As a real stream, never longer than `WAIT` once open.
        let Ok(feed) = self.rx.recv_timeout(timeout.min(WAIT)) else {
            return Ok(None);
        };
        let at = Timestamp::now();
        let (dirty, image) = match feed {
            Feed::Frame { dirty, image } => (dirty, image),
            Feed::End => {
                *lock(&self.image) = None;
                self.switch.report_lost(at);
                return Ok(None);
            }
            Feed::Panic => panic!("the test's panic"),
        };
        if let Some(image) = image {
            *lock(&self.image) = Some((image, at));
        }
        self.dirty = dirty;
        Ok(Some(Frame {
            monitor: self.monitor,
            presented_at: at,
            size_px: (W, H),
            dirty: &self.dirty,
        }))
    }

    fn reader(&self) -> Result<Box<dyn PixelReader>, CaptureError> {
        Ok(Box::new(FakeReader {
            image: self.image.clone(),
            reads: self.reads.clone(),
            log: self.log.clone(),
        }))
    }

    fn switch(&self) -> Switch {
        self.switch.clone()
    }
}

struct FakeReader {
    image: Image,
    reads: Arc<AtomicUsize>,
    log: Reads,
}

impl PixelReader for FakeReader {
    fn read(
        &mut self,
        areas: &[Rect<space::Image>],
        out: &mut PixelBuffer,
    ) -> Result<Timestamp, CaptureError> {
        out.clear();
        lock(&self.log.areas).push(areas.to_vec());
        self.log.wait_while_held();
        let per_area = *lock(&self.log.per_area);
        if !per_area.is_zero() {
            thread::sleep(per_area * u32::try_from(areas.len()).unwrap());
        }
        let image = lock(&self.image);
        let Some((bgra, at)) = image.as_ref() else {
            return Err(CaptureError::NoImage);
        };
        self.reads.fetch_add(1, Ordering::Relaxed);
        let pitch = W as usize * 4;
        for area in areas {
            let (x, w) = (area.x as usize * 4, area.w as usize * 4);
            let dst = out.push(*area);
            for (row, y) in dst.chunks_exact_mut(w).zip(area.y as usize..) {
                let from = y * pitch + x;
                row.copy_from_slice(&bgra[from..from + w]);
            }
        }
        Ok(*at)
    }
}

/// The worker's raises, as they began (true) and ended.
#[derive(Clone, Default)]
struct Raises(Arc<Mutex<Vec<bool>>>);

impl Raises {
    fn hook(&self) -> RaiseWorker {
        let raises = self.clone();
        Box::new(move || {
            lock(&raises.0).push(true);
            Box::new(Raise(raises.clone()))
        })
    }

    /// How many began, and how many ended.
    fn counts(&self) -> (usize, usize) {
        let log = lock(&self.0);
        let began = log.iter().filter(|&&began| began).count();
        (began, log.len() - began)
    }

    fn lasts(&self) -> bool {
        let (began, ended) = self.counts();
        began > ended
    }
}

struct Raise(Raises);

impl Drop for Raise {
    fn drop(&mut self) {
        lock(&self.0.0).push(false);
    }
}

/// Finds one element per tile, counts its searches, and keeps the scale it
/// was last given, and whether the worker was raised at each search. Panics
/// instead once `panics` is set.
#[derive(Clone, Default)]
struct Counting {
    panics: Arc<AtomicBool>,
    searches: Arc<AtomicUsize>,
    scale: Arc<Mutex<Option<Scale<space::Image>>>>,
    raises: Raises,
    raised: Arc<Mutex<Vec<bool>>>,
}

impl Detector for Counting {
    fn name(&self) -> &'static str {
        "counting"
    }

    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        scale: Scale<space::Image>,
        out: &mut Vec<Detection<Tile>>,
    ) -> Result<(), DetectError> {
        tile.check()?;
        assert!(!self.panics.load(Ordering::Relaxed), "the test's panic");
        self.searches.fetch_add(1, Ordering::Relaxed);
        *lock(&self.scale) = Some(scale);
        lock(&self.raised).push(self.raises.lasts());
        let bounds = Rect::at(1, 1, 8, 8);
        out.push(Detection {
            bounds,
            click_point: bounds.center(),
            confidence: 0.5,
            kind: DetectionKind::Element,
        });
        Ok(())
    }
}

struct Rig {
    vision: Vision,
    capture: FakeCapture,
    feeds: HashMap<MonitorId, Sender<Feed>>,
    screens: HashMap<MonitorId, Vec<u8>>,
    reads: Arc<AtomicUsize>,
    log: Reads,
    detector: Counting,
    a11y: Arc<MockA11y>,
}

impl Rig {
    fn new(ids: &[u32], background: bool, a11y: MockA11y) -> Self {
        Self::with(ids, background, a11y, params())
    }

    fn with(ids: &[u32], background: bool, a11y: MockA11y, params: Params) -> Self {
        let monitors = ids.iter().map(|&id| monitor(id)).collect();
        let options = Options {
            params,
            background,
            ..Options::default()
        };
        Self::start(monitors, a11y, options)
    }

    /// A Mac's display, captured at its points, with the loop off.
    fn at_points(a11y: MockA11y) -> Self {
        let options = Options {
            params: params(),
            capture_scale: Some(Scale::new(1.0)),
            background: false,
            ..Options::default()
        };
        Self::start(vec![at_200_percent()], a11y, options)
    }

    fn start(monitors: Vec<Monitor>, a11y: MockA11y, options: Options) -> Self {
        Self::start_without(&[], monitors, a11y, options).unwrap()
    }

    /// Every monitor's images are `W` × `H`. Those in `missing` can't be
    /// captured until [`Rig::can_capture`].
    fn start_without(
        missing: &[u32],
        monitors: Vec<Monitor>,
        a11y: MockA11y,
        options: Options,
    ) -> Result<Self, VisionError> {
        Self::start_with(missing, monitors, a11y, options, &mut capture_thread)
    }

    /// As [`Rig::start_without`], with `spawn` to start capture threads.
    fn start_with(
        missing: &[u32],
        monitors: Vec<Monitor>,
        a11y: MockA11y,
        mut options: Options,
        spawn: Spawn<'_>,
    ) -> Result<Self, VisionError> {
        let (mut feeds, mut rxs, mut images) = (HashMap::new(), HashMap::new(), HashMap::new());
        for m in &monitors {
            let (tx, rx) = channel();
            feeds.insert(m.id, tx);
            if !missing.contains(&m.id.0) {
                rxs.insert(m.id, rx);
            }
            images.insert(m.id, Image::default());
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let log = Reads::default();
        let capture = FakeCapture {
            monitors: monitors.clone(),
            feeds: Mutex::new(rxs),
            images,
            reads: reads.clone(),
            log: log.clone(),
        };
        let detector = Counting::default();
        options.raise_worker = Some(detector.raises.hook());
        let a11y = Arc::new(a11y);
        let vision = Vision::start_with(
            &capture,
            &monitors,
            a11y.clone(),
            Box::new(detector.clone()),
            options,
            |_| None,
            spawn,
        )?;
        let screens = monitors
            .iter()
            .map(|m| (m.id, vec![200u8; (W * H * 4) as usize]))
            .collect();
        Ok(Self {
            vision,
            capture,
            feeds,
            screens,
            reads,
            log,
            detector,
            a11y,
        })
    }

    /// Monitor `id` can be captured from now on. The next stream of it has an
    /// image of its own.
    fn can_capture(&mut self, id: u32) {
        let (tx, rx) = channel();
        self.feeds.insert(MonitorId(id), tx);
        self.capture.images.insert(MonitorId(id), Image::default());
        lock(&self.capture.feeds).insert(MonitorId(id), rx);
    }

    /// The first image, all dirty, as capture sends it when it opens.
    fn first_image(&self, id: u32) {
        let id = MonitorId(id);
        self.feeds[&id]
            .send(Feed::Frame {
                dirty: vec![IMAGE],
                image: Some(self.screens[&id].clone()),
            })
            .unwrap();
    }

    /// Monitor `id`'s stream ends by itself, with its switch open.
    fn end(&self, id: u32) {
        self.feeds[&MonitorId(id)].send(Feed::End).unwrap();
    }

    /// Paints `r` in a new grey, and sends the frame.
    fn change(&mut self, id: u32, r: Rect<space::Image>, grey: u8) {
        let id = MonitorId(id);
        let screen = self.screens.get_mut(&id).unwrap();
        for y in r.y..r.y + r.h as i32 {
            for x in r.x..r.x + r.w as i32 {
                let i = (y as usize * W as usize + x as usize) * 4;
                screen[i..i + 3].fill(grey);
            }
        }
        self.feeds[&id]
            .send(Feed::Frame {
                dirty: vec![r],
                image: Some(screen.clone()),
            })
            .unwrap();
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }

    fn searches(&self) -> usize {
        self.detector.searches.load(Ordering::Relaxed)
    }

    /// Waits until every tile of monitor `id` has its result, which comes
    /// after its search is counted.
    fn all_found(&self, id: u32) -> bool {
        let h = self.vision.handle();
        until(|| h.snapshot(MonitorId(id), None).boxes.len() == 24)
    }

    /// Waits until the capture threads handed over `n` frames in all.
    fn frames(&self, seen: &mut u64, n: u64) {
        assert!(until(|| {
            *seen += self.vision.take_stats().frames;
            *seen >= n
        }));
    }

    /// The tiles the hotkey on monitor `id` would read now, with the cursor
    /// at the top left.
    fn on_demand(&self, id: u32) -> Vec<TileId> {
        let shared = &self.vision.shared;
        let i = shared.index(MonitorId(id)).unwrap();
        shared.monitors[i].state().cache.on_demand(Point::new(0, 0))
    }

    /// The hotkey on monitor 1, with the cursor at the top left, and as
    /// long as it takes.
    fn hotkey(&self) -> VisionSnapshot {
        self.hotkey_until(Timestamp::now().saturating_add(Duration::from_secs(30)))
    }

    fn hotkey_until(&self, deadline: Timestamp) -> VisionSnapshot {
        self.hotkey_at(Some(Point::new(0, 0)), deadline)
    }

    fn hotkey_at(&self, cursor: Option<Point>, deadline: Timestamp) -> VisionSnapshot {
        let h = self.vision.handle();
        h.refresh(MonitorId(1), cursor, Timestamp::now(), deadline);
        // With the windows as accessibility has them now, as the engine does.
        h.snapshot(MonitorId(1), self.windows(1).as_ref())
    }

    /// The hotkey on monitor 1 as [`Rig::hotkey`], with `now` the windows
    /// accessibility had for it.
    fn hotkey_with(&self, now: Option<Arc<WindowStack>>) -> VisionSnapshot {
        let h = self.vision.handle();
        let at = Timestamp::now();
        let deadline = at.saturating_add(Duration::from_secs(30));
        h.refresh(MonitorId(1), Some(Point::new(0, 0)), at, deadline);
        h.snapshot(MonitorId(1), now.as_ref())
    }

    fn windows(&self, id: u32) -> Option<Arc<WindowStack>> {
        self.a11y
            .snapshot(MonitorId(id), Timestamp::now())
            .ok()
            .and_then(|s| s.windows.clone())
    }

    /// What vision gives for monitor `id` when another one is refreshed.
    fn unrefreshed(&self, id: u32) -> VisionSnapshot {
        let now = self.windows(id);
        self.vision.handle().snapshot(MonitorId(id), now.as_ref())
    }
}

/// Polls `f` for up to 5 s.
fn until(mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    f()
}

fn calm() {
    thread::sleep(Duration::from_millis(300));
}

#[test]
fn settled_tiles_are_read_together_and_a_still_screen_wakes_nothing() {
    let mut rig = Rig::new(&[1], true, MockA11y::new());
    rig.first_image(1);
    // Blank tiles hash alike, but each tile has its own results.
    assert!(until(|| rig.searches() == 24));
    assert_eq!(rig.reads(), 1);
    let _ = rig.vision.take_stats();

    calm();
    let quiet = rig.vision.take_stats();
    assert_eq!(quiet.wakes, 0, "{quiet:?}");
    assert_eq!(rig.reads(), 1);

    rig.change(1, CARET, 0);
    // The worker counts a read after its searches, all at once.
    let mut s = Stats::default();
    assert!(until(|| {
        s = rig.vision.take_stats();
        s.reads > 0
    }));
    assert_eq!((s.reads, s.tiles_read, s.searched), (1, 1, 1), "{s:?}");
    assert_eq!(rig.searches(), 25);
}

#[test]
fn nothing_is_read_while_hints_may_be_on_screen() {
    let mut rig = Rig::new(&[1], true, MockA11y::new());
    rig.first_image(1);
    assert!(until(|| rig.searches() == 24));

    let handle = rig.vision.handle();
    handle.hints_shown();
    rig.change(1, CARET, 0);
    calm();
    assert_eq!(rig.searches(), 24);

    // No frame after the hide: the loop goes on after the timeout.
    handle.hints_hidden(Timestamp::now());
    assert!(until(|| rig.searches() == 25));
}

#[test]
fn a_frame_after_the_hide_ends_the_wait() {
    // A long timeout, so that only the frame can end the wait in time,
    // however slow the machine.
    let params = Params {
        hide_timeout: Duration::from_secs(60),
        ..params()
    };
    let mut rig = Rig::with(&[1], true, MockA11y::new(), params);
    rig.first_image(1);
    assert!(until(|| rig.searches() == 24));

    let handle = rig.vision.handle();
    handle.hints_shown();
    rig.change(1, FAR, 0);
    calm();
    assert_eq!(rig.searches(), 24);
    handle.hints_hidden(Timestamp::now());
    thread::sleep(params.hide_margin * 2);
    rig.change(1, FAR, 50);
    assert!(until(|| rig.searches() == 25));
}

#[test]
fn a_frame_that_may_still_show_hints_does_not_end_the_wait() {
    // Long, so that however slow the machine, the frame below is within it.
    let params = Params {
        hide_margin: Duration::from_secs(60),
        ..params()
    };
    let mut rig = Rig::with(&[1], true, MockA11y::new(), params);
    rig.first_image(1);
    assert!(until(|| rig.searches() == 24));

    let handle = rig.vision.handle();
    handle.hints_shown();
    let start = Instant::now();
    handle.hints_hidden(Timestamp::now());
    // The last frame there is, as on a still screen: the hide's own.
    rig.change(1, CARET, 0);
    // It is read once the wait is over, and once only.
    assert!(until(|| rig.searches() == 25));
    assert!(start.elapsed() >= params.hide_timeout);
    calm();
    assert_eq!(rig.searches(), 25);
}

#[test]
fn with_the_loop_off_frames_are_kept_but_nothing_is_read() {
    let rig = Rig::new(&[1], false, MockA11y::new());
    rig.first_image(1);
    assert!(until(|| rig.vision.take_stats().frames == 1));
    calm();
    assert_eq!(rig.reads(), 0);
    assert_eq!(rig.vision.take_stats().wakes, 0);

    rig.vision.apply(&PowerPlan {
        background: true,
        hotkey: true,
        capture: Vec::new(),
    });
    assert!(rig.vision.background());
    assert!(until(|| rig.searches() == 24));
}

#[test]
fn started_parked_nothing_is_captured_until_the_plan_opens_it() {
    let options = Options {
        params: params(),
        capture: Capture::Parked,
        ..Options::default()
    };
    let rig = Rig::start(vec![monitor(1), monitor(2)], MockA11y::new(), options);
    let all = |c| vec![(MonitorId(1), c), (MonitorId(2), c)];
    assert_eq!(rig.vision.capture(), all(Capture::Parked));
    rig.first_image(1);
    rig.first_image(2);
    calm();
    assert_eq!(rig.vision.take_stats().frames, 0);

    rig.vision.apply(&PowerPlan {
        background: true,
        hotkey: true,
        capture: all(Capture::Open),
    });
    assert!(rig.all_found(1) && rig.all_found(2));
}

#[test]
fn a_closed_monitor_is_left_alone_until_its_first_image() {
    let mut rig = Rig::new(&[1, 2], true, MockA11y::new());
    rig.first_image(1);
    rig.first_image(2);
    assert!(until(|| rig.searches() == 48));

    let plan = |c| PowerPlan {
        background: true,
        hotkey: true,
        capture: vec![(MonitorId(1), c)],
    };
    rig.vision.apply(&plan(Capture::Closed));
    assert_eq!(rig.vision.capture()[0], (MonitorId(1), Capture::Closed));
    rig.change(2, CARET, 0);
    assert!(until(|| rig.searches() == 49));
    // A frame of monitor 1's while it is closed isn't read.
    rig.change(1, CARET, 0);
    calm();
    assert_eq!(rig.searches(), 49);

    // Opened again, capture sends its first image all dirty: every tile is
    // read, and only the one that changed is searched.
    rig.vision.apply(&plan(Capture::Open));
    rig.first_image(1);
    assert!(until(|| rig.searches() == 50));
    calm();
    assert_eq!(rig.searches(), 50);
}

#[test]
fn only_tiles_in_gaps_are_read_and_others_wake_nothing() {
    let a11y = MockA11y::new();
    a11y.set_gaps(MonitorId(1), vec![Rect::new(0, 0, 100, 100)]);
    let mut rig = Rig::new(&[1], true, a11y);
    rig.first_image(1);
    assert!(until(|| rig.searches() == 1));
    calm();
    assert_eq!(rig.searches(), 1);
    assert!(rig.a11y.gap_asks() >= 1);
    let _ = rig.vision.take_stats();

    rig.change(1, FAR, 0);
    calm();
    let s = rig.vision.take_stats();
    assert_eq!((s.frames, s.wakes, s.reads), (1, 0, 0), "{s:?}");

    rig.change(1, CARET, 0);
    assert!(until(|| rig.searches() == 2));
}

#[test]
fn passes_keep_their_gap() {
    let mut rig = Rig::new(&[1], true, MockA11y::new());
    rig.first_image(1);
    assert!(until(|| rig.searches() == 24));
    // The cap counts from each pass's start.
    let _ = rig.vision.take_stats();
    let start = Instant::now();
    // A change every 40 ms, each settled after 30 ms. Each is in the
    // 32 px two tiles share (tiles start at x = 0, 224, 448, 672, 896 and
    // 1024), and no two pairs share a tile, so every read has two tiles
    // or more however slow the machine is.
    let xs = [230, 678, 1030];
    let mut k = 0;
    while start.elapsed() < Duration::from_millis(1000) {
        let x = xs[k % xs.len()];
        let y = [100, 300, 500, 650][k / xs.len() % 4];
        rig.change(1, Rect::at(x, y, 4, 4), (k % 200) as u8);
        k += 1;
        thread::sleep(Duration::from_millis(40));
    }
    calm();
    let s = rig.vision.take_stats();
    let secs = start.elapsed().as_secs_f64();
    // 50 ms between passes in these params: 20 a second at most.
    assert!(
        (s.passes as f64) <= secs * 20.0 + 1.0,
        "{} passes in {secs:.2} s",
        s.passes
    );
    assert!(s.passes >= 2, "{s:?}");
    // Tiles that settled together share a read.
    assert!(s.tiles_read >= 2 * s.reads, "{s:?}");
}

#[test]
fn a_failed_read_is_tried_again_later() {
    let rig = Rig::new(&[1], true, MockA11y::new());
    // A frame without an image: the read finds none.
    rig.feeds[&MonitorId(1)]
        .send(Feed::Frame {
            dirty: vec![IMAGE],
            image: None,
        })
        .unwrap();
    let mut start = Instant::now();
    assert!(until(|| {
        start = Instant::now();
        rig.vision.take_stats().read_errors >= 1
    }));
    calm();
    // Once per `retry_after` at most, not in a loop: 4 in the 300 ms above,
    // if they took no longer.
    let s = rig.vision.take_stats();
    let most = start.elapsed().as_millis() / params().retry_after.as_millis() + 1;
    assert!(u128::from(s.read_errors) <= most, "{s:?}");
    rig.first_image(1);
    assert!(until(|| rig.searches() == 24));
}

#[test]
fn dropping_stops_every_thread() {
    let rig = Rig::new(&[1, 2], true, MockA11y::new());
    rig.first_image(1);
    assert!(until(|| rig.searches() == 24));
    let start = Instant::now();
    drop(rig);
    // Each capture thread waits out its wait, up to WAIT.
    assert!(start.elapsed() < WAIT + Duration::from_secs(2));
}

#[test]
fn the_hotkey_reads_every_tile_not_clean_and_gives_what_was_found() {
    let mut rig = Rig::new(&[1], false, MockA11y::new());
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    let got = rig.hotkey();
    let r = got.refresh.unwrap();
    assert_eq!(
        (r.wanted, r.read, r.hashed, r.searched, r.late, r.reading),
        (24, 24, 24, 24, 0, 0),
        "{r:?}"
    );
    assert!(r.started <= r.ended);
    assert_eq!(got.boxes.len(), 24);
    // Logical (1, 1, 8, 8) in the first tile, at 100%.
    assert!(got.boxes.contains(&VisionBox {
        bounds: Rect::new(1, 1, 8, 8),
        click_point: Point::new(5, 5),
        confidence: 0.5,
    }));
    // Three quarters of this small screen is 11.7 of its 24 tiles, all
    // 256 px square, and past that the reader would copy the whole image:
    // reads of 11, 11 and 2.
    assert_eq!((r.reads, rig.reads()), (3, 3));
    let sizes: Vec<usize> = lock(&rig.log.areas).iter().map(Vec::len).collect();
    assert_eq!(sizes, [11, 11, 2]);

    // Only what changed since.
    rig.change(1, CARET, 0);
    rig.frames(&mut frames, 2);
    let r = rig.hotkey().refresh.unwrap();
    assert_eq!(
        (r.wanted, r.read, r.searched, r.late),
        (1, 1, 1, 0),
        "{r:?}"
    );
    // Nothing changed: nothing to read.
    let got = rig.hotkey();
    assert_eq!(got.refresh.unwrap().wanted, 0);
    assert_eq!(got.boxes.len(), 24);
    assert_eq!(rig.reads(), 4);
    // Another monitor's snapshot has no refresh.
    assert_eq!(
        rig.vision.handle().snapshot(MonitorId(2), None),
        VisionSnapshot::default()
    );
}

#[test]
fn tiles_not_done_by_the_deadline_give_their_last_result() {
    let mut rig = Rig::new(&[1], false, MockA11y::new());
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    // A deadline already past: nothing is done, whatever the machine.
    let got = rig.hotkey_until(Timestamp::now());
    let r = got.refresh.unwrap();
    assert_eq!((r.wanted, r.hashed, r.late), (24, 0, 24), "{r:?}");
    assert!(r.started <= r.ended);
    assert!(got.boxes.is_empty());

    assert_eq!(rig.hotkey().boxes.len(), 24);
    rig.change(1, CARET, 0);
    rig.frames(&mut frames, 2);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 1);
    assert_eq!(got.boxes.len(), 24);
}

#[test]
fn with_vision_off_the_hotkey_reads_nothing() {
    let rig = Rig::new(&[1], false, MockA11y::new());
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    rig.vision.apply(&PowerPlan {
        background: false,
        hotkey: false,
        capture: Vec::new(),
    });
    assert_eq!(rig.hotkey(), VisionSnapshot::default());
    assert_eq!(rig.reads(), 0);
}

#[test]
fn after_capture_closed_its_tiles_give_nothing_until_read_again() {
    let rig = Rig::new(&[1], true, MockA11y::new());
    rig.first_image(1);
    assert!(rig.all_found(1));
    assert_eq!(rig.searches(), 24);
    let snapshot = || rig.vision.handle().snapshot(MonitorId(1), None);

    let plan = |c| PowerPlan {
        background: true,
        hotkey: true,
        capture: vec![(MonitorId(1), c)],
    };
    rig.vision.apply(&plan(Capture::Closed));
    assert!(snapshot().boxes.is_empty());
    // Open again, the image a closed stream kept doesn't count: still
    // nothing, and no time spent on it.
    rig.vision.apply(&plan(Capture::Open));
    let r = rig.hotkey().refresh.unwrap();
    assert_eq!((r.wanted, r.hashed, r.late), (24, 0, 24), "{r:?}");
    assert!(snapshot().boxes.is_empty());
    // Its first image does, and finds the same pixels: no search.
    rig.first_image(1);
    assert!(until(|| snapshot().boxes.len() == 24));
    assert_eq!(rig.searches(), 24);
}

#[test]
fn after_a_stream_ended_by_itself_its_tiles_give_nothing_until_read_again() {
    let rig = Rig::new(&[1], true, MockA11y::new());
    rig.first_image(1);
    assert!(rig.all_found(1));
    assert_eq!(rig.searches(), 24);
    let snapshot = || rig.vision.handle().snapshot(MonitorId(1), None);

    rig.end(1);
    assert!(until(|| snapshot().boxes.is_empty()));
    assert_eq!(rig.vision.capture(), [(MonitorId(1), Capture::Open)]);
    // The hotkey gets its answer, with nothing in it.
    let got = rig.hotkey();
    let r = got.refresh.unwrap();
    assert_eq!((r.wanted, r.why.blind), (24, 24), "{r:?}");
    assert_eq!((r.read, r.late), (0, 24), "{r:?}");
    assert!(got.boxes.is_empty());

    // Its next stream's first image finds the same pixels: no search.
    rig.first_image(1);
    assert!(until(|| snapshot().boxes.len() == 24));
    assert_eq!(rig.searches(), 24);
}

#[test]
fn a_refusal_is_told_once_for_all_monitors_and_a_stop_counts_most() {
    use Refusal::{NotAllowed, Stopped};
    let rig = Rig::new(&[1, 2, 3], false, MockA11y::new());
    assert_eq!(rig.vision.take_refused(), None);
    for (refusals, told) in [
        ([None, Some(NotAllowed), None], NotAllowed),
        // As macOS ends every stream at once.
        ([Some(Stopped); 3], Stopped),
        ([Some(Stopped), None, Some(NotAllowed)], Stopped),
        ([Some(NotAllowed), Some(Stopped), None], Stopped),
    ] {
        for (w, refusal) in rig.vision.shared.monitors.iter().zip(refusals) {
            if let Some(r) = refusal {
                w.switch().unwrap().report_refused(r);
            }
        }
        assert_eq!(rig.vision.take_refused(), Some(told), "{refusals:?}");
        assert_eq!(rig.vision.take_refused(), None, "{refusals:?}");
    }
}

#[test]
fn a_monitor_whose_stream_ended_is_left_alone_until_its_next_image() {
    let mut rig = Rig::new(&[1, 2], true, MockA11y::new());
    rig.first_image(1);
    rig.first_image(2);
    assert!(until(|| rig.searches() == 48));
    calm();
    // As when the user stops it from the menu bar: it stays off.
    rig.end(1);
    assert!(until(|| {
        let got = rig.vision.handle().snapshot(MonitorId(1), None);
        got.boxes.is_empty()
    }));
    let _ = rig.vision.take_stats();

    // The other monitor is still read, and the pass that does it doesn't
    // keep trying this one.
    rig.change(2, CARET, 0);
    assert!(until(|| rig.searches() == 49));
    calm();
    let s = rig.vision.take_stats();
    assert_eq!((s.reads, s.read_errors), (1, 0), "{s:?}");
    calm();
    assert_eq!(rig.vision.take_stats().wakes, 0);

    rig.first_image(1);
    assert!(until(|| {
        let got = rig.vision.handle().snapshot(MonitorId(1), None);
        got.boxes.len() == 24
    }));
}

/// As on a monitor that was rotated when Hootkey started, on Windows.
#[test]
fn a_monitor_whose_stream_never_had_an_image_is_left_alone_until_its_first() {
    let rig = Rig::new(&[1], false, MockA11y::new());
    rig.end(1);
    assert!(until(|| rig.vision.shared.monitors[0].state().ended));
    // As the app does once vision has started. Every tile is dirty.
    rig.vision.apply(&PowerPlan {
        background: true,
        hotkey: true,
        capture: Vec::new(),
    });
    assert!(until(|| rig.vision.shared.stats().wakes > 0));
    calm();
    let s = rig.vision.take_stats();
    assert_eq!((s.wakes, s.reads, s.read_errors), (1, 0, 0), "{s:?}");
    // The hotkey gets its answer, with nothing in it.
    let got = rig.hotkey();
    assert!(got.boxes.is_empty());
    assert_eq!(got.refresh.unwrap().read, 0);

    rig.first_image(1);
    assert!(rig.all_found(1));
}

#[test]
fn the_hotkey_waits_for_a_frame_after_the_hints_went() {
    // A long timeout, so that no machine is slow enough to reach it.
    let params = Params {
        hide_timeout: Duration::from_secs(60),
        ..params()
    };
    let mut rig = Rig::with(&[1], false, MockA11y::new(), params);
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    assert_eq!(rig.hotkey().refresh.unwrap().searched, 24);

    let h = rig.vision.handle();
    h.hints_shown();
    rig.change(1, CARET, 0);
    rig.frames(&mut frames, 2);
    h.hints_hidden(Timestamp::now());
    // The image may show the hints: not even read.
    let reads = rig.reads();
    let r = rig.hotkey().refresh.unwrap();
    assert_eq!((r.wanted, r.read, r.late), (1, 0, 1), "{r:?}");
    assert_eq!(rig.reads(), reads);
    // It changed while the hints were up: ours, as far as anyone can tell.
    assert_eq!(r.why.ours, 1, "{r:?}");
    // A frame after the hide: it is.
    thread::sleep(params.hide_margin * 2);
    rig.change(1, CARET, 50);
    rig.frames(&mut frames, 3);
    let r = rig.hotkey().refresh.unwrap();
    assert_eq!(
        (r.wanted, r.read, r.searched, r.late),
        (1, 1, 1, 0),
        "{r:?}"
    );
    // That frame was the app's own.
    assert_eq!(r.why.ours, 0, "{r:?}");
    assert_eq!(r.why.unsettled + r.why.due, 1, "{r:?}");
}

#[test]
fn with_the_loop_off_gaps_are_asked_after_the_hotkey() {
    let a11y = MockA11y::new();
    a11y.set_gaps(MonitorId(1), vec![Rect::new(0, 0, 100, 100)]);
    let mut rig = Rig::new(&[1], false, a11y);
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    // No gaps yet: every tile.
    assert_eq!(rig.hotkey().refresh.unwrap().wanted, 24);
    assert!(until(|| rig.a11y.gap_asks() >= 1));
    rig.change(1, FAR, 0);
    rig.change(1, CARET, 0);
    rig.frames(&mut frames, 3);
    // The worker watches the gaps just after it asks for them. Both frames
    // are in the cache, so one tile means FAR's is no longer watched.
    assert!(until(|| rig.on_demand(1).len() == 1));
    assert_eq!(rig.hotkey().refresh.unwrap().wanted, 1);
}

fn ms(t: f64) -> Duration {
    Duration::from_secs_f64(t / 1000.0)
}

fn near(a: f64, b: f64, by: f64) -> bool {
    (a - b).abs() <= by
}

/// A read 1 ms, plus 0.1 ms a tile; a tile 0.4 ms more.
fn half_ms_a_tile() -> Learned {
    Learned::new(Costs {
        fixed: ms(1.0),
        per_tile: ms(0.1),
        tile: ms(0.4),
    })
}

#[test]
fn the_cost_of_a_read_starts_as_given_and_follows_reads_of_different_sizes() {
    let mut l = Learned::new(Costs::default());
    let (fixed, per_tile) = l.line();
    assert!(near(fixed, 1.5, 1e-9) && near(per_tile, 0.25, 1e-9));
    for _ in 0..30 {
        for n in [2, 10, 30] {
            l.read(n, ms(1.0 + 0.1 * n as f64));
        }
    }
    let (fixed, per_tile) = l.line();
    assert!(
        near(fixed, 1.0, 0.05) && near(per_tile, 0.1, 0.01),
        "{fixed} {per_tile}"
    );
    // Newer reads count most.
    for _ in 0..20 {
        for n in [2, 10, 30] {
            l.read(n, ms(1.0 + 0.3 * n as f64));
        }
    }
    let (_, per_tile) = l.line();
    assert!(near(per_tile, 0.3, 0.02), "{per_tile}");
}

#[test]
fn reads_of_one_size_keep_a_slope_from_the_start() {
    let mut l = Learned::new(Costs::default());
    for _ in 0..50 {
        l.read(1, ms(0.8));
    }
    let (fixed, per_tile) = l.line();
    // A tile costs what was timed, and more tiles more.
    assert!(near(fixed + per_tile, 0.8, 0.05), "{fixed} {per_tile}");
    assert!(per_tile > 0.1, "{per_tile}");
    // Reads that read nothing tell nothing.
    let before = l;
    l.read(0, ms(5.0));
    assert_eq!(l, before);
}

#[test]
fn a_tile_costs_what_tiles_cost_lately() {
    let mut l = Learned::new(Costs::default());
    for _ in 0..100 {
        l.tile(ms(0.04));
    }
    assert!(near(l.tile, 0.04, 0.001), "{}", l.tile);
}

#[test]
fn as_many_tiles_fit_as_the_time_allows() {
    let l = half_ms_a_tile();
    assert_eq!(l.fits(ms(10.2)), 18);
    assert_eq!(l.fits(ms(1.6)), 1);
    assert_eq!(l.fits(ms(1.2)), 0);
    assert_eq!(l.fits(Duration::ZERO), 0);
}

#[test]
fn the_first_read_at_the_hotkey_takes_what_fits_in_half_the_time() {
    let l = half_ms_a_tile();
    let small: Vec<Rect<_>> = (0..40).map(|k| Rect::at(k * 10, 0, 10, 10)).collect();
    let screen = (2560, 1440);
    assert_eq!(chunk(&l, ms(9.2), false, &small, screen), 16);
    assert_eq!(chunk(&l, ms(9.2), true, &small, screen), 7);
    // At least one tile, if one fits at all.
    assert_eq!(chunk(&l, ms(2.0), true, &small, screen), 1);
    assert_eq!(chunk(&l, ms(1.2), true, &small, screen), 0);
    // No more than there are.
    assert_eq!(
        chunk(&l, Duration::from_secs(1), true, &small[..5], screen),
        5
    );
}

#[test]
fn a_read_at_the_hotkey_never_copies_the_whole_image() {
    let l = half_ms_a_tile();
    // Three quarters of a 2560×1440 monitor is 42.2 of these tiles.
    let tiles: Vec<Rect<_>> = (0..84).map(|k| Rect::at(k * 224, 0, 256, 256)).collect();
    assert_eq!(
        chunk(&l, Duration::from_secs(1), false, &tiles, (2560, 1440)),
        42
    );
}

/// The fake monitor's tiles, nearest (0, 0) first, as the hotkey reads
/// them.
fn nearest_first() -> Vec<Rect<space::Image>> {
    let (scale, now) = (Scale::new(1.0), Timestamp::now());
    let mut cache = TileCache::new(&monitor(1), scale, params().cache, now).unwrap();
    cache.frame(Timestamp::now(), &[IMAGE]);
    cache
        .on_demand(Point::new(0, 0))
        .into_iter()
        .map(|id| cache.area_px(id))
        .collect()
}

#[test]
fn the_hotkey_reads_the_nearest_tiles_that_fit_and_leaves_the_rest_dirty() {
    // Reads take 20 ms a tile, and are taken to: in half of 100 ms, less
    // the margin, the first read fits 2 tiles.
    let params = Params {
        costs: Costs {
            fixed: Duration::ZERO,
            per_tile: Duration::from_millis(20),
            tile: Duration::ZERO,
        },
        ..params()
    };
    let rig = Rig::with(&[1], false, MockA11y::new(), params);
    *lock(&rig.log.per_area) = Duration::from_millis(20);
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    let deadline = Timestamp::now().saturating_add(Duration::from_millis(100));
    let r = rig.hotkey_until(deadline).refresh.unwrap();

    // Whatever the machine: the first read's size, and nearest first.
    let reads = lock(&rig.log.areas).clone();
    assert!(reads.first().is_none_or(|a| a.len() <= 2), "{reads:?}");
    let asked = reads.concat();
    assert_eq!(asked, nearest_first()[..asked.len()]);
    assert!(asked.len() < 24, "{reads:?}");
    let asked = u32::try_from(asked.len()).unwrap();
    assert!(r.read + r.reading <= asked, "{r:?}");
    assert!(r.reads <= u32::try_from(reads.len()).unwrap(), "{r:?}");
    assert_eq!((r.wanted, r.late), (24, 24 - r.hashed), "{r:?}");

    // What wasn't read stays dirty, and what was hashed in time is clean.
    // (A tile hashed just as the engine took the results is clean but
    // counted late.) The next hotkey, with time, does the rest.
    *lock(&rig.log.per_area) = Duration::ZERO;
    let next = rig.hotkey().refresh.unwrap();
    assert!(
        (24 - asked..=24 - r.hashed).contains(&next.wanted),
        "{r:?} {next:?}"
    );
    assert_eq!((next.read, next.late), (next.wanted, 0), "{next:?}");
}

/// A window as large as a monitor at 100%.
const SCREEN: Rect = Rect::new(0, 0, W, H);

fn window(id: i64, frame: Rect) -> StackedWindow {
    StackedWindow { id, frame }
}

fn stack(windows: &[StackedWindow]) -> WindowStack {
    WindowStack::new(windows.to_vec())
}

/// Monitors with window 1 over each, whose tiles have all been read from
/// it, and the frames so far. The loop is off, so only hotkeys read.
fn read_from_window_1(ids: &[u32]) -> (Rig, u64) {
    read_from_window_1_with(ids, params())
}

fn read_from_window_1_with(ids: &[u32], params: Params) -> (Rig, u64) {
    let a11y = MockA11y::new();
    for &id in ids {
        a11y.set_windows(MonitorId(id), stack(&[window(1, SCREEN)]));
    }
    let rig = Rig::with(ids, true, a11y, params);
    for &id in ids {
        rig.first_image(id);
    }
    assert!(until(|| rig.searches() == 24 * ids.len()));
    calm();
    rig.vision.apply(&PowerPlan {
        background: false,
        hotkey: true,
        capture: Vec::new(),
    });
    let mut frames = 0;
    rig.frames(&mut frames, ids.len() as u64);
    (rig, frames)
}

#[test]
fn a_window_switch_with_tiles_late_shows_no_old_boxes() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    // Another window covers the monitor, and the hotkey reads nothing.
    let a11y = rig.a11y.clone();
    a11y.set_windows(MonitorId(1), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 24);
    assert_eq!((got.boxes.len(), got.dropped.len()), (0, 24));

    // With time, the hotkey reads the new window, and gives what it finds.
    let got = rig.hotkey();
    assert_eq!(got.refresh.unwrap().late, 0);
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
}

#[test]
fn a_change_in_the_same_window_keeps_its_boxes_where_tiles_are_late() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    rig.change(1, CARET, 0);
    rig.change(1, FAR, 0);
    rig.frames(&mut frames, 3);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 2);
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
}

#[test]
fn the_hotkey_twice_in_a_row_keeps_every_box() {
    // Long, so that however slow the machine, each frame below may still
    // show our hints.
    let params = Params {
        hide_margin: Duration::from_secs(60),
        hide_timeout: Duration::from_secs(60),
        ..params()
    };
    let (mut rig, mut frames) = read_from_window_1_with(&[1], params);
    let h = rig.vision.handle();
    for k in 0..3 {
        // Our hints come and go, each a frame of the whole monitor. The
        // image may still show them, so nothing is read.
        h.hints_shown();
        rig.change(1, IMAGE, 100 + k);
        h.hints_hidden(Timestamp::now());
        rig.frames(&mut frames, 2 + u64::from(k));
        let got = rig.hotkey();
        let r = got.refresh.unwrap();
        assert_eq!((r.wanted, r.why.ours, r.late), (24, 24, 24), "{r:?}");
        assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
    }
}

#[test]
fn the_monitor_not_read_at_the_hotkey_drops_old_boxes_too() {
    let (mut rig, mut frames) = read_from_window_1(&[1, 2]);
    rig.a11y
        .set_windows(MonitorId(2), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    rig.change(2, IMAGE, 90);
    rig.change(1, CARET, 90);
    rig.frames(&mut frames, 4);
    // Monitor 1 is read; 2 gives what it has.
    let got = rig.hotkey();
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
    let other = rig.unrefreshed(2);
    assert_eq!(other.refresh, None);
    assert_eq!((other.boxes.len(), other.dropped.len()), (0, 24));
}

#[test]
fn a_window_over_part_of_a_tile_drops_only_the_boxes_under_it() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    // A menu over the first tile's middle and the next one's left edge,
    // where each box is at (1, 1, 8, 8): the second's is under it, and the
    // first's isn't.
    let menu = Rect::new(100, 0, 200, 150);
    rig.a11y
        .set_windows(MonitorId(1), stack(&[window(2, menu), window(1, SCREEN)]));
    rig.change(1, Rect::at(100, 0, 200, 150), 90);
    rig.frames(&mut frames, 2);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 2);
    assert_eq!((got.boxes.len(), got.dropped.len()), (23, 1));
    assert_eq!(got.dropped[0].bounds, Rect::new(225, 1, 8, 8));
}

#[test]
fn a_window_that_moved_drops_what_was_found_where_it_was() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    let moved = Rect::new(60, 0, W, H);
    rig.a11y
        .set_windows(MonitorId(1), stack(&[window(1, moved)]));
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!((got.boxes.len(), got.dropped.len()), (0, 24));
}

#[test]
fn a_tile_that_didnt_change_keeps_its_boxes_whatever_window_is_listed() {
    let (rig, _) = read_from_window_1(&[1]);
    // Such as the taskbar's preview: over the whole monitor, and clear but
    // for the preview itself.
    rig.a11y
        .set_windows(MonitorId(1), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().wanted, 0);
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
}

#[test]
fn what_the_hotkey_just_read_is_kept_though_the_tile_changed_again() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    let a11y = rig.a11y.clone();
    // A hotkey on the first window, which the next one's reads aren't from.
    assert_eq!(rig.hotkey().refresh.unwrap().wanted, 0);
    a11y.set_windows(MonitorId(1), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    assert_eq!(rig.hotkey().refresh.unwrap().searched, 24);
    // As in an animation: the next frame comes before the next hotkey.
    rig.change(1, IMAGE, 91);
    rig.frames(&mut frames, 3);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 24);
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
    // Back to the first window: what was read from the second goes.
    a11y.set_windows(MonitorId(1), stack(&[window(1, SCREEN)]));
    rig.change(1, IMAGE, 92);
    rig.frames(&mut frames, 4);
    assert!(until(|| {
        let got = rig.hotkey_until(Timestamp::now());
        (got.boxes.len(), got.dropped.len()) == (0, 24)
    }));
}

#[test]
fn what_the_hotkey_reads_is_of_the_windows_at_that_hotkey() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    // Another window opens while the hotkey's tiles are read and searched.
    let a11y = rig.a11y.clone();
    let now = rig.windows(1);
    a11y.set_windows(MonitorId(1), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    let got = rig.hotkey_with(now);
    assert_eq!(got.refresh.unwrap().searched, 24);
    calm();
    // Its first frame, and a hotkey that reads nothing.
    rig.change(1, IMAGE, 91);
    rig.frames(&mut frames, 3);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 24);
    assert_eq!((got.boxes.len(), got.dropped.len()), (0, 24));
}

#[test]
fn the_background_lists_the_windows_for_each_monitor_it_reads() {
    let a11y = MockA11y::new();
    for id in [1, 2] {
        a11y.set_windows(MonitorId(id), stack(&[window(1, SCREEN)]));
    }
    let mut rig = Rig::new(&[1, 2], false, a11y);
    rig.first_image(1);
    rig.first_image(2);
    let mut frames = 0;
    rig.frames(&mut frames, 2);
    calm();
    // Both monitors are due, so one pass reads both. Another window opens on
    // the second while it is at the first.
    let held = rig.log.hold();
    let plan = |background| PowerPlan {
        background,
        hotkey: true,
        capture: Vec::new(),
    };
    rig.vision.apply(&plan(true));
    assert!(until(|| lock(&rig.log.areas).len() == 1));
    rig.a11y
        .set_windows(MonitorId(2), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    drop(held);
    assert!(until(|| rig.searches() == 48));
    assert_eq!(lock(&rig.log.areas).len(), 2);
    rig.vision.apply(&plan(false));

    // So the second's boxes are the new window's, and stay when it changes.
    rig.change(2, IMAGE, 90);
    rig.frames(&mut frames, 3);
    let got = rig.unrefreshed(2);
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
}

#[test]
fn what_was_just_read_isnt_judged_by_the_windows_before_it() {
    let (mut rig, mut frames) = read_from_window_1(&[1]);
    let a11y = rig.a11y.clone();
    a11y.set_windows(MonitorId(1), stack(&[window(2, SCREEN), window(1, SCREEN)]));
    // A hotkey that accessibility had no windows for: what it read from isn't
    // known.
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    assert_eq!(rig.hotkey_with(None).refresh.unwrap().searched, 24);
    // The windows at a later hotkey, on another monitor, don't tell.
    rig.unrefreshed(1);
    a11y.set_windows(MonitorId(1), stack(&[window(1, SCREEN)]));
    rig.change(1, IMAGE, 91);
    rig.frames(&mut frames, 3);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 24);
    assert_eq!((got.boxes.len(), got.dropped.len()), (24, 0));
}

#[test]
fn a_tile_the_hotkey_read_too_late_is_of_its_windows_too() {
    let cache = TileCache::new(&monitor(1), Scale::new(1.0), params().cache, Timestamp(0)).unwrap();
    let mut s = MonitorState {
        read_from: vec![None; cache.len()],
        press: Press::default(),
        hold: Hold::Free,
        ended: false,
        cache,
    };
    let ids: Vec<TileId> = s.cache.ids().collect();
    let read = |at_hotkey| Read {
        at: Timestamp(1),
        image: Timestamp(1),
        at_hotkey,
    };
    let [before, at, after] = [1, 2, 3].map(|id| Arc::new(stack(&[window(id, SCREEN)])));
    s.read_from(ids[0], read(false), Some(&before));
    s.read_from(ids[1], read(true), None);
    s.at_hotkey(&at);
    // The engine has its results, and the worker is at one more.
    s.read_from(ids[2], read(true), None);
    s.read_from(ids[3], read(false), Some(&after));
    let want = [Some(before), Some(at.clone()), Some(at), Some(after), None];
    assert_eq!(s.read_from[..5], want);
}

#[test]
fn the_windows_are_listed_once_for_each_monitor_a_pass_reads_and_never_at_the_hotkey() {
    let a11y = MockA11y::new();
    let mut rig = Rig::new(&[1, 2], true, a11y);
    rig.first_image(1);
    rig.first_image(2);
    assert!(until(|| rig.searches() == 48));
    calm();
    // Also the reads that failed: a monitor may be read before its first
    // image came.
    let reads = lock(&rig.log.areas).len();
    assert_eq!(rig.a11y.window_asks(), reads);
    // A still screen asks for nothing.
    calm();
    assert_eq!(rig.a11y.window_asks(), reads);

    rig.vision.apply(&PowerPlan {
        background: false,
        hotkey: true,
        capture: Vec::new(),
    });
    let mut frames = 0;
    rig.change(1, CARET, 0);
    rig.frames(&mut frames, 3);
    assert_eq!(rig.hotkey().refresh.unwrap().hashed, 1);
    calm();
    assert_eq!(rig.a11y.window_asks(), reads);
}

/// The tile that [`FAR`] is in, as a Mac's images have it.
const FAR_TILE: Rect<space::Image> = Rect::at(1024, 544, 256, 256);

#[test]
fn at_points_tiles_are_read_from_the_image_and_boxes_are_in_the_monitors_pixels() {
    let mut rig = Rig::at_points(MockA11y::new());
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    let got = rig.hotkey();
    let r = got.refresh.unwrap();
    assert_eq!(
        (r.wanted, r.read, r.searched, r.late),
        (24, 24, 24, 0),
        "{r:?}"
    );
    // The same tiles as of a monitor as large as the image, and in as many
    // reads: past 11 tiles, a read would copy the whole image.
    let reads = lock(&rig.log.areas).clone();
    assert_eq!(reads.concat(), nearest_first());
    let sizes: Vec<usize> = reads.iter().map(Vec::len).collect();
    assert_eq!(sizes, [11, 11, 2]);
    // Nothing was downscaled.
    assert_eq!(*lock(&rig.detector.scale), Some(Scale::new(1.0)));

    // Logical (1, 1, 8, 8) in the first tile and in the last, at 200%.
    assert_eq!(got.boxes.len(), 24);
    for (bounds, click_point) in [
        (Rect::new(2, 2, 16, 16), Point::new(10, 10)),
        (Rect::new(2050, 1090, 16, 16), Point::new(2058, 1098)),
    ] {
        let want = VisionBox {
            bounds,
            click_point,
            confidence: 0.5,
        };
        assert!(got.boxes.contains(&want), "{want:?} in {:?}", got.boxes);
    }

    // A frame's dirty rects are in the image's pixels too.
    rig.change(1, FAR, 0);
    rig.frames(&mut frames, 2);
    let r = rig.hotkey().refresh.unwrap();
    assert_eq!((r.wanted, r.searched, r.late), (1, 1, 0), "{r:?}");
    assert_eq!(lock(&rig.log.areas).last().unwrap(), &[FAR_TILE]);
}

#[test]
fn at_points_the_cursor_is_in_the_monitors_pixels() {
    let mut rig = Rig::at_points(MockA11y::new());
    let mut frames = 0;
    rig.first_image(1);
    // Logical (600, 360), and the monitor's centre when the cursor isn't
    // known, (640, 400): in this tile alone.
    let nearest = Rect::at(448, 224, 256, 256);
    for (k, cursor) in [Some(Point::new(1200, 720)), None].into_iter().enumerate() {
        rig.frames(&mut frames, 1 + k as u64);
        lock(&rig.log.areas).clear();
        let deadline = Timestamp::now().saturating_add(Duration::from_secs(30));
        let r = rig.hotkey_at(cursor, deadline).refresh.unwrap();
        assert_eq!((r.wanted, r.late), (24, 0), "{r:?}");
        assert_eq!(lock(&rig.log.areas)[0][0], nearest, "{cursor:?}");
        rig.change(1, IMAGE, 90);
    }
}

#[test]
fn at_points_gaps_are_in_the_monitors_pixels() {
    let a11y = MockA11y::new();
    // `FAR`, in the monitor's pixels.
    a11y.set_gaps(MonitorId(1), vec![Rect::new(2400, 1440, 20, 20)]);
    let mut rig = Rig::at_points(a11y);
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    // With the loop off, gaps are asked after a hotkey.
    assert_eq!(rig.hotkey().refresh.unwrap().wanted, 24);
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    assert!(until(|| rig.on_demand(1).len() == 1));
    assert_eq!(rig.hotkey().refresh.unwrap().wanted, 1);
    assert_eq!(lock(&rig.log.areas).last().unwrap(), &[FAR_TILE]);

    // Without any, the whole monitor is watched again, once they may be
    // asked again.
    rig.a11y.clear_gaps(MonitorId(1));
    thread::sleep(params().gaps_every * 2);
    rig.hotkey();
    rig.change(1, IMAGE, 100);
    rig.frames(&mut frames, 3);
    assert!(until(|| rig.on_demand(1).len() == 24));
}

#[test]
fn at_points_a_copy_of_the_whole_image_or_an_opening_says_nothing_of_what_tiles_cost() {
    let rig = Rig::at_points(MockA11y::new());
    let start = Learned::new(Costs::default());
    // A worker of its own, told what its reads took.
    let mut worker = Worker {
        shared: rig.vision.shared.clone(),
        a11y: rig.a11y,
        detector: Box::new(Counting::default()),
        readers: Vec::new(),
        learned: vec![start],
        failed_until: vec![None],
        last_error: String::new(),
        gaps: vec![None],
        last_gaps: None,
        last_pass: None,
        buf: PixelBuffer::default(),
        px: Vec::new(),
        found: Vec::new(),
    };
    let areas = nearest_first();
    let mut learns = |n: usize, opened_first: bool| {
        worker.learned[0] = start;
        worker.buf.clear();
        if opened_first {
            worker.buf.set_opened_first();
        }
        for a in &areas[..n] {
            worker.buf.push(*a);
        }
        worker.timed(0, &areas[..n], ms(5.0));
        worker.learned[0] != start
    };
    // From 12 tiles on, three quarters of the image, a read copies all of it.
    assert!(learns(11, false));
    assert!(!learns(12, false));
    // Nor does a read that made a device first.
    assert!(!learns(11, true));
}

#[test]
fn at_points_windows_are_in_the_monitors_pixels() {
    let a11y = MockA11y::new();
    let all = Rect::new(0, 0, 2 * W, 2 * H);
    a11y.set_windows(MonitorId(1), stack(&[window(1, all)]));
    let mut rig = Rig::at_points(a11y);
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    assert_eq!(rig.hotkey().boxes.len(), 24);

    // A menu over logical (200, 0, 200, 150): the right end of the first
    // tile, and the left of the next, whose box is at logical (225, 1, 8,
    // 8) and clicked at (229, 5).
    let menu = Rect::new(400, 0, 400, 300);
    rig.a11y
        .set_windows(MonitorId(1), stack(&[window(2, menu), window(1, all)]));
    rig.change(1, Rect::at(200, 0, 200, 150), 90);
    rig.frames(&mut frames, 2);
    let got = rig.hotkey_until(Timestamp::now());
    assert_eq!(got.refresh.unwrap().late, 2);
    assert_eq!((got.boxes.len(), got.dropped.len()), (23, 1));
    assert_eq!(got.dropped[0].bounds, Rect::new(450, 2, 16, 16));
}

/// Monitor 1 with every tile to read, with the loop off, and reads that take
/// 20 ms a tile: the hotkey's first, of 11 tiles, takes 220 ms.
fn slow_reads() -> Rig {
    let rig = Rig::new(&[1], false, MockA11y::new());
    *lock(&rig.log.per_area) = Duration::from_millis(20);
    rig.first_image(1);
    let mut frames = 0;
    rig.frames(&mut frames, 1);
    rig
}

/// The hotkey on monitor 1, whose answer nobody has taken yet.
fn ask(h: &VisionHandle, within: Duration) {
    let at = Timestamp::now();
    let deadline = at.saturating_add(within);
    h.refresh(MonitorId(1), Some(Point::new(0, 0)), at, deadline);
}

const LONG: Duration = Duration::from_secs(30);

#[test]
fn the_worker_is_raised_for_the_hotkey_and_not_for_the_background() {
    let mut rig = Rig::new(&[1], true, MockA11y::new());
    let raises = rig.detector.raises.clone();
    rig.first_image(1);
    assert!(rig.all_found(1));
    assert_eq!(raises.counts(), (0, 0));
    rig.vision.apply(&PowerPlan {
        background: false,
        hotkey: true,
        capture: Vec::new(),
    });

    let mut frames = 0;
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    lock(&rig.detector.raised).clear();
    assert_eq!(rig.hotkey().refresh.unwrap().searched, 24);
    assert_eq!(*lock(&rig.detector.raised), [true; 24]);
    assert_eq!(raises.counts(), (1, 1));
    // With nothing to read, too: the engine waits for the worker to say so.
    assert_eq!(rig.hotkey().refresh.unwrap().wanted, 0);
    assert_eq!(raises.counts(), (2, 2));
}

#[test]
fn an_answer_taken_at_its_deadline_ends_the_raise() {
    let rig = slow_reads();
    let raises = rig.detector.raises.clone();
    // Before the worker got to it, most likely.
    rig.hotkey_until(Timestamp::now());
    assert_eq!(raises.counts(), (1, 1));
    // In the middle of a read.
    let h = rig.vision.handle();
    lock(&rig.log.areas).clear();
    ask(&h, Duration::from_millis(60));
    assert_eq!(raises.counts().0, 2);
    assert!(h.snapshot(MonitorId(1), None).refresh.is_some());
    assert_eq!(raises.counts(), (2, 2));
}

#[test]
fn an_answer_nobody_takes_ends_the_raise() {
    let rig = slow_reads();
    let raises = rig.detector.raises.clone();
    ask(&rig.vision.handle(), LONG);
    assert_eq!(raises.counts().0, 1);
    assert!(until(|| raises.counts() == (1, 1)));
    assert_eq!(rig.searches(), 24);
}

#[test]
fn a_newer_hotkey_keeps_the_worker_raised_until_its_own_answer() {
    let rig = slow_reads();
    *lock(&rig.log.per_area) = Duration::ZERO;
    let raises = rig.detector.raises.clone();
    let h = rig.vision.handle();
    let held = rig.log.hold();
    ask(&h, LONG);
    assert!(until(|| !lock(&rig.log.areas).is_empty()));
    // The worker is at the first one's read, and gives up on it after that.
    ask(&h, LONG);
    // Never lowered in between.
    assert_eq!(lock(&raises.0)[..], [true, true, false]);
    drop(held);
    let r = h.snapshot(MonitorId(1), None).refresh.unwrap();
    assert_eq!(r.late, 0, "{r:?}");
    assert_eq!(*lock(&rig.detector.raised), [true; 24]);
    assert_eq!(raises.counts(), (2, 2));
}

#[test]
fn vision_going_off_during_a_hotkey_ends_the_raise() {
    let rig = slow_reads();
    let raises = rig.detector.raises.clone();
    let h = rig.vision.handle();
    let off = PowerPlan {
        background: false,
        hotkey: false,
        capture: vec![(MonitorId(1), Capture::Parked)],
    };
    ask(&h, LONG);
    rig.vision.apply(&off);
    // The engine isn't given an answer then, so it doesn't take it.
    assert_eq!(h.snapshot(MonitorId(1), None), VisionSnapshot::default());
    assert!(until(|| raises.counts() == (1, 1)));
    // Off, a hotkey raises nothing.
    ask(&h, LONG);
    assert_eq!(raises.counts(), (1, 1));
}

#[test]
fn no_raise_outlives_the_worker() {
    let rig = slow_reads();
    let raises = rig.detector.raises.clone();
    let h = rig.vision.handle();
    let held = rig.log.hold();
    ask(&h, LONG);
    assert!(until(|| !lock(&rig.log.areas).is_empty()));
    assert!(raises.lasts());
    // The worker is in the middle of a read, and is still there when the
    // raise ends: what it searches after that isn't raised.
    let raised = rig.detector.raised.clone();
    let let_go = thread::spawn({
        let raises = raises.clone();
        move || {
            let ended = until(|| !raises.lasts());
            drop(held);
            ended
        }
    });
    drop(rig.vision);
    assert!(let_go.join().unwrap(), "raised until the worker was gone");
    assert_eq!(raises.counts(), (1, 1));
    assert!(!lock(&raised).contains(&true));
    // The engine may still hold the handle. The thread is gone.
    ask(&h, Duration::ZERO);
    h.snapshot(MonitorId(1), None);
    assert_eq!(raises.counts(), (1, 1));
}

#[test]
fn after_the_worker_panicked_the_hotkey_gets_what_was_found_before_without_a_wait() {
    let mut rig = Rig::new(&[1], false, MockA11y::new());
    let raises = rig.detector.raises.clone();
    let h = rig.vision.handle();
    let mut frames = 0;
    rig.first_image(1);
    rig.frames(&mut frames, 1);
    let before = rig.hotkey();
    assert_eq!(before.boxes.len(), 24);
    assert!(!rig.vision.thread_panicked());

    // In the middle of the hotkey's answer, then before the next one. Either
    // would wait for `LONG`.
    rig.detector.panics.store(true, Ordering::Relaxed);
    rig.change(1, IMAGE, 90);
    rig.frames(&mut frames, 2);
    let start = Instant::now();
    for _ in 0..2 {
        ask(&h, LONG);
        let after = h.snapshot(MonitorId(1), None);
        assert_eq!(after.boxes, before.boxes);
        let r = after.refresh.unwrap();
        assert_eq!((r.wanted, r.late), (24, 24), "{r:?}");
        assert!(until(|| rig.vision.thread_panicked()));
    }
    assert!(
        start.elapsed() < LONG / 2,
        "waited for a worker that's gone"
    );
    // The second didn't raise it.
    assert_eq!(raises.counts(), (2, 2));
}

#[test]
fn a_capture_thread_that_panicked_is_told_and_the_hotkey_still_answers() {
    let rig = Rig::new(&[1, 2], false, MockA11y::new());
    let mut frames = 0;
    rig.first_image(1);
    rig.first_image(2);
    rig.frames(&mut frames, 2);
    let before = rig.hotkey();
    assert_eq!(before.boxes.len(), 24);
    assert!(!rig.vision.thread_panicked());

    rig.feeds[&MonitorId(1)].send(Feed::Panic).unwrap();
    assert!(until(|| rig.vision.thread_panicked()));
    assert_eq!(rig.hotkey().boxes, before.boxes);
}

#[test]
fn a_monitor_that_cannot_be_captured_leaves_the_others_their_vision() {
    let options = || Options {
        params: params(),
        ..Options::default()
    };
    let monitors = || vec![monitor(1), monitor(2)];
    let mut rig = Rig::start_without(&[1], monitors(), MockA11y::default(), options()).unwrap();
    let two = MonitorId(2);
    assert_eq!(rig.vision.monitors().collect::<Vec<_>>(), [two]);
    assert_eq!(rig.vision.capture(), [(two, Capture::Open)]);
    assert_eq!(rig.vision.missing(), [MonitorId(1)]);
    rig.first_image(2);
    assert!(rig.all_found(2));

    // The hotkey there has nothing to wait for.
    let shot = rig.hotkey();
    assert!(shot.boxes.is_empty());
    let refresh = shot.refresh.unwrap();
    assert_eq!(refresh.read, 0);
    assert!(refresh.wanted > 0);
    assert_eq!(refresh.why.blind, refresh.wanted, "not a slow background");
    assert_eq!(
        rig.vision.take_stats().read_errors,
        1,
        "of the hotkey alone"
    );

    // It can be captured after all, with everything else going on.
    let again = |rig: &Rig| Opened::open(&rig.capture, MonitorId(1), |_| None);
    assert!(again(&rig).is_err());
    rig.can_capture(1);
    let opened = again(&rig).unwrap();
    rig.vision.add(opened, Capture::Closed).unwrap();
    assert!(rig.vision.missing().is_empty());
    let capture = |c| [(MonitorId(1), c), (two, Capture::Open)];
    assert_eq!(rig.vision.capture(), capture(Capture::Closed));
    rig.vision.apply(&PowerPlan {
        capture: capture(Capture::Open).to_vec(),
        background: true,
        hotkey: true,
    });
    rig.first_image(1);
    assert!(rig.all_found(1) && rig.all_found(2));

    assert!(matches!(
        Rig::start_without(&[1, 2], monitors(), MockA11y::default(), options()),
        Err(VisionError::Capture(CaptureError::UnknownMonitor(_)))
    ));
}

#[test]
fn a_capture_thread_that_cannot_start_leaves_the_others_their_vision() {
    let options = || Options {
        params: params(),
        ..Options::default()
    };
    let monitors = || vec![monitor(1), monitor(2)];
    let no_thread = || std::io::Error::other("no thread");
    let mut but_1 = |stream: Box<dyn MonitorStream>, sink: Sink| match stream.monitor() {
        MonitorId(1) => Err(no_thread()),
        _ => capture_thread(stream, sink),
    };
    let (a11y, spawn) = (MockA11y::default(), &mut but_1);
    let mut rig = Rig::start_with(&[], monitors(), a11y, options(), spawn).unwrap();
    assert_eq!(rig.vision.missing(), [MonitorId(1)]);
    let one = &rig.vision.shared.monitors[0];
    assert!(one.state().ended, "nothing to read before its first image");
    rig.first_image(2);
    assert!(rig.all_found(2));
    let refresh = rig.hotkey().refresh.unwrap();
    assert!(refresh.wanted > 0);
    assert_eq!(refresh.why.blind, refresh.wanted, "not a slow background");

    rig.can_capture(1);
    let opened = Opened::open(&rig.capture, MonitorId(1), |_| None).unwrap();
    rig.vision.add(opened, Capture::Open).unwrap();
    assert!(rig.vision.missing().is_empty());
    rig.first_image(1);
    assert!(rig.all_found(1));

    let (a11y, mut none) = (MockA11y::default(), |_, _: Sink| Err(no_thread()));
    assert!(Rig::start_with(&[], monitors(), a11y, options(), &mut none).is_err());
}

#[test]
fn a_reader_whose_capture_thread_cannot_start_is_swapped_for_the_next() {
    let options = Options {
        params: params(),
        ..Options::default()
    };
    let monitors = vec![monitor(1), monitor(2)];
    let mut rig = Rig::start_without(&[1], monitors, MockA11y::default(), options).unwrap();
    rig.can_capture(1);
    let opened = Opened::open(&rig.capture, MonitorId(1), |_| None).unwrap();
    // A hotkey just then has the worker take it before the thread fails.
    let shared = rig.vision.shared.clone();
    let mut hotkey_then_fail = |_, _: Sink| {
        let at = Timestamp::now();
        let deadline = at.saturating_add(Duration::from_secs(30));
        shared.refresh(MonitorId(1), Some(Point::new(0, 0)), at, deadline);
        shared.snapshot(MonitorId(1), None);
        assert!(lock(&shared.monitors[0].reader).is_none(), "taken");
        Err(std::io::Error::other("no thread"))
    };
    let added = rig
        .vision
        .add_with(opened, Capture::Open, &mut hotkey_then_fail);
    assert!(added.is_err());
    assert_eq!(rig.vision.missing(), [MonitorId(1)]);

    rig.can_capture(1);
    let opened = Opened::open(&rig.capture, MonitorId(1), |_| None).unwrap();
    rig.vision.add(opened, Capture::Open).unwrap();
    rig.first_image(1);
    assert!(rig.all_found(1));
}
