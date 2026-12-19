// SPDX-License-Identifier: GPL-3.0-or-later
//! M2 step 5's open check (D-034): do pixel reads on the overlay's device and
//! the overlay's drawing get in each other's way? And a smoke test of the
//! capture backend.
//!
//!   overlay_reads smoke
//!   overlay_reads check [--rounds 3] [--shows 20] [--hints 800]
//!                       [--load whole|16|1] [--opens 10] [--only DISPLAY5,...]
//!                       [--log overlay-reads.jsonl]
//!
//! `smoke` opens capture on every monitor for 3 s, then reads 1 tile, 16
//! tiles and the whole image on a device of its own. It shows nothing.
//!
//! `check`, on each monitor in turn, in `--rounds` rounds with the cases in
//! a new order each round, shows `--hints` hints `--shows` times, 150–350
//! ms apart, and times each show to the compositor (t1) and to the screen
//! (t2, the marker seen in capture's frames, as `hootkey --measure` does):
//! - `base`: the overlay as it is today (Direct2D single-threaded), no reads
//! - `mt`: the overlay made readable (Direct2D multithreaded), no reads
//! - `shared`: readable, while another thread reads back to back on the
//!   overlay's device (D-034's plan)
//! - `own`: as today, while the reads use a device of their own (the
//!   fallback, a reader device per GPU)
//!
//! The reads are `--load` (the whole image by default, the worst case), and
//! each is timed. The marker is read on a device of its own in every case.
//! Then `--opens` times per monitor, capture is closed and opened again, and
//! the first image after the open is timed.
//!
//! Hints flash on screen; keep off the keyboard and mouse. The display is
//! kept on while it runs. Pixels stay in memory and are dropped: the log
//! has monitor names, counts, sizes and times only.

#![allow(unsafe_code, reason = "keeping the display on while it runs")]

#[cfg(not(windows))]
fn main() {
    eprintln!("this example needs Windows");
}

#[cfg(windows)]
fn main() {
    if let Err(e) = tool::main() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod tool {
    use std::fs::File;
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use hootkey_capture::win::{ReadDevice, WinCapture, WinReader};
    use hootkey_capture::{CaptureThread, MonitorStream, PixelBuffer, PixelReader, WAIT};
    use hootkey_core::labels::assign;
    use hootkey_core::space::Image;
    use hootkey_core::{DEFAULT_ALPHABET, Label, Monitor, Point, Rect, Timestamp};
    use hootkey_overlay::win::{MARKER, Style, WinOverlay, marker_parity, monitors, set_dpi_aware};
    use hootkey_overlay::{Hint, OverlayRenderer, Presented, label_texts};
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };

    type Res<T> = Result<T, String>;

    fn err<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
        move |e| format!("{what}: {e}")
    }

    fn ms(a: Timestamp, b: Timestamp) -> f64 {
        b.duration_since(a).as_secs_f64() * 1000.0
    }

    /// A small xorshift, for the gaps between shows and the cases' order.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    struct Args {
        smoke: bool,
        rounds: usize,
        shows: usize,
        hints: usize,
        load: String,
        opens: usize,
        only: Vec<String>,
        log: String,
    }

    fn args() -> Res<Args> {
        let mut a = Args {
            smoke: false,
            rounds: 3,
            shows: 20,
            hints: 800,
            load: "whole".into(),
            opens: 10,
            only: Vec::new(),
            log: "overlay-reads.jsonl".into(),
        };
        let mut it = std::env::args().skip(1);
        match it.next().as_deref() {
            Some("smoke") => a.smoke = true,
            Some("check") => {}
            _ => return Err("usage: overlay_reads smoke | check [options]".into()),
        }
        while let Some(flag) = it.next() {
            let value = it.next().ok_or(format!("{flag} needs a value"))?;
            let number = || value.parse::<usize>().map_err(|e| format!("{flag}: {e}"));
            match flag.as_str() {
                "--rounds" => a.rounds = number()?,
                "--shows" => a.shows = number()?,
                "--hints" => a.hints = number()?,
                "--opens" => a.opens = number()?,
                "--load" => a.load = value,
                "--only" => a.only = value.split(',').map(str::to_string).collect(),
                "--log" => a.log = value,
                _ => return Err(format!("unknown option {flag}")),
            }
        }
        Ok(a)
    }

    /// The tiles of `hootkey-tilecache`'s grid nearest `at`: 256 logical px.
    fn tiles(m: &Monitor, n: usize, at: Point<Image>) -> Vec<Rect<Image>> {
        let side = (256.0 * m.scale) as i32;
        let step = side - (32.0 * m.scale) as i32;
        let (w, h) = (m.size_px.0 as i32, m.size_px.1 as i32);
        let mut all = Vec::new();
        let mut y = 0;
        while y < h {
            let mut x = 0;
            while x < w {
                let r = Rect::at(
                    x.min(w - side).max(0),
                    y.min(h - side).max(0),
                    side as u32,
                    side as u32,
                );
                all.push(r);
                x += step;
            }
            y += step;
        }
        let d = |r: &Rect<Image>| {
            let c = r.center();
            i64::from(c.x - at.x).pow(2) + i64::from(c.y - at.y).pow(2)
        };
        all.sort_by_key(d);
        all.truncate(n);
        all
    }

    fn load_areas(m: &Monitor, load: &str, rng: &mut Rng) -> Res<Vec<Rect<Image>>> {
        let at = Point::at(
            rng.below(u64::from(m.size_px.0)) as i32,
            rng.below(u64::from(m.size_px.1)) as i32,
        );
        Ok(match load {
            "whole" => vec![Rect::at(0, 0, m.size_px.0, m.size_px.1)],
            "16" => tiles(m, 16, at),
            "1" => tiles(m, 1, at),
            _ => return Err(format!("--load is whole, 16 or 1, not {load}")),
        })
    }

    fn pct(v: &[f64], p: f64) -> f64 {
        if v.is_empty() {
            return f64::NAN;
        }
        let mut s = v.to_vec();
        s.sort_by(f64::total_cmp);
        let i = ((p / 100.0) * s.len() as f64).ceil() as usize;
        s[i.clamp(1, s.len()) - 1]
    }

    fn summary(v: &[f64]) -> String {
        if v.is_empty() {
            return "n = 0".into();
        }
        format!(
            "{:.2} / {:.2} / {:.2} ms (n = {})",
            pct(v, 50.0),
            pct(v, 95.0),
            pct(v, 100.0),
            v.len()
        )
    }

    pub fn main() -> Res<()> {
        let a = args()?;
        set_dpi_aware();
        // SAFETY: plain call; it changes no setting, and ends with the process.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        };
        let all = monitors().map_err(err("monitors"))?;
        let chosen: Vec<Monitor> = all
            .iter()
            .filter(|m| a.only.is_empty() || a.only.iter().any(|o| m.name.ends_with(o.as_str())))
            .cloned()
            .collect();
        for m in &chosen {
            println!(
                "{}: {}x{} at ({}, {}), {:.0}%",
                m.name,
                m.size_px.0,
                m.size_px.1,
                m.origin.x,
                m.origin.y,
                m.scale * 100.0
            );
        }
        if a.smoke {
            return smoke(&chosen);
        }
        check(&a, &chosen)
    }

    /// Capture on every monitor for 3 s, then three reads each.
    fn smoke(monitors: &[Monitor]) -> Res<()> {
        let capture = WinCapture::new(monitors).map_err(err("capture"))?;
        let mut threads = Vec::new();
        let mut readers = Vec::new();
        let (tx, rx) = channel();
        for m in monitors {
            let t = Instant::now();
            let stream = capture.open_stream(m.id).map_err(err("open"))?;
            println!(
                "{}: device and duplication in {:.1} ms",
                m.name,
                t.elapsed().as_secs_f64() * 1000.0
            );
            readers.push((m.clone(), stream.reader().map_err(err("reader"))?));
            let tx = tx.clone();
            let opened = Timestamp::now();
            let thread = CaptureThread::spawn(Box::new(stream), WAIT, move |f| {
                let px: u64 = f.dirty.iter().map(Rect::area).sum();
                let _ = tx.send((f.monitor, Timestamp::now(), opened, f.dirty.len(), px));
            })
            .map_err(err("spawn"))?;
            threads.push(thread);
        }
        thread::sleep(Duration::from_secs(3));
        let frames: Vec<_> = rx.try_iter().collect();
        for (m, reader) in &mut readers {
            let mine: Vec<_> = frames.iter().filter(|f| f.0 == m.id).collect();
            let first = mine.first().map(|f| ms(f.2, f.1));
            let whole = mine
                .first()
                .is_some_and(|f| f.4 == u64::from(m.size_px.0) * u64::from(m.size_px.1));
            println!(
                "{}: {} frames in 3 s; the first {:?} ms after the open, all dirty: {whole}",
                m.name,
                mine.len(),
                first.map(|f| (f * 10.0).round() / 10.0)
            );
            let mut buf = PixelBuffer::default();
            let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
            for load in ["1", "16", "whole"] {
                let areas = load_areas(m, load, &mut rng)?;
                let t = Instant::now();
                let got = reader.read(&areas, &mut buf);
                let took = t.elapsed().as_secs_f64() * 1000.0;
                match got {
                    Ok(at) => println!(
                        "  read {load:>5}: {took:.2} ms, {} areas, {} bytes, image {:.0} ms old",
                        buf.len(),
                        buf.bytes(),
                        ms(at, Timestamp::now())
                    ),
                    Err(e) => println!("  read {load:>5}: {e}"),
                }
            }
        }
        drop(threads);
        Ok(())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Case {
        Base,
        Mt,
        Shared,
        Own,
    }

    impl Case {
        const ALL: [Case; 4] = [Case::Base, Case::Mt, Case::Shared, Case::Own];

        fn name(self) -> &'static str {
            match self {
                Case::Base => "base",
                Case::Mt => "mt",
                Case::Shared => "shared",
                Case::Own => "own",
            }
        }

        fn readable(self) -> bool {
            matches!(self, Case::Mt | Case::Shared)
        }
    }

    struct ShowRec {
        at: Timestamp,
        t1: Option<f64>,
        t2: Option<f64>,
        /// A load read was going on when the show was asked for.
        during_read: bool,
    }

    struct ReadRec {
        start: Timestamp,
        end: Timestamp,
        ok: bool,
    }

    fn hints_for(m: &Monitor, n: usize) -> Res<Vec<Hint>> {
        let labels = assign(n, &DEFAULT_ALPHABET).map_err(err("labels"))?;
        let glyph_of = |k| {
            let i = DEFAULT_ALPHABET.iter().position(|&a| a == k).unwrap_or(0);
            "ASDFJKLGHE".chars().nth(i).unwrap_or('?')
        };
        let cols = 20usize;
        let rows = n.div_ceil(cols).max(1);
        let (cw, rh) = (m.size_px.0 / cols as u32, m.size_px.1 / rows as u32);
        Ok(labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let mut glyphs = ['?'; Label::MAX_LEN];
                for (g, &k) in glyphs.iter_mut().zip(label.keys()) {
                    *g = glyph_of(k);
                }
                let (c, r) = ((i % cols) as u32, (i / cols) as u32);
                let target = Rect::new(
                    (c * cw + cw / 4) as i32,
                    (r * rh + rh / 4) as i32,
                    cw / 2,
                    rh / 2,
                );
                Hint {
                    label: *label,
                    glyphs,
                    anchor: Point::new(target.x, target.y),
                    target,
                }
            })
            .collect())
    }

    /// Where the overlay paints it: a monitor's own pixels, as its images'
    /// are on Windows.
    fn marker() -> Rect<Image> {
        let (x, y, side) = MARKER;
        Rect::at(x, y, side.unsigned_abs(), side.unsigned_abs())
    }

    /// The capture thread; the marker's colour changes as (parity, when on
    /// screen); and each frame as (when it came, whether all of it changed).
    type Observed = (
        CaptureThread,
        Receiver<(u64, Timestamp)>,
        Receiver<(Timestamp, bool)>,
    );

    /// A capture thread that reports the marker's colour changes, read on
    /// `reader`, and every frame's arrival.
    fn observe(stream: Box<dyn MonitorStream>, mut reader: WinReader) -> Res<Observed> {
        let (seen_tx, seen) = channel();
        let (frames_tx, frames) = channel();
        let patch = marker();
        let mut buf = PixelBuffer::default();
        let mut last = None;
        let thread = CaptureThread::spawn(stream, WAIT, move |f| {
            let screen = u64::from(f.size_px.0) * u64::from(f.size_px.1);
            let whole = f.dirty.iter().map(Rect::area).sum::<u64>() == screen;
            let _ = frames_tx.send((Timestamp::now(), whole));
            if !f.dirty.iter().any(|r| r.intersection(&patch).is_some()) {
                return;
            }
            let Ok(at) = reader.read(&[patch], &mut buf) else {
                return;
            };
            let now = buf.get(0).and_then(|p| marker_parity(p.bgra));
            if let Some(parity) = now
                && last != now
            {
                let _ = seen_tx.send((parity, at));
            }
            last = now;
        })
        .map_err(err("spawn"))?;
        Ok((thread, seen, frames))
    }

    fn wait_for<T>(
        rx: &Receiver<T>,
        until: Instant,
        mut want: impl FnMut(&T) -> bool,
    ) -> Option<T> {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(v) if want(&v) => return Some(v),
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    struct CaseRun {
        shows: Vec<ShowRec>,
        reads: Vec<ReadRec>,
    }

    fn run_case(
        a: &Args,
        m: &Monitor,
        case: Case,
        warm: &Arc<Vec<String>>,
        rng: &mut Rng,
    ) -> Res<CaseRun> {
        let (ptx, prx) = channel::<Presented>();
        let mut overlay = WinOverlay::new(Style::default(), Some(ptx));
        overlay.set_marker(true);
        overlay.set_warm_up(warm.as_ref().clone());
        overlay.set_readable(case.readable());
        overlay
            .prepare(std::slice::from_ref(m))
            .map_err(err("prepare"))?;
        let capture = WinCapture::new(std::slice::from_ref(m)).map_err(err("capture"))?;
        let stream = capture.open_stream(m.id).map_err(err("open"))?;
        let marker_reader = stream.reader_on(
            capture
                .new_read_device(m.id)
                .map_err(err("marker device"))?,
        );
        let load_reader = match case {
            Case::Shared => {
                let d = overlay.device(m.id).ok_or("the overlay isn't readable")?;
                let device = ReadDevice::drawn_with_d2d(move || {
                    let d = d.get();
                    (d.device, d.lock)
                })
                .map_err(err("overlay device"))?;
                Some(stream.reader_on(device))
            }
            Case::Own => {
                Some(stream.reader_on(capture.new_read_device(m.id).map_err(err("own device"))?))
            }
            Case::Base | Case::Mt => None,
        };
        let (capture_thread, seen, frames) = observe(Box::new(stream), marker_reader)?;
        if wait_for(&frames, Instant::now() + Duration::from_secs(3), |_| true).is_none() {
            return Err(format!("{}: no image within 3 s", m.name));
        }

        let stop = Arc::new(AtomicBool::new(false));
        let load = load_reader.map(|mut reader| {
            let (stop, areas) = (stop.clone(), load_areas(m, &a.load, rng));
            thread::spawn(move || {
                let mut recs = Vec::new();
                let Ok(areas) = areas else { return recs };
                let mut buf = PixelBuffer::default();
                while !stop.load(Ordering::Relaxed) {
                    let start = Timestamp::now();
                    let ok = reader.read(&areas, &mut buf).is_ok();
                    recs.push(ReadRec {
                        start,
                        end: Timestamp::now(),
                        ok,
                    });
                }
                recs
            })
        });

        let hints = hints_for(m, a.hints)?;
        let mut shows = Vec::new();
        for i in 1..=a.shows as u64 {
            thread::sleep(Duration::from_millis(150 + rng.below(200)));
            let _ = prx.try_iter().count();
            let _ = seen.try_iter().count();
            let at = Timestamp::now();
            overlay.show(m.id, &hints).map_err(err("show"))?;
            let until = Instant::now() + Duration::from_secs(1);
            let t1 = wait_for(&prx, until, |p| p.show == i && p.drawn).map(|p| ms(at, p.at));
            let t2 = wait_for(&seen, until, |s| s.0 == i % 2 && s.1 >= at).map(|s| ms(at, s.1));
            shows.push(ShowRec {
                at,
                t1,
                t2,
                during_read: false,
            });
            thread::sleep(Duration::from_millis(100));
            overlay.hide_all();
        }
        stop.store(true, Ordering::Relaxed);
        let reads = load.and_then(|t| t.join().ok()).unwrap_or_default();
        for s in &mut shows {
            s.during_read = reads.iter().any(|r| r.start <= s.at && r.end >= s.at);
        }
        drop(capture_thread);
        drop(overlay);
        Ok(CaseRun { shows, reads })
    }

    fn check(a: &Args, monitors: &[Monitor]) -> Res<()> {
        let mut log = File::create(&a.log).map_err(err("the log"))?;
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
            | 1;
        let mut rng = Rng(seed);
        let glyphs: Vec<char> = "ASDFJKLGHE".chars().collect();
        let warm = Arc::new(label_texts(&glyphs, 3));
        let started = Instant::now();
        let mut runs: Vec<(String, Case, CaseRun)> = Vec::new();
        for round in 0..a.rounds {
            for m in monitors {
                let mut order = Case::ALL;
                for i in (1..order.len()).rev() {
                    order.swap(i, rng.below(i as u64 + 1) as usize);
                }
                for case in order {
                    let run = run_case(a, m, case, &warm, &mut rng)?;
                    for s in &run.shows {
                        let _ = writeln!(
                            log,
                            r#"{{"kind":"show","round":{round},"monitor":"{}","case":"{}","t1_ms":{},"t2_ms":{},"during_read":{}}}"#,
                            m.name.replace('\\', "\\\\"),
                            case.name(),
                            s.t1.map_or("null".into(), |v| format!("{v:.3}")),
                            s.t2.map_or("null".into(), |v| format!("{v:.3}")),
                            s.during_read
                        );
                    }
                    for r in &run.reads {
                        let during = run.shows.iter().any(|s| {
                            let end = s.at.saturating_add(Duration::from_millis(50));
                            r.start <= end && r.end >= s.at
                        });
                        let _ = writeln!(
                            log,
                            r#"{{"kind":"read","round":{round},"monitor":"{}","case":"{}","load":"{}","ms":{:.3},"ok":{},"during_show":{during}}}"#,
                            m.name.replace('\\', "\\\\"),
                            case.name(),
                            a.load,
                            ms(r.start, r.end),
                            r.ok
                        );
                    }
                    println!(
                        "round {round}, {}, {}: {} shows, {} reads, {:.0} s in",
                        m.name,
                        case.name(),
                        run.shows.len(),
                        run.reads.len(),
                        started.elapsed().as_secs_f64()
                    );
                    runs.push((m.name.clone(), case, run));
                }
            }
        }

        let opens = opens(a, monitors, &mut log)?;

        println!("\nms p50 / p95 / max");
        for m in monitors {
            println!("\n{}", m.name);
            for case in Case::ALL {
                let mine: Vec<&CaseRun> = runs
                    .iter()
                    .filter(|r| r.0 == m.name && r.1 == case)
                    .map(|r| &r.2)
                    .collect();
                let shows: Vec<&ShowRec> = mine.iter().flat_map(|r| &r.shows).collect();
                let t1: Vec<f64> = shows.iter().filter_map(|s| s.t1).collect();
                let t2: Vec<f64> = shows.iter().filter_map(|s| s.t2).collect();
                let t2_hit: Vec<f64> = shows
                    .iter()
                    .filter(|s| s.during_read)
                    .filter_map(|s| s.t2)
                    .collect();
                let missed = shows.iter().filter(|s| s.t2.is_none()).count();
                println!(
                    "  {:<6} t1 {}\n         t2 {}, {missed} without t2\n         t2 of shows asked for during a read: {}",
                    case.name(),
                    summary(&t1),
                    summary(&t2),
                    summary(&t2_hit)
                );
                let reads: Vec<&ReadRec> = mine.iter().flat_map(|r| &r.reads).collect();
                if !reads.is_empty() {
                    let all: Vec<f64> = reads
                        .iter()
                        .filter(|r| r.ok)
                        .map(|r| ms(r.start, r.end))
                        .collect();
                    let failed = reads.iter().filter(|r| !r.ok).count();
                    let near: Vec<f64> = reads
                        .iter()
                        .filter(|r| {
                            r.ok && shows.iter().any(|s| {
                                let end = s.at.saturating_add(Duration::from_millis(50));
                                r.start <= end && r.end >= s.at
                            })
                        })
                        .map(|r| ms(r.start, r.end))
                        .collect();
                    println!(
                        "         reads ({}) {}, {failed} failed\n         reads within 50 ms of a show {}",
                        a.load,
                        summary(&all),
                        summary(&near)
                    );
                }
            }
            let mine: Vec<f64> = opens
                .iter()
                .filter(|o| o.0 == m.name)
                .filter_map(|o| o.1)
                .collect();
            let whole = opens.iter().filter(|o| o.0 == m.name && o.2).count();
            println!(
                "  opens: first image {}, {whole} of them all dirty",
                summary(&mine)
            );
        }
        println!(
            "\n{:.0} s in all; the records are in {}",
            started.elapsed().as_secs_f64(),
            a.log
        );
        Ok(())
    }

    /// Closes and opens each monitor's capture `--opens` times, and times the
    /// first image after each open.
    fn opens(
        a: &Args,
        monitors: &[Monitor],
        log: &mut File,
    ) -> Res<Vec<(String, Option<f64>, bool)>> {
        let mut out = Vec::new();
        if a.opens == 0 {
            return Ok(out);
        }
        let capture = WinCapture::new(monitors).map_err(err("capture"))?;
        for m in monitors {
            let stream = capture.open_stream(m.id).map_err(err("open"))?;
            let reader = stream.reader_on(capture.new_read_device(m.id).map_err(err("device"))?);
            let (thread, _seen, frames) = observe(Box::new(stream), reader)?;
            let _ = wait_for(&frames, Instant::now() + Duration::from_secs(3), |_| true);
            for _ in 0..a.opens {
                thread.switch().set_open(false);
                // Past the wait that was going on, so capture is closed.
                thread::sleep(WAIT + Duration::from_millis(200));
                let _ = frames.try_iter().count();
                let at = Timestamp::now();
                thread.switch().set_open(true);
                let first = wait_for(&frames, Instant::now() + Duration::from_secs(2), |_| true);
                let took = first.map(|f| ms(at, f.0));
                let whole = first.is_some_and(|f| f.1);
                let _ = writeln!(
                    log,
                    r#"{{"kind":"open","monitor":"{}","first_image_ms":{},"all_dirty":{whole}}}"#,
                    m.name.replace('\\', "\\\\"),
                    took.map_or("null".into(), |v| format!("{v:.3}"))
                );
                out.push((m.name.clone(), took, whole));
            }
            println!("opens on {} done", m.name);
        }
        Ok(out)
    }
}
