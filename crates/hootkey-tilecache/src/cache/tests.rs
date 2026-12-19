// SPDX-License-Identifier: GPL-3.0-or-later

use hootkey_core::{GlobalPoint, MonitorId};
use hootkey_vision::{DetectError, DetectionKind, Detector};

use super::*;

fn monitor(w: u32, h: u32, scale: f32) -> Monitor {
    Monitor {
        id: MonitorId(1),
        name: "test".into(),
        size_px: (w, h),
        scale,
        origin: GlobalPoint::new(0.0, 0.0),
        px_per_global: 1.0,
        primary: true,
    }
}

fn ms(v: u64) -> Timestamp {
    Timestamp(v * 1_000_000)
}

/// A cache of `m`, whose images have `capture` pixels per logical one.
fn with_scale(m: &Monitor, capture: f32, params: Params) -> TileCache {
    TileCache::new(m, Scale::new(capture), params, ms(0)).unwrap()
}

/// 1280 × 800 at 100%: 6 × 4 tiles of 256 px, the first column's at x 0,
/// 224, 448, 672, 896 and 1024, the rows' at y 0, 224, 448 and 544.
fn cache() -> TileCache {
    with_scale(&monitor(1280, 800, 1.0), 1.0, Params::default())
}

/// Without the backoff for repeating tiles, for tests that read the same
/// pixels again and again.
fn no_backoff() -> Params {
    Params {
        repeat_max: Duration::from_secs(1),
        ..Params::default()
    }
}

fn id_at(c: &TileCache, x: i32, y: i32) -> TileId {
    c.ids()
        .find(|&id| (c.bounds(id).x, c.bounds(id).y) == (x, y))
        .unwrap()
}

fn read(at: u64) -> Read {
    Read {
        at: ms(at),
        image: ms(at),
        at_hotkey: false,
    }
}

fn at_hotkey(at: u64) -> Read {
    Read {
        at: ms(at),
        image: ms(at),
        at_hotkey: true,
    }
}

/// Every tile read at `at`, each with nothing in it.
fn clean(c: &mut TileCache, at: u64) {
    for id in c.ids() {
        if c.lookup(id, read(at), id.index() as u64) == Lookup::New {
            c.store(id, read(at), id.index() as u64, Vec::new());
        }
    }
}

fn det(x: i32, y: i32, w: u32, h: u32) -> Detection<space::Tile> {
    let bounds = Rect::at(x, y, w, h);
    Detection {
        bounds,
        click_point: bounds.center(),
        confidence: 0.5,
        kind: DetectionKind::Element,
    }
}

const CARET: Rect<Image> = Rect::at(10, 10, 3, 29);

#[test]
fn a_new_cache_has_every_tile_dirty_and_due() {
    let c = cache();
    assert_eq!(c.len(), 24);
    for id in c.ids() {
        assert_eq!(
            c.state(id, ms(0)),
            TileState::Dirty {
                since: ms(0),
                settled: true
            }
        );
    }
    assert_eq!(c.due(ms(0)).len(), 24);
    assert_eq!(c.next_due(), Some(ms(0)));
}

#[test]
fn tiles_read_are_clean_and_nothing_is_due() {
    let mut c = cache();
    clean(&mut c, 1000);
    assert!(c.ids().all(|id| c.state(id, ms(1000)) == TileState::Clean));
    assert!(c.due(ms(5000)).is_empty());
    assert_eq!(c.next_due(), None);
}

#[test]
fn a_dirty_rect_dirties_the_tiles_under_it_until_they_settle() {
    let mut c = cache();
    clean(&mut c, 0);
    c.frame(ms(2000), &[CARET]);
    let first = id_at(&c, 0, 0);
    assert_eq!(
        c.state(first, ms(2000)),
        TileState::Dirty {
            since: ms(2000),
            settled: false
        }
    );
    assert_eq!(
        c.ids()
            .filter(|&id| c.state(id, ms(2000)) != TileState::Clean)
            .count(),
        1
    );
    assert!(c.due(ms(2149)).is_empty());
    assert_eq!(c.due(ms(2150)), vec![first]);
    assert_eq!(c.next_due(), Some(ms(2150)));

    // In the overlap, both tiles.
    c.frame(ms(2200), &[Rect::at(230, 10, 4, 4)]);
    assert_eq!(c.due(ms(2350)).len(), 2);
}

#[test]
fn another_change_starts_the_wait_again() {
    let mut c = cache();
    clean(&mut c, 0);
    c.frame(ms(2000), &[CARET]);
    c.frame(ms(2100), &[CARET]);
    let first = id_at(&c, 0, 0);
    assert_eq!(
        c.state(first, ms(2200)),
        TileState::Dirty {
            since: ms(2000),
            settled: false
        }
    );
    assert!(c.due(ms(2249)).is_empty());
    assert_eq!(c.due(ms(2250)), vec![first]);
}

#[test]
fn a_tile_is_read_in_the_background_at_most_once_a_second() {
    let mut c = cache();
    clean(&mut c, 1000);
    c.frame(ms(1010), &[CARET]);
    // Settled at 1160, but read at 1000.
    assert!(c.due(ms(1999)).is_empty());
    assert_eq!(c.next_due(), Some(ms(2000)));
    assert_eq!(c.due(ms(2000)), vec![id_at(&c, 0, 0)]);
}

/// Frames at 60 a second from `start` for `n` frames, each dirtying
/// `every` and, on every `third`-th frame, `some`. Returns the last time.
fn frames_60(
    c: &mut TileCache,
    start: u64,
    n: u64,
    every: Rect<Image>,
    some: Option<Rect<Image>>,
) -> u64 {
    let mut t = start;
    for k in 0..n {
        t = start + k * 1000 / 60;
        let mut dirty = vec![every];
        if let Some(s) = some
            && k % 3 == 0
        {
            dirty.push(s);
        }
        c.frame(ms(t), &dirty);
    }
    t
}

#[test]
fn a_tile_that_changes_in_most_frames_is_hot_and_read_only_on_demand() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    // The 6th change can still settle...
    let t = frames_60(&mut c, 2000, 6, CARET, None);
    assert!(matches!(c.state(first, ms(t)), TileState::Dirty { .. }));
    // ...the 7th can't.
    c.frame(ms(t + 16), &[CARET]);
    assert_eq!(
        c.state(first, ms(t + 16)),
        TileState::Hot { since: ms(2000) }
    );

    let last = frames_60(&mut c, 3000, 30, CARET, None);
    // Settled, but hot: not read in the background.
    assert_eq!(
        c.state(first, ms(last + 200)),
        TileState::Hot { since: ms(2000) }
    );
    assert!(c.due(ms(last + 200)).is_empty());
    assert_eq!(c.on_demand(Point::new(0, 0)), vec![first]);
    // Still for a second: it has cooled, and is due.
    assert_eq!(c.next_due(), Some(ms(last + 1000)));
    assert_eq!(
        c.state(first, ms(last + 1000)),
        TileState::Dirty {
            since: ms(2000),
            settled: true
        }
    );
    assert_eq!(c.due(ms(last + 1000)), vec![first]);
}

#[test]
fn a_tile_that_cooled_is_not_hot_after_one_more_change() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    let last = frames_60(&mut c, 2000, 30, CARET, None);
    assert!(matches!(c.state(first, ms(last)), TileState::Hot { .. }));
    c.frame(ms(last + 1200), &[CARET]);
    assert!(matches!(
        c.state(first, ms(last + 1200)),
        TileState::Dirty { .. }
    ));
}

#[test]
fn a_blinking_caret_is_never_hot() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    for k in 0..20 {
        let t = 2000 + k * 530;
        c.frame(ms(t), &[CARET]);
        assert!(
            matches!(c.state(first, ms(t)), TileState::Dirty { .. }),
            "blink {k}"
        );
    }
}

#[test]
fn a_tile_that_changes_in_few_of_many_frames_is_not_hot() {
    // A video in one tile at 60 frames a second; another tile changes in
    // every third frame, 20 times a second.
    let mut c = cache();
    clean(&mut c, 0);
    let video = Rect::at(600, 300, 40, 40);
    let last = frames_60(&mut c, 2000, 60, video, Some(CARET));
    assert!(matches!(
        c.state(id_at(&c, 448, 224), ms(last)),
        TileState::Hot { .. }
    ));
    assert!(matches!(
        c.state(id_at(&c, 0, 0), ms(last)),
        TileState::Dirty { .. }
    ));
}

#[test]
fn pixels_seen_before_cost_no_detection() {
    // A caret, on and off: two hashes, each detected once.
    let mut c = with_scale(&monitor(1280, 800, 1.0), 1.0, no_backoff());
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    let mut detected = 0;
    for k in 0..6u64 {
        let t = 2000 + k * 1000;
        c.frame(ms(t), &[CARET]);
        let hash = 100 + k % 2;
        assert_eq!(c.due(ms(t + 150)), vec![first]);
        if c.lookup(first, read(t + 150), hash) == Lookup::New {
            detected += 1;
            c.store(first, read(t + 150), hash, vec![det(10, 10, 3, 29)]);
        }
        assert_eq!(c.state(first, ms(t + 150)), TileState::Clean);
        assert_eq!(c.hash(first), Some(hash));
    }
    assert_eq!(detected, 2);
}

#[test]
fn a_tile_keeps_its_last_four_results() {
    let mut c = cache();
    let first = id_at(&c, 0, 0);
    for hash in 1..=5 {
        assert_eq!(c.lookup(first, read(hash * 1000), hash), Lookup::New);
        c.store(
            first,
            read(hash * 1000),
            hash,
            vec![det(0, 0, 10, hash as u32)],
        );
    }
    assert_eq!(c.lookup(first, read(6000), 1), Lookup::New);
    assert_eq!(c.lookup(first, read(6000), 2), Lookup::Cached);
    assert_eq!(c.detections(first), &[det(0, 0, 10, 2)]);
    // 2 is now the newest, so 3 goes next.
    c.store(first, read(7000), 6, Vec::new());
    assert_eq!(c.lookup(first, read(8000), 2), Lookup::Cached);
    assert_eq!(c.lookup(first, read(8000), 3), Lookup::New);
}

#[test]
fn a_read_of_an_older_image_leaves_the_tile_dirty_since_what_it_missed() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    for t in [2000, 2100, 2200] {
        c.frame(ms(t), &[CARET]);
    }
    let older = Read {
        at: ms(2400),
        image: ms(2050),
        at_hotkey: false,
    };
    assert_eq!(c.lookup(first, older, 7), Lookup::New);
    c.store(first, older, 7, Vec::new());
    assert_eq!(
        c.state(first, ms(2400)),
        TileState::Dirty {
            since: ms(2100),
            settled: true
        }
    );
    let newer = Read {
        at: ms(3400),
        image: ms(2200),
        at_hotkey: false,
    };
    c.store(first, newer, 8, Vec::new());
    assert_eq!(c.state(first, ms(3400)), TileState::Clean);
}

#[test]
fn a_frame_that_comes_after_a_read_of_its_image_changes_nothing() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    let r = Read {
        at: ms(2010),
        image: ms(2000),
        at_hotkey: false,
    };
    c.store(first, r, 7, Vec::new());
    c.frame(ms(1990), &[CARET]);
    c.frame(ms(2000), &[CARET]);
    assert_eq!(c.state(first, ms(2010)), TileState::Clean);
    c.frame(ms(2001), &[CARET]);
    assert!(matches!(c.state(first, ms(2010)), TileState::Dirty { .. }));
}

#[test]
fn only_watched_tiles_are_due_or_read_on_demand() {
    let mut c = cache();
    c.watch(&[Rect::new(10, 10, 3, 29)]);
    let first = id_at(&c, 0, 0);
    assert_eq!(c.due(ms(0)), vec![first]);
    assert_eq!(c.on_demand(Point::new(1000, 700)), vec![first]);
    clean(&mut c, 0);
    c.frame(ms(2000), &[Rect::at(1200, 700, 10, 10)]);
    assert_eq!(c.next_due(), None);
    c.watch(&[Rect::new(0, 0, 1280, 800)]);
    assert_eq!(c.next_due(), Some(ms(2150)));
}

#[test]
fn on_demand_is_nearest_the_cursor_first() {
    let c = cache();
    let ids = c.on_demand(Point::new(1270, 790));
    assert_eq!(ids.len(), 24);
    assert_eq!(c.bounds(ids[0]), Rect::at(1024, 544, 256, 256));
    let d: Vec<f64> = ids
        .iter()
        .map(|&id| distance(&c.bounds(id), 1270.0, 790.0))
        .collect();
    assert!(d.windows(2).all(|w| w[0] <= w[1]));
}

#[test]
fn at_150_percent_physical_rects_map_to_logical_tiles() {
    // 1920 × 1200 at 150% is 1280 × 800 logical, the same grid.
    let mut c = with_scale(&monitor(1920, 1200, 1.5), 1.5, no_backoff());
    assert_eq!(c.len(), 24);
    clean(&mut c, 0);
    // Physical 336 is logical 224, where the second column starts.
    c.frame(ms(2000), &[Rect::at(336, 0, 1, 1)]);
    assert_eq!(c.due(ms(2150)).len(), 2);
    clean(&mut c, 3000);
    // Physical 335 is in logical 223, the first column's alone.
    c.frame(ms(4000), &[Rect::at(335, 0, 1, 1)]);
    assert_eq!(c.due(ms(4150)), vec![id_at(&c, 0, 0)]);
    assert_eq!(c.area_px(id_at(&c, 224, 0)), Rect::at(336, 0, 384, 384));
}

#[test]
fn a_tiles_area_covers_its_pixels_and_stays_on_the_monitor() {
    // The laptop panel: 2560 × 1600 at 150% is 1707 × 1067 logical, a
    // little more than the physical pixels.
    let c = with_scale(&monitor(2560, 1600, 1.5), 1.5, Params::default());
    let screen = Rect::at(0, 0, 2560, 1600);
    for id in c.ids() {
        let (b, a) = (c.bounds(id), c.area_px(id));
        assert_eq!(screen.intersection(&a), Some(a));
        assert!(f64::from(a.x) <= f64::from(b.x) * 1.5);
        assert!(f64::from(a.y) <= f64::from(b.y) * 1.5);
        let right = f64::from(b.x + b.w as i32) * 1.5;
        assert!(f64::from(a.x + a.w as i32) >= right.min(2560.0));
    }
}

/// A Mac's display: 2560 × 1600 pixels at 200%, captured at its points, so
/// its images are 1280 × 800 (D-050). The same tiles as [`cache`].
fn at_points() -> TileCache {
    with_scale(&monitor(2560, 1600, 2.0), 1.0, Params::default())
}

#[test]
fn at_points_frames_and_reads_are_in_the_images_pixels() {
    let mut c = at_points();
    assert_eq!(c.image_size(), (1280, 800));
    assert_eq!((c.scale().get(), c.capture_scale().get()), (2.0, 1.0));
    for id in c.ids() {
        assert_eq!(c.area_px(id), c.bounds(id).to_pixels(Scale::new(1.0)));
    }
    clean(&mut c, 0);
    // In the bottom right tile alone.
    let last = id_at(&c, 1024, 544);
    c.frame(ms(2000), &[Rect::at(1200, 720, 10, 10)]);
    assert_eq!(c.due(ms(2150)), vec![last]);
    clean(&mut c, 3000);
    c.frame_under_hints(ms(5000), &[Rect::at(1200, 720, 10, 10)]);
    assert_eq!(c.due(ms(6000)), vec![last]);
}

#[test]
fn at_points_a_frame_of_the_whole_image_is_one_of_the_whole_screen() {
    let mut c = at_points();
    clean(&mut c, 0);
    // Such as the first image after capture opened again: what is still
    // there isn't a repeat.
    for n in 1..=3 {
        c.frame(ms(n * 2000), &[Rect::at(0, 0, 1280, 800)]);
        clean(&mut c, n * 2000 + 500);
    }
    assert_eq!(c.repeating(), 0);
}

#[test]
fn at_points_gaps_and_the_cursor_are_in_the_monitors_pixels() {
    let mut c = at_points();
    // Logical (600, 360), in this tile alone.
    let ids = c.on_demand(Point::new(1200, 720));
    assert_eq!(c.bounds(ids[0]), Rect::at(448, 224, 256, 256));
    c.watch(&[Rect::new(1200, 720, 20, 20)]);
    assert_eq!(c.due(ms(0)), ids[..1]);
}

#[test]
fn at_points_a_tiles_pixels_are_the_images() {
    let c = at_points();
    let id = id_at(&c, 224, 224);
    let a = c.area_px(id);
    let px: Vec<u8> = (0..a.w * a.h * 4).map(|k| (k % 251) as u8).collect();
    let src = TileImage {
        bgra: &px,
        stride: a.w as usize * 4,
        width: a.w,
        height: a.h,
    };
    let mut got = Vec::new();
    c.tile_pixels(id, &src, Point::at(a.x, a.y), &mut got);
    assert_eq!(got, px);
}

#[test]
fn an_image_is_as_large_as_capture_makes_it() {
    let size = |w, h, scale, capture| {
        with_scale(&monitor(w, h, scale), capture, Params::default()).image_size()
    };
    // The monitor's own pixels are never rounded: the laptop panel is 1707 ×
    // 1067 logical, which 1.5 doesn't bring back to 2560 × 1600.
    assert_eq!(size(2560, 1600, 1.5, 1.5), (2560, 1600));
    assert_eq!(size(6016, 3384, 2.0, 1.0), (3008, 1692));
    assert_eq!(size(1920, 1080, 1.0, 1.0), (1920, 1080));
    // Scales that can't be count as 1, as a monitor's always did.
    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(size(800, 600, bad, bad), (800, 600), "{bad}");
        assert_eq!(size(800, 600, 2.0, bad), (400, 300), "{bad}");
    }
}

#[test]
fn a_tiles_pixels_from_its_area_are_those_of_the_whole_image() {
    for scale in [1.0, 1.25, 1.5] {
        let (w, h) = (1000u32, 700u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let g = ((x * 7 + y * 13) % 251) as u8;
                px.extend_from_slice(&[g, g / 2, 255 - g, 255]);
            }
        }
        let whole = TileImage {
            bgra: &px,
            stride: w as usize * 4,
            width: w,
            height: h,
        };
        let c = with_scale(&monitor(w, h, scale), scale, Params::default());
        let (mut want, mut got) = (Vec::new(), Vec::new());
        for id in c.ids() {
            pixels::downscale(&whole, Scale::new(scale), c.bounds(id), &mut want);
            let a = c.area_px(id);
            let part: Vec<u8> = (a.y..a.y + a.h as i32)
                .flat_map(|y| {
                    let row = (y as usize * w as usize + a.x as usize) * 4;
                    px[row..row + a.w as usize * 4].to_vec()
                })
                .collect();
            let part = TileImage {
                bgra: &part,
                stride: a.w as usize * 4,
                width: a.w,
                height: a.h,
            };
            c.tile_pixels(id, &part, Point::at(a.x, a.y), &mut got);
            assert_eq!(got, want, "tile {} at {scale}", id.index());
        }
    }
}

#[test]
fn a_monitors_list_is_its_tiles_results_joined_at_the_seams() {
    let mut c = cache();
    let (a, b) = (id_at(&c, 0, 0), id_at(&c, 224, 0));
    assert!(c.joined().is_empty());
    // A button from 200 to 300, cut by both tiles.
    c.store(a, read(1000), 1, vec![det(200, 40, 56, 24)]);
    c.store(b, read(1000), 2, vec![det(0, 40, 76, 24)]);
    let joined = c.joined();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].bounds, Rect::at(200, 40, 100, 24));
    // Joined again only when a result changes.
    assert!(Arc::ptr_eq(&joined, &c.joined()));
    c.lookup(a, read(2000), 1);
    assert!(Arc::ptr_eq(&joined, &c.joined()));
    c.store(a, read(3000), 3, Vec::new());
    let after = c.joined();
    assert!(!Arc::ptr_eq(&joined, &after));
    assert_eq!(after[0].bounds, Rect::at(224, 40, 76, 24));
    // Back to the first pixels: their result, without detecting.
    assert_eq!(c.lookup(a, read(4000), 1), Lookup::Cached);
    assert_eq!(c.joined().len(), 1);
}

/// Counts its calls, and finds one element per tile.
#[derive(Debug, Default)]
struct Counting {
    calls: usize,
}

impl Detector for Counting {
    fn name(&self) -> &'static str {
        "counting"
    }

    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        _scale: Scale<Image>,
        out: &mut Vec<Detection<space::Tile>>,
    ) -> Result<(), DetectError> {
        tile.check()?;
        self.calls += 1;
        out.push(det(1, 1, 8, 8));
        Ok(())
    }
}

/// A background pass as the vision worker makes one: read the due tiles,
/// hash them, and search those with new pixels.
fn pass(c: &mut TileCache, screen: &[u8], w: u32, now: u64, detector: &mut Counting) -> usize {
    let ids = c.due(ms(now));
    let r = read(now);
    let mut px = Vec::new();
    for &id in &ids {
        let a = c.area_px(id);
        let part: Vec<u8> = (a.y..a.y + a.h as i32)
            .flat_map(|y| {
                let row = (y as usize * w as usize + a.x as usize) * 4;
                screen[row..row + a.w as usize * 4].to_vec()
            })
            .collect();
        let src = TileImage {
            bgra: &part,
            stride: a.w as usize * 4,
            width: a.w,
            height: a.h,
        };
        c.tile_pixels(id, &src, Point::at(a.x, a.y), &mut px);
        let hash = pixels::hash(&px);
        if c.lookup(id, r, hash) == Lookup::New {
            let b = c.bounds(id);
            let tile = TileImage {
                bgra: &px,
                stride: b.w as usize * 4,
                width: b.w,
                height: b.h,
            };
            let mut found = Vec::new();
            detector
                .detect(&tile, c.capture_scale(), &mut found)
                .unwrap();
            c.store(id, r, hash, found);
        }
    }
    ids.len()
}

#[test]
fn a_blinking_caret_is_read_less_and_less_often_and_searched_once() {
    let (w, h) = (1280u32, 800u32);
    let mut screen = vec![200u8; (w * h * 4) as usize];
    let mut c = cache();
    let mut detector = Counting::default();
    assert_eq!(pass(&mut c, &screen, w, 0, &mut detector), 24);
    // Blank tiles all hash the same, but each tile has its own results.
    assert_eq!(detector.calls, 24);
    let mut reads = Vec::new();
    let mut on = false;
    for k in 0..60u64 {
        let t = 1000 + k * 530;
        on = !on;
        for y in CARET.y..CARET.y + CARET.h as i32 {
            for x in CARET.x..CARET.x + CARET.w as i32 {
                let i = (y as usize * w as usize + x as usize) * 4;
                screen[i..i + 3].fill(if on { 0 } else { 200 });
            }
        }
        c.frame(ms(t), &[CARET]);
        // The worker wakes when the next tile is due.
        let mut now = t;
        while let Some(due) = c.next_due() {
            let due = due.0 / 1_000_000;
            if due >= t + 530 {
                break;
            }
            now = now.max(due);
            if pass(&mut c, &screen, w, now, &mut detector) > 0 {
                reads.push(now);
            }
        }
    }
    // 60 blinks over 31.8 s. The first read after the screen's found the
    // caret on and searched it, and each read after that found pixels the
    // tile held before: on or off. So they came about 1, 2, 4, 8 and 16 s
    // apart, against a read a second without the backoff.
    assert_eq!(reads, vec![1150, 2210, 4330, 8330, 16330, 32420]);
    assert_eq!(detector.calls, 24 + 1);
    assert_eq!(c.repeating(), 1);
}

#[test]
fn a_tile_repeats_until_its_pixels_are_new() {
    let mut c = cache();
    clean(&mut c, 0);
    let caret = id_at(&c, 0, 0);
    c.frame(ms(1000), &[CARET]);
    // `clean` stored each tile's index as its hash.
    assert_eq!(c.lookup(caret, read(1200), 0), Lookup::Cached);
    assert_eq!(c.repeating(), 0);
    c.frame(ms(1300), &[CARET]);
    assert_eq!(c.lookup(caret, read(2400), 0), Lookup::Cached);
    assert_eq!(c.repeating(), 1);
    // New pixels end it.
    assert_eq!(c.lookup(caret, read(3600), 99), Lookup::New);
    c.store(caret, read(3600), 99, Vec::new());
    assert_eq!(c.repeating(), 0);
}

#[test]
fn a_read_at_the_hotkey_cleans_the_tile_but_leaves_the_background_schedule() {
    let mut c = cache();
    clean(&mut c, 0);
    let caret = id_at(&c, 0, 0);
    c.frame(ms(1000), &[CARET]);
    assert_eq!(c.lookup(caret, at_hotkey(1500), 0), Lookup::Cached);
    assert_eq!(c.state(caret, ms(1500)), TileState::Clean);
    // The next change is due once it settles, as the background last read
    // the tile at 0, not at 1500.
    c.frame(ms(1600), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(1750)));
    // Finding the same pixels at the hotkey again and again isn't a repeat.
    for k in 2..=5u64 {
        c.frame(ms(k * 1000), &[CARET]);
        assert_eq!(
            c.lookup(caret, at_hotkey(k * 1000 + 200), 0),
            Lookup::Cached
        );
    }
    assert_eq!(c.repeating(), 0);
    c.frame(ms(6000), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(6150)));
}

#[test]
fn new_pixels_read_at_the_hotkey_end_the_repeats() {
    let mut c = cache();
    clean(&mut c, 0);
    let caret = id_at(&c, 0, 0);
    c.frame(ms(1000), &[CARET]);
    assert_eq!(c.lookup(caret, read(1200), 0), Lookup::Cached);
    c.frame(ms(1300), &[CARET]);
    assert_eq!(c.lookup(caret, read(2400), 0), Lookup::Cached);
    assert_eq!(c.repeating(), 1);
    c.frame(ms(2500), &[CARET]);
    assert_eq!(c.lookup(caret, at_hotkey(2700), 99), Lookup::New);
    c.store(caret, at_hotkey(2700), 99, Vec::new());
    assert_eq!(c.repeating(), 0);
    assert_eq!(c.state(caret, ms(2700)), TileState::Clean);
    // A second from the background's read at 2400, not four, and not from
    // the hotkey's.
    c.frame(ms(2800), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(3400)));
}

#[test]
fn opening_capture_again_does_not_make_still_tiles_repeat() {
    let mut c = cache();
    clean(&mut c, 0);
    let still = id_at(&c, 0, 0);
    // The first image after each opening is all dirty, and finds the same
    // pixels.
    for k in 1..=5u64 {
        c.frame(ms(k * 10_000), &[Rect::at(0, 0, 1280, 800)]);
        assert_eq!(c.lookup(still, read(k * 10_000 + 200), 0), Lookup::Cached);
    }
    assert_eq!(c.repeating(), 0);
    // A change of its own that comes back to the same pixels still counts.
    c.frame(ms(60_000), &[CARET]);
    assert_eq!(c.lookup(still, read(60_200), 0), Lookup::Cached);
    c.frame(ms(62_000), &[CARET]);
    assert_eq!(c.lookup(still, read(62_200), 0), Lookup::Cached);
    assert_eq!(c.repeating(), 1);
}

#[test]
fn after_capture_stops_every_tile_is_dirty_and_blind_until_a_newer_image() {
    let mut c = cache();
    let a = id_at(&c, 0, 0);
    clean(&mut c, 1000);
    c.store(a, read(1000), 1, vec![det(10, 10, 20, 20)]);
    assert_eq!(c.joined().len(), 1);
    assert!(c.on_demand(Point::new(0, 0)).is_empty());

    c.lost(ms(5000));
    assert_eq!(c.on_demand(Point::new(0, 0)).len(), 24);
    assert!(c.blind(a));
    assert!(c.joined().is_empty());
    // A closed stream keeps its old image: reading it changes nothing.
    assert_eq!(c.lookup(a, read_of(6000, 900), 1), Lookup::Cached);
    assert!(c.blind(a));
    assert!(matches!(c.state(a, ms(6000)), TileState::Dirty { .. }));
    assert!(c.joined().is_empty());
    // An image from after it: what was read is on screen again.
    assert_eq!(c.lookup(a, read_of(7000, 6900), 1), Lookup::Cached);
    assert!(!c.blind(a));
    assert_eq!(c.state(a, ms(7000)), TileState::Clean);
    assert_eq!(c.joined().len(), 1);
    // Finding the old pixels after it isn't a repeat.
    assert_eq!(c.repeating(), 0);
}

fn read_of(at: u64, image: u64) -> Read {
    Read {
        at: ms(at),
        image: ms(image),
        at_hotkey: false,
    }
}

#[test]
fn frames_under_our_hints_dirty_tiles_but_dont_make_them_hot() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    // A second of frames while our hints are up, each over the caret.
    for k in 0..60 {
        c.frame_under_hints(ms(2000 + k * 1000 / 60), &[CARET]);
    }
    assert!(matches!(c.state(first, ms(3000)), TileState::Dirty { .. }));
    assert_eq!(c.frames.count, 0);
    // They don't count toward the 7 changes that make it hot: 6 of its
    // own can still settle.
    let t = frames_60(&mut c, 3000, 6, CARET, None);
    assert!(matches!(c.state(first, ms(t)), TileState::Dirty { .. }));
    c.frame(ms(t + 16), &[CARET]);
    assert!(matches!(c.state(first, ms(t + 16)), TileState::Hot { .. }));
}

#[test]
fn a_hot_tile_cools_while_our_hints_come_and_go() {
    let mut c = cache();
    clean(&mut c, 0);
    let first = id_at(&c, 0, 0);
    let last = frames_60(&mut c, 2000, 30, CARET, None);
    assert!(matches!(c.state(first, ms(last)), TileState::Hot { .. }));
    // Our hints' frames every 400 ms, as with hotkeys a second apart: no
    // second without a frame.
    for k in 1..=6 {
        c.frame_under_hints(ms(last + k * 400), &[CARET]);
    }
    // Still for a second of its own: cooled, and due once our last frame
    // has settled.
    assert!(matches!(
        c.state(first, ms(last + 2500)),
        TileState::Dirty { .. }
    ));
    assert_eq!(c.next_due(), Some(ms(last + 2550)));
}

/// The caret's tile, after 3 background reads that each found its old
/// pixels: its next background read waits 8 s from the last, at 7600.
fn repeating_three_times(c: &mut TileCache) -> TileId {
    clean(c, 0);
    let caret = id_at(c, 0, 0);
    for (change, at) in [(1000, 1200), (3300, 3400), (7500, 7600)] {
        c.frame(ms(change), &[CARET]);
        assert_eq!(c.lookup(caret, read(at), 0), Lookup::Cached);
    }
    assert_eq!(c.repeating(), 1);
    c.frame(ms(8000), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(15_600)));
    assert_eq!(c.lookup(caret, read(15_600), 0), Lookup::Cached);
    caret
}

#[test]
fn a_tile_changed_only_under_our_hints_is_read_a_second_after_its_last_read() {
    let mut c = cache();
    let caret = repeating_three_times(&mut c);
    // 4 repeats now: 16 s for a change of its own.
    c.frame_under_hints(ms(16_000), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(16_600)));
    assert_eq!(c.why(&[caret], ms(16_100)).ours, 1);
    // Finding its old pixels then isn't a repeat, though the frame wasn't
    // of the whole screen.
    let repeats = c.tiles[caret.index()].repeats;
    assert_eq!(c.lookup(caret, read(16_600), 0), Lookup::Cached);
    assert_eq!(c.tiles[caret.index()].repeats, repeats);
    assert_eq!(c.state(caret, ms(16_600)), TileState::Clean);
    // Its own next change waits its full time again.
    c.frame(ms(17_000), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(32_600)));
}

#[test]
fn a_change_of_its_own_after_our_hints_puts_the_tile_back_on_its_wait() {
    let mut c = cache();
    let caret = repeating_three_times(&mut c);
    c.frame_under_hints(ms(16_000), &[CARET]);
    c.frame(ms(16_300), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(31_600)));
    assert_eq!(c.why(&[caret], ms(16_500)).waiting, 1);
    // And a tile dirty of its own stays so under our hints.
    c.frame_under_hints(ms(16_600), &[CARET]);
    assert_eq!(c.next_due(), Some(ms(31_600)));
}

#[test]
fn why_counts_each_wanted_tile_once_by_its_first_reason() {
    let mut c = cache();
    clean(&mut c, 0);
    let a = id_at(&c, 0, 0);
    let b = id_at(&c, 448, 224);
    let far = id_at(&c, 1024, 544);
    let video = Rect::at(600, 300, 40, 40);
    let last = frames_60(&mut c, 2000, 60, video, None);
    c.frame(ms(last + 10), &[CARET]);
    let now = ms(last + 20);
    assert_eq!(
        c.why(&c.on_demand(Point::new(0, 0)), now),
        Wanted {
            hot: 1,
            unsettled: 1,
            ..Wanted::default()
        }
    );
    // Clean tiles aren't counted.
    assert_eq!(c.why(&[far], now), Wanted::default());
    // Settled, and last read over a second ago: due.
    assert_eq!(c.why(&[a], ms(last + 200)).due, 1);
    c.frame_under_hints(ms(last + 300), &[Rect::at(1100, 600, 10, 10)]);
    assert_eq!(c.why(&[far], ms(last + 310)).ours, 1);
    c.lost(ms(last + 400));
    let w = c.why(&[a, b, far], ms(last + 500));
    assert_eq!(
        w,
        Wanted {
            blind: 3,
            ..Wanted::default()
        }
    );
}

/// Every tile read at `at`, with a box at (40, 40) and one at (150, 40) in
/// each.
fn two_each(c: &mut TileCache, at: u64) {
    for id in c.ids() {
        let found = vec![det(40, 40, 20, 20), det(150, 40, 20, 20)];
        c.store(id, read(at), id.index() as u64, found);
    }
}

#[test]
fn what_is_gone_is_left_out_of_dirty_tiles_only() {
    let mut c = cache();
    two_each(&mut c, 0);
    assert_eq!(c.joined().len(), 48);
    // Nothing is dirty: nothing is asked, and nothing goes.
    let (stay, gone) = c.joined_without(|_, _| panic!("a clean tile's are there"));
    assert_eq!((stay.len(), gone.len()), (48, 0));

    // The second tile (x 224) is dirty, and what is left of x 300 is gone.
    c.frame(ms(2000), &[Rect::at(400, 100, 4, 4)]);
    let second = id_at(&c, 224, 0);
    let mut asked = Vec::new();
    let (stay, gone) = c.joined_without(|id, d| {
        asked.push((id, d.bounds, d.click_point));
        d.bounds.x < 300
    });
    // In the monitor's pixels.
    let first = Rect::at(264, 40, 20, 20);
    let other = Rect::at(374, 40, 20, 20);
    assert_eq!(
        asked,
        [
            (second, first, first.center()),
            (second, other, other.center())
        ]
    );
    assert_eq!(gone.iter().map(|d| d.bounds).collect::<Vec<_>>(), [first]);
    assert_eq!(stay.len(), 47);
    assert!(stay.iter().all(|d| d.bounds != first));

    // It is only left out of this list: the tile still has its result.
    assert_eq!(c.joined().len(), 48);
    let (stay, gone) = c.joined_without(|_, _| false);
    assert_eq!((stay.len(), gone.len()), (48, 0));
}

#[test]
fn words_are_neither_joined_nor_asked_about() {
    let mut c = cache();
    let word = |x: i32, y: i32| Detection {
        kind: DetectionKind::Word,
        ..det(x, y, 20, 20)
    };
    // Words first and last, so an element's place in its tile isn't its
    // place in the list.
    let found = vec![word(40, 40), det(150, 40, 20, 20), word(150, 80)];
    for id in c.ids() {
        c.store(id, read(0), id.index() as u64, found.clone());
    }
    let joined = c.joined();
    assert_eq!(joined.len(), 24);
    assert!(joined.iter().all(|d| d.kind == DetectionKind::Element));
    // A tile still has all it found.
    assert_eq!(c.detections(id_at(&c, 0, 0)), found);

    c.frame(ms(2000), &[Rect::at(100, 100, 4, 4)]);
    let mut asked = Vec::new();
    let (stay, gone) = c.joined_without(|_, d| {
        asked.push(d.bounds);
        true
    });
    let element = Rect::at(150, 40, 20, 20);
    assert_eq!(asked, [element]);
    assert_eq!(gone.iter().map(|d| d.bounds).collect::<Vec<_>>(), [element]);
    assert_eq!(stay.len(), 23);
}

#[test]
fn a_box_found_twice_at_a_seam_stays_while_one_tile_still_sees_it() {
    let mut c = cache();
    // In the 32 px the first two tiles share, found by both.
    for (x, b) in [(0, det(230, 40, 20, 20)), (224, det(6, 40, 20, 20))] {
        let id = id_at(&c, x, 0);
        c.store(id, read(0), 1, vec![b]);
    }
    assert_eq!(c.joined().len(), 1);
    // Only the first tile changed. The box is still given, so it isn't one
    // that was left out.
    c.frame(ms(2000), &[CARET]);
    let (stay, gone) = c.joined_without(|_, _| true);
    assert_eq!((stay.len(), gone.len()), (1, 0));
    // Once the second did too, nobody sees it any more: one box less.
    c.frame(ms(2001), &[Rect::at(400, 100, 4, 4)]);
    let (stay, gone) = c.joined_without(|_, _| true);
    assert_eq!((stay.len(), gone.len()), (0, 1));
}

/// A button at 200..300, which the first two tiles each see a part of: its
/// parts are clicked at (228, 52) and (262, 52), and it at (250, 52).
fn cut_in_two(c: &mut TileCache) {
    for (x, b) in [(0, det(200, 40, 56, 24)), (224, det(0, 40, 76, 24))] {
        let id = id_at(c, x, 0);
        c.store(id, read(0), 1, vec![b]);
    }
    let joined = c.joined();
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].click_point, Point::at(250, 52));
}

#[test]
fn a_box_joined_at_a_seam_is_asked_where_it_would_be_clicked() {
    let mut c = cache();
    cut_in_two(&mut c);
    // In both tiles.
    c.frame(ms(2000), &[Rect::at(230, 100, 4, 4)]);
    // Over the middle of the button, and of neither part.
    let menu = Rect::at(248, 0, 4, 150);
    let (stay, gone) = c.joined_without(|_, d| menu.contains(d.click_point));
    assert_eq!(stay.len(), 0);
    let gone: Vec<Rect<Logical>> = gone.iter().map(|d| d.bounds).collect();
    assert_eq!(gone, [Rect::at(200, 40, 100, 24)]);
}

#[test]
fn the_part_of_a_joined_box_that_a_clean_tile_saw_stays() {
    let mut c = cache();
    cut_in_two(&mut c);
    // Only the first tile changed.
    c.frame(ms(2000), &[CARET]);
    let first = id_at(&c, 0, 0);
    let mut asked = Vec::new();
    let (stay, gone) = c.joined_without(|id, d| {
        asked.push((id, d.click_point));
        d.click_point == Point::at(250, 52)
    });
    let stay: Vec<Rect<Logical>> = stay.iter().map(|d| d.bounds).collect();
    assert_eq!(stay, [Rect::at(224, 40, 76, 24)]);
    assert_eq!(gone.len(), 0);
    // The clean tile's part is never asked about.
    assert_eq!(
        asked,
        [(first, Point::at(228, 52)), (first, Point::at(250, 52))]
    );
}

#[test]
fn a_blind_tile_has_nothing_to_leave_out() {
    let mut c = cache();
    two_each(&mut c, 0);
    c.lost(ms(1000));
    let (stay, gone) = c.joined_without(|_, _| true);
    assert_eq!((stay.len(), gone.len()), (0, 0));
}
