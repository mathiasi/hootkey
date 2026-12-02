// SPDX-License-Identifier: GPL-3.0-or-later
//! The loop against a capture whose frames come when a test sends them,
//! and a detector that counts its searches. Times are real, so the waits
//! below are generous.

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, Sender, channel};

use hootkey_a11y::mock::MockA11y;
use hootkey_core::GlobalPoint;
use hootkey_vision::{DetectError, DetectionKind};

use super::*;
use crate::power::PowerPlan;

const W: u32 = 1280;
const H: u32 = 800;
/// In the first tile alone (0..224 px from the top left).
const CARET: Rect = Rect::new(10, 10, 3, 29);
/// In the bottom right tile alone.
const FAR: Rect = Rect::new(1200, 720, 10, 10);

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
    }
}

/// One frame: what changed, and the screen after it if it changed.
struct Feed {
    dirty: Vec<Rect>,
    image: Option<Vec<u8>>,
}

type Image = Arc<Mutex<Option<(Vec<u8>, Timestamp)>>>;

struct FakeCapture {
    monitors: Vec<Monitor>,
    feeds: Mutex<HashMap<MonitorId, Receiver<Feed>>>,
    images: HashMap<MonitorId, Image>,
    reads: Arc<AtomicUsize>,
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
        }))
    }
}

struct FakeStream {
    monitor: MonitorId,
    rx: Receiver<Feed>,
    image: Image,
    switch: Switch,
    dirty: Vec<Rect>,
    reads: Arc<AtomicUsize>,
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
        if let Some(image) = feed.image {
            *lock(&self.image) = Some((image, at));
        }
        self.dirty = feed.dirty;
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
        }))
    }

    fn switch(&self) -> Switch {
        self.switch.clone()
    }
}

struct FakeReader {
    image: Image,
    reads: Arc<AtomicUsize>,
}

impl PixelReader for FakeReader {
    fn read(&mut self, areas: &[Rect], out: &mut PixelBuffer) -> Result<Timestamp, CaptureError> {
        out.clear();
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

/// Finds one element per tile, and counts its searches.
struct Counting(Arc<AtomicUsize>);

impl Detector for Counting {
    fn name(&self) -> &'static str {
        "counting"
    }

    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        _scale: f32,
        out: &mut Vec<Detection>,
    ) -> Result<(), DetectError> {
        tile.check()?;
        self.0.fetch_add(1, Ordering::Relaxed);
        let bounds = Rect::new(1, 1, 8, 8);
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
    feeds: HashMap<MonitorId, Sender<Feed>>,
    screens: HashMap<MonitorId, Vec<u8>>,
    reads: Arc<AtomicUsize>,
    searches: Arc<AtomicUsize>,
    a11y: Arc<MockA11y>,
}

impl Rig {
    fn new(ids: &[u32], background: bool, a11y: MockA11y) -> Self {
        let monitors: Vec<Monitor> = ids.iter().map(|&id| monitor(id)).collect();
        let (mut feeds, mut rxs, mut images) = (HashMap::new(), HashMap::new(), HashMap::new());
        for m in &monitors {
            let (tx, rx) = channel();
            feeds.insert(m.id, tx);
            rxs.insert(m.id, rx);
            images.insert(m.id, Image::default());
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let capture = FakeCapture {
            monitors: monitors.clone(),
            feeds: Mutex::new(rxs),
            images,
            reads: reads.clone(),
        };
        let searches = Arc::new(AtomicUsize::new(0));
        let a11y = Arc::new(a11y);
        let options = Options {
            params: params(),
            background,
            on_worker_start: None,
        };
        let vision = Vision::start(
            &capture,
            &monitors,
            a11y.clone(),
            Box::new(Counting(searches.clone())),
            options,
            |_| None,
        )
        .unwrap();
        let screens = monitors
            .iter()
            .map(|m| (m.id, vec![200u8; (W * H * 4) as usize]))
            .collect();
        Self {
            vision,
            feeds,
            screens,
            reads,
            searches,
            a11y,
        }
    }

    /// The first image, all dirty, as capture sends it when it opens.
    fn first_image(&self, id: u32) {
        let id = MonitorId(id);
        self.feeds[&id]
            .send(Feed {
                dirty: vec![Rect::new(0, 0, W, H)],
                image: Some(self.screens[&id].clone()),
            })
            .unwrap();
    }

    /// Paints `r` in a new grey, and sends the frame.
    fn change(&mut self, id: u32, r: Rect, grey: u8) {
        let id = MonitorId(id);
        let screen = self.screens.get_mut(&id).unwrap();
        for y in r.y..r.y + r.h as i32 {
            for x in r.x..r.x + r.w as i32 {
                let i = (y as usize * W as usize + x as usize) * 4;
                screen[i..i + 3].fill(grey);
            }
        }
        self.feeds[&id]
            .send(Feed {
                dirty: vec![r],
                image: Some(screen.clone()),
            })
            .unwrap();
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }

    fn searches(&self) -> usize {
        self.searches.load(Ordering::Relaxed)
    }
}

/// Polls `f` for up to 5 s.
fn until(f: impl Fn() -> bool) -> bool {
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
    assert!(until(|| rig.searches() == 25));
    let s = rig.vision.take_stats();
    assert_eq!((s.reads, s.tiles_read, s.searched), (1, 1, 1), "{s:?}");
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

    // A frame after the hide ends the wait at once.
    handle.hints_shown();
    rig.change(1, FAR, 0);
    calm();
    assert_eq!(rig.searches(), 25);
    let start = Instant::now();
    handle.hints_hidden(Timestamp::now());
    thread::sleep(Duration::from_millis(15));
    rig.change(1, FAR, 50);
    assert!(until(|| rig.searches() == 26));
    assert!(start.elapsed() < params().hide_timeout + Duration::from_millis(200));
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
        capture: Vec::new(),
    });
    assert!(rig.vision.background());
    assert!(until(|| rig.searches() == 24));
}

#[test]
fn a_closed_monitor_is_left_alone_until_its_first_image() {
    let mut rig = Rig::new(&[1, 2], true, MockA11y::new());
    rig.first_image(1);
    rig.first_image(2);
    assert!(until(|| rig.searches() == 48));

    let plan = |c| PowerPlan {
        background: true,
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
    // A change in a new tile every 40 ms, each settled after 30 ms.
    let tiles = [0, 224, 448, 672, 896, 1024];
    let mut k = 0;
    while start.elapsed() < Duration::from_millis(1000) {
        let x = tiles[k % tiles.len()] + 100;
        let y = [100, 300, 500, 650][k / tiles.len() % 4];
        rig.change(1, Rect::new(x, y, 4, 4), (k % 200) as u8);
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
    // Several tiles share a read.
    assert!(s.tiles_read > s.reads, "{s:?}");
}

#[test]
fn news_is_counted_per_monitor() {
    let mut rig = Rig::new(&[1, 2], true, MockA11y::new());
    rig.first_image(1);
    rig.first_image(2);
    assert!(until(|| rig.searches() == 48));
    calm();
    let now = Timestamp::now();
    let one = rig.vision.since_news(MonitorId(1), now).unwrap();
    assert!(one >= Duration::from_millis(250), "{one:?}");
    rig.change(2, CARET, 0);
    assert!(until(|| {
        let now = Timestamp::now();
        rig.vision.since_news(MonitorId(2), now).unwrap() < Duration::from_millis(200)
    }));
    let now = Timestamp::now();
    assert!(rig.vision.since_news(MonitorId(1), now).unwrap() >= one);
    assert!(rig.vision.since_news(MonitorId(9), now).is_none());
}

#[test]
fn a_failed_read_is_tried_again_later() {
    let rig = Rig::new(&[1], true, MockA11y::new());
    // A frame without an image: the read finds none.
    rig.feeds[&MonitorId(1)]
        .send(Feed {
            dirty: vec![Rect::new(0, 0, W, H)],
            image: None,
        })
        .unwrap();
    assert!(until(|| rig.vision.take_stats().read_errors >= 1));
    calm();
    // Once per `retry_after` at most, not in a loop.
    let s = rig.vision.take_stats();
    assert!(s.read_errors <= 4, "{s:?}");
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
