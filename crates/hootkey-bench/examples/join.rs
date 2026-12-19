// SPDX-License-Identifier: GPL-3.0-or-later
//! The seams join as an invoke runs it (issue #91): a monitor's tile cache
//! asked for its list through [`TileCache::joined_without`], on monitors
//! with many tiles.
//!
//! ```text
//! cargo run --release -p hootkey-bench --example join -- [--n N] [--corpus DIR]...
//! ```
//!
//! What the tiles hold is
//! - the fixtures' 100% pages, and those of any corpus given, each repeated
//!   over the whole monitor and searched by Hootkey's detector, and
//! - `dense`: made-up rows of small boxes, about 150 in every tile, as a
//!   worst case. In the corpus of #91's measurement, 79 was the most in any
//!   tile.
//!
//! Each is timed in three cases:
//! - `clean`: a tile was read since the last invoke, and nothing is dirty,
//!   so it is joined once;
//! - `dirty`: as after a change of the whole screen that no read has seen,
//!   so each element's window is looked up, but all are still there;
//! - `gone`: the same, and a window over the left half closed, so what is
//!   left is joined again.
//!
//! Before each timed call, a buffer larger than the processor's caches is
//! written, since at the hotkey the cache's results are from some time ago.
//! It prints counts, times and, as `output`, a hash of the elements that
//! stay and those left out, to compare builds by: the same hash is the same
//! result. A corpus's images get a number, not their name.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use hootkey_bench::image::Bgra;
use hootkey_bench::report::percentile;
use hootkey_bench::run;
use hootkey_core::space::{Logical, Tile};
use hootkey_core::{
    GlobalPoint, Monitor, MonitorId, Rect, Scale, StackedWindow, Timestamp, WindowStack,
};
use hootkey_tilecache::{Params, Read, TileCache, TileGrid};
use hootkey_vision::{ClassicDetector, Detection, DetectionKind, Detector, TileImage};

/// The monitors, at 100%: 4K and 5K, and 1440p to compare with.
const MONITORS: [(u32, u32); 3] = [(2560, 1440), (3840, 2160), (5120, 2880)];

/// Larger than any laptop processor's last cache.
const EVICT: usize = 64 << 20;

/// A monitor's tiles and what each holds.
struct Found {
    name: String,
    size: (u32, u32),
    tiles: Vec<Vec<Detection<Tile>>>,
}

fn grid(size: (u32, u32)) -> Result<Vec<Rect<Logical>>, String> {
    let p = Params::default();
    let g = TileGrid::new(size, p.tile, p.overlap).map_err(|e| e.to_string())?;
    Ok(g.tiles().collect())
}

/// `img` repeated over a monitor of `size` at 100%, searched tile by tile.
fn searched(name: String, img: &Bgra, size: (u32, u32)) -> Result<Found, String> {
    let mut det = ClassicDetector::default();
    let mut tiles = Vec::new();
    let mut px = Vec::new();
    for t in grid(size)? {
        px.clear();
        for y in 0..t.h as usize {
            let y = (t.y as usize + y) % img.h;
            for x in 0..t.w as usize {
                let at = (y * img.w + (t.x as usize + x) % img.w) * 4;
                px.extend_from_slice(&img.px[at..at + 4]);
            }
        }
        let tile = TileImage {
            bgra: &px,
            stride: t.w as usize * 4,
            width: t.w,
            height: t.h,
        };
        let mut out = Vec::new();
        det.detect(&tile, Scale::new(1.0), &mut out)
            .map_err(|e| e.to_string())?;
        tiles.push(out);
    }
    Ok(Found { name, size, tiles })
}

/// Boxes of 24 × 10 px every 32 × 14 px over the whole monitor, each cut at
/// its tiles' edges, and every third an element.
fn dense(size: (u32, u32)) -> Result<Found, String> {
    let (w, h) = (size.0 as i32, size.1 as i32);
    let mut tiles = Vec::new();
    for t in grid(size)? {
        let mut out = Vec::new();
        for y in (0..h).step_by(14) {
            for x in (0..w).step_by(32) {
                let Some(b) = Rect::at(x, y, 24, 10).intersection(&t) else {
                    continue;
                };
                let bounds = Rect::at(b.x - t.x, b.y - t.y, b.w, b.h);
                out.push(Detection {
                    bounds,
                    click_point: bounds.center(),
                    confidence: 0.6,
                    kind: if (x / 32 + y / 14) % 3 == 0 {
                        DetectionKind::Element
                    } else {
                        DetectionKind::Word
                    },
                });
            }
        }
        tiles.push(out);
    }
    Ok(Found {
        name: "dense".into(),
        size,
        tiles,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Clean,
    Dirty,
    Gone,
}

impl Case {
    const ALL: [Case; 3] = [Case::Clean, Case::Dirty, Case::Gone];

    fn name(self) -> &'static str {
        match self {
            Case::Clean => "clean",
            Case::Dirty => "dirty",
            Case::Gone => "gone",
        }
    }
}

fn read(at: u64) -> Read {
    Read {
        at: Timestamp(at),
        image: Timestamp(at),
        at_hotkey: true,
    }
}

/// Ten small windows along the top, and under them one over all of it.
fn windows(size: (u32, u32)) -> Vec<StackedWindow> {
    let mut all: Vec<StackedWindow> = (0..10)
        .map(|i| StackedWindow {
            id: i,
            frame: Rect::new(i as i32 * 100, 0, 80, 60),
        })
        .collect();
    all.push(StackedWindow {
        id: 100,
        frame: Rect::new(0, 0, size.0, size.1),
    });
    all
}

/// The elements the engine would take, as a number to compare builds by,
/// and how many there are.
fn elements(of: &[Detection<Logical>], hasher: &mut DefaultHasher) -> usize {
    let found = of.iter().filter(|d| d.kind == DetectionKind::Element);
    let mut n = 0;
    for d in found {
        (d.bounds, d.click_point, d.confidence.to_bits()).hash(hasher);
        n += 1;
    }
    n
}

/// The case's times in microseconds, the elements that stay and those left
/// out, and their number.
fn time(
    f: &Found,
    case: Case,
    n: usize,
    evict: &mut [u8],
) -> Result<(Vec<f64>, usize, usize, u64), String> {
    let monitor = Monitor {
        id: MonitorId(1),
        name: String::new(),
        size_px: f.size,
        scale: 1.0,
        origin: GlobalPoint::new(0.0, 0.0),
        px_per_global: 1.0,
        primary: true,
    };
    let mut cache = TileCache::new(&monitor, Scale::new(1.0), Params::default(), Timestamp(0))
        .map_err(|e| e.to_string())?;
    let scale = cache.scale();
    let ids: Vec<_> = cache.ids().collect();
    for (&id, found) in ids.iter().zip(&f.tiles) {
        cache.store(id, read(1), id.index() as u64, found.clone());
    }
    let now = WindowStack::new(windows(f.size));
    let mut then = windows(f.size);
    if case == Case::Gone {
        then.insert(
            0,
            StackedWindow {
                id: 200,
                frame: Rect::new(0, 0, f.size.0 / 2, f.size.1),
            },
        );
    }
    let then = WindowStack::new(then);
    let all = [Rect::at(0, 0, f.size.0, f.size.1)];
    let mut times = Vec::with_capacity(n);
    let mut last = (0, 0, 0);
    for k in 0..n as u64 {
        // A read since the last invoke, so the list is made again.
        let at = 2 * k + 2;
        cache.store(ids[0], read(at), 0, f.tiles[0].clone());
        if case != Case::Clean {
            cache.frame(Timestamp(at + 1), &all);
        }
        for b in evict.iter_mut().step_by(64) {
            *b = b.wrapping_add(1);
        }
        black_box(&mut *evict);
        let t = Instant::now();
        let (stay, gone) =
            cache.joined_without(|_, d| !then.same_at(&now, d.click_point.to_pixels(scale)));
        times.push(t.elapsed().as_secs_f64() * 1e6);
        let mut hasher = DefaultHasher::new();
        let stayed = elements(&stay, &mut hasher);
        let left_out = elements(&gone, &mut hasher);
        last = (stayed, left_out, hasher.finish());
    }
    Ok((times, last.0, last.1, last.2))
}

fn main() -> Result<(), String> {
    const USAGE: &str = "usage: join [--n N] [--corpus DIR]...";
    let mut n = 100;
    let mut corpora = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let v = args.next().ok_or(USAGE)?;
        match name.as_str() {
            "--n" => n = v.parse().map_err(|e| format!("--n: {e}"))?,
            "--corpus" => corpora.push(PathBuf::from(v)),
            _ => return Err(USAGE.into()),
        }
    }

    let mut images = Vec::new();
    let fixtures = run::load(&run::fixtures_dir())?;
    for (i, px) in fixtures.ds.images.iter().zip(fixtures.images) {
        if i.dpi == 96 {
            images.push((i.file_name.replace("-100.png", ""), px));
        }
    }
    let mut k = 0;
    for root in &corpora {
        for dir in run::find(root)? {
            let l = run::load(&dir)?;
            for (i, px) in l.ds.images.iter().zip(l.images) {
                if i.dpi == 96 {
                    k += 1;
                    images.push((format!("corpus-{k}"), px));
                }
            }
        }
    }

    let mut evict = vec![1u8; EVICT];
    println!(
        "input,monitor,tiles,elements,words,most_in_a_tile,case,stay,left_out,p50_us,p95_us,max_us,n,output"
    );
    for size in MONITORS {
        let mut inputs = Vec::new();
        for (name, px) in &images {
            inputs.push(searched(name.clone(), px, size)?);
        }
        inputs.push(dense(size)?);
        for f in &inputs {
            let all = f.tiles.iter().flatten();
            let words = all.filter(|d| d.kind == DetectionKind::Word).count();
            let total: usize = f.tiles.iter().map(Vec::len).sum();
            let most = f.tiles.iter().map(Vec::len).max().unwrap_or(0);
            for case in Case::ALL {
                let (t, stay, left_out, output) = time(f, case, n, &mut evict)?;
                println!(
                    "{},{}x{},{},{},{words},{most},{},{stay},{left_out},{:.0},{:.0},{:.0},{n},{output:016x}",
                    f.name,
                    f.size.0,
                    f.size.1,
                    f.tiles.len(),
                    total - words,
                    case.name(),
                    percentile(&t, 0.5),
                    percentile(&t, 0.95),
                    percentile(&t, 1.0),
                );
            }
        }
    }
    Ok(())
}
