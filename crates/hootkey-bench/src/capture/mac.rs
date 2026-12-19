// SPDX-License-Identifier: GPL-3.0-or-later
//! The parts of `hootkey-bench capture`. Each opens a stream on every
//! display through `hootkey_capture::mac`, as Hootkey does, on capture
//! threads of their own.
//!
//! What is on screen meanwhile is a scene from a second process, which runs
//! a copy of this program outside the app's bundle. It had to be one while a
//! stream left its own app's windows out, as macOS goes by the bundle for
//! that. Since D-n8e97 they are in the images, which `check` looks for.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use hootkey_capture::mac::{MacCapture, allowed, ask};
use hootkey_capture::rects::around;
use hootkey_capture::{
    Capture, CaptureThread, MonitorStream, PixelBuffer, PixelReader, ScreenCapture, WAIT,
};
use hootkey_core::{Monitor, MonitorId, Point, Rect, Timestamp};
use objc2::MainThreadMarker;

use super::window::{ABOVE, Fill, NORMAL, Panel, become_app, image, pump};
use super::{Frames, Random, nearest_tiles, times};
use crate::fixtures::{self, Raw};
use crate::image::{Bgra, load, save_rgb};
use crate::{coco, run};

/// What is on screen while something is measured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scene {
    /// Whatever is there.
    AsIs,
    /// A small grey patch around where `check` puts our own window.
    Patch,
    /// A plain grey over each display, under the menu bar.
    Still,
    /// The same, with an image scrolling over 80% × 85% of each display.
    Scroll(PathBuf),
    /// An image of a page rendered at 2×, at [`PAGE_AT`] on the main display.
    Page(PathBuf),
}

impl Scene {
    /// The command line of the process that shows it.
    fn args(&self) -> Option<Vec<String>> {
        let (name, image) = match self {
            Self::AsIs => return None,
            Self::Patch => ("patch", None),
            Self::Still => ("still", None),
            Self::Scroll(image) => ("scroll", Some(image)),
            Self::Page(image) => ("page", Some(image)),
        };
        let mut args = vec![
            "capture".into(),
            "show".into(),
            "--scene".into(),
            name.into(),
        ];
        if let Some(image) = image {
            args.extend(["--image".into(), image.to_string_lossy().into_owned()]);
        }
        Some(args)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Screen Recording, a frame from each display, and our own window in
    /// the main one's.
    Check,
    Frames {
        scene: Scene,
        seconds: u64,
    },
    Reads {
        scene: Scene,
        n: usize,
    },
    Opens {
        scene: Scene,
        n: usize,
    },
    /// The pages rendered at 2× in `renders`, captured into `out` as a
    /// dataset.
    Pages {
        renders: PathBuf,
        out: PathBuf,
    },
    /// A scene, until the process that asked for it ends.
    Show(Scene),
}

/// Where a page goes on the main display, in points.
const PAGE_AT: (i32, i32) = (40, 60);
/// How much wider a page's plain backing is on each side.
const MARGIN: f64 = 20.0;
/// How long a scene may take to settle once it's on screen.
const SETTLE: Duration = Duration::from_millis(800);
/// How long to wait for a first frame.
const FIRST_FRAME: Duration = Duration::from_secs(10);
const PAGES: [&str; 4] = [
    "canvas-dark",
    "canvas-light",
    "elements-dark",
    "elements-light",
];
const GREY: [f64; 3] = [0.55; 3];
const MAGENTA: [f64; 3] = [1.0, 0.0, 1.0];

/// A monitor's size in points, which is its images' size.
fn points(m: &Monitor) -> (u32, u32) {
    let p = |px: u32| (f64::from(px) / m.px_per_global).round() as u32;
    (p(m.size_px.0), p(m.size_px.1))
}

/// Runs `part` from the main thread, which windows need. What it measured
/// is printed as Markdown.
pub fn run(part: Part) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("capture runs on the main thread")?;
    become_app(mtm);
    let monitors = hootkey_overlay::mac::monitors(mtm);
    if let Part::Show(scene) = part {
        return show(mtm, &monitors, &scene);
    }
    if !allowed() {
        ask();
        return Err("hootkey-bench needs Screen Recording: switch it on under Privacy & Security, then run this again".into());
    }
    let main = monitors.first().ok_or("no display")?;
    // `check` looks for it in the image.
    let _own = (part == Part::Check).then(|| {
        let (x, y) = PAGE_AT;
        let (x, y) = (main.origin.x + f64::from(x), main.origin.y + f64::from(y));
        let own = [x, y, 200.0, 200.0];
        Panel::show(mtm, own, ABOVE, &Fill::Colour(MAGENTA), main.scale.into())
    });
    let work = thread::spawn(move || match part {
        Part::Check => check(&monitors),
        Part::Frames { scene, seconds } => frames(&monitors, &scene, seconds),
        Part::Reads { scene, n } => reads(&monitors, &scene, n),
        Part::Opens { scene, n } => opens(&monitors, &scene, n),
        Part::Pages { renders, out } => pages(&monitors, &renders, &out),
        Part::Show(_) => Ok(()),
    });
    while !work.is_finished() {
        pump(Duration::from_millis(50));
    }
    work.join().map_err(|_| "the measuring thread panicked")?
}

/// Shows `scene` until the process that asked for it is gone.
fn show(mtm: MainThreadMarker, monitors: &[Monitor], scene: &Scene) -> Result<(), String> {
    let parent = std::os::unix::process::parent_id();
    let read = |path: &Path| {
        let img = load(path)?;
        let image = image(&img).ok_or_else(|| format!("{}: no image", path.display()))?;
        Ok::<_, String>((img.w, img.h, Fill::Image(image)))
    };
    let over = |m: &Monitor, share: (f64, f64)| {
        let (w, h) = points(m);
        let (w, h) = (f64::from(w), f64::from(h));
        let (pw, ph) = ((w * share.0).round(), (h * share.1).round());
        let at = |all: f64, part: f64| ((all - part) / 2.0).round();
        [m.origin.x + at(w, pw), m.origin.y + at(h, ph), pw, ph]
    };
    let mut panels = Vec::new();
    let mut scrollers = Vec::new();
    if matches!(scene, Scene::Still | Scene::Scroll(_)) {
        for m in monitors {
            let frame = over(m, (1.0, 1.0));
            let fill = Fill::Colour(GREY);
            panels.push(Panel::show(mtm, frame, NORMAL, &fill, m.scale.into()));
        }
    }
    let main = monitors.first().ok_or("no display")?;
    // A plain backing under something `w` × `h` at `PAGE_AT`, wider by a
    // margin: the window server's scaling mixes a window's edge with what
    // is behind it.
    let mut backed = |w: f64, h: f64| {
        let (x, y) = PAGE_AT;
        let (x, y) = (main.origin.x + f64::from(x), main.origin.y + f64::from(y));
        let wider = [x - MARGIN, y - MARGIN, w + 2.0 * MARGIN, h + 2.0 * MARGIN];
        let fill = Fill::Colour(GREY);
        panels.push(Panel::show(mtm, wider, ABOVE - 1, &fill, main.scale.into()));
        [x, y, w, h]
    };
    match scene {
        Scene::AsIs | Scene::Still => {}
        // Under our own window, which is at `ABOVE`.
        Scene::Patch => {
            backed(200.0, 200.0);
        }
        Scene::Scroll(path) => {
            let (_, _, fill) = read(path)?;
            for m in monitors {
                let frame = over(m, (0.8, 0.85));
                scrollers.push(Panel::show(mtm, frame, NORMAL, &fill, m.scale.into()));
            }
        }
        Scene::Page(path) => {
            let (w, h, fill) = read(path)?;
            let scale = f64::from(main.scale);
            let frame = backed(w as f64 / scale, h as f64 / scale);
            panels.push(Panel::show(mtm, frame, ABOVE, &fill, scale));
        }
    }
    pump(Duration::from_millis(100));
    println!("shown");
    let t0 = Instant::now();
    while std::os::unix::process::parent_id() == parent {
        if scrollers.is_empty() {
            pump(Duration::from_millis(250));
            continue;
        }
        // Down the image and back in 8 s.
        let phase = (t0.elapsed().as_secs_f64() / 8.0).fract();
        let from = 0.5 * (1.0 - (2.0 * phase - 1.0).abs());
        for s in &scrollers {
            s.scroll_to(from);
        }
        pump(Duration::from_millis(16));
    }
    Ok(())
}

/// The process that shows a scene, and the copy of this program it runs.
/// Both go when this is dropped.
#[derive(Default)]
struct Showing {
    child: Option<Child>,
    copy: PathBuf,
}

impl Showing {
    fn start(scene: &Scene) -> Result<Self, String> {
        let Some(args) = scene.args() else {
            return Ok(Self::default());
        };
        let copy = std::env::temp_dir().join(format!("hootkey-scene-{}", std::process::id()));
        let copied = std::env::current_exe().and_then(|exe| std::fs::copy(exe, &copy));
        copied.map_err(|e| format!("{}: {e}", copy.display()))?;
        let mut showing = Self { child: None, copy };
        let mut child = Command::new(&showing.copy)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("the scene: {e}"))?;
        let out = child.stdout.take();
        showing.child = Some(child);
        let mut line = String::new();
        if let Some(out) = out {
            let read = BufReader::new(out).read_line(&mut line);
            read.map_err(|e| format!("the scene: {e}"))?;
        }
        if line.trim() != "shown" {
            return Err("the scene didn't show".into());
        }
        thread::sleep(SETTLE);
        Ok(showing)
    }
}

impl Drop for Showing {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(&self.copy);
        }
    }
}

/// A display's frame, and when the capture thread had it.
type Came = (MonitorId, Instant);

/// A display's capture, with what its frames changed counted.
struct Watched {
    size: (u32, u32),
    id: MonitorId,
    thread: CaptureThread,
    reader: Box<dyn PixelReader>,
    frames: Arc<Mutex<Frames>>,
}

impl Watched {
    fn counted(&self) -> Frames {
        std::mem::take(&mut *self.frames.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Opens every display. Each frame's monitor and time of arrival go to
/// `came` too.
fn open(monitors: &[Monitor], came: &Sender<Came>) -> Result<Vec<Watched>, String> {
    let capture = MacCapture::new(monitors.to_vec());
    let one = |m: &Monitor| {
        let stream: Box<dyn MonitorStream> = capture.open(m.id).map_err(|e| e.to_string())?;
        let reader = stream.reader().map_err(|e| e.to_string())?;
        let frames: Arc<Mutex<Frames>> = Arc::default();
        let (count, came) = (frames.clone(), came.clone());
        let thread = CaptureThread::spawn(stream, WAIT, move |f| {
            let late = (Timestamp::now().0 as f64 - f.presented_at.0 as f64) / 1e6;
            let mut count = count.lock().unwrap_or_else(PoisonError::into_inner);
            count.add(f.dirty, late);
            let _ = came.send((f.monitor, Instant::now()));
        });
        Ok(Watched {
            size: points(m),
            id: m.id,
            thread: thread.map_err(|e| e.to_string())?,
            reader,
            frames,
        })
    };
    monitors.iter().map(one).collect()
}

/// When each display's first frame came.
fn first_frames(displays: &[Watched], came: &Receiver<Came>) -> Result<Vec<Instant>, String> {
    let mut first: Vec<Option<Instant>> = vec![None; displays.len()];
    let deadline = Instant::now() + FIRST_FRAME;
    while first.contains(&None) {
        let left = deadline.saturating_duration_since(Instant::now());
        let (id, at) = came
            .recv_timeout(left)
            .map_err(|_| "a display sent no frame")?;
        if let Some(i) = displays.iter().position(|d| d.id == id) {
            first[i].get_or_insert(at);
        }
    }
    Ok(first.into_iter().flatten().collect())
}

/// Opens every display and waits for its first frame.
fn opened(monitors: &[Monitor]) -> Result<(Vec<Watched>, Receiver<Came>), String> {
    let (sender, came) = mpsc::channel();
    let displays = open(monitors, &sender)?;
    first_frames(&displays, &came)?;
    Ok((displays, came))
}

fn check(monitors: &[Monitor]) -> Result<(), String> {
    let _scene = Showing::start(&Scene::Patch)?;
    let (mut displays, _came) = opened(monitors)?;
    for d in &displays {
        println!("display {}: {}×{} points", d.id.0, d.size.0, d.size.1);
    }
    let main = displays.first_mut().ok_or("no display")?;
    let ours = Rect::at(PAGE_AT.0, PAGE_AT.1, 200, 200);
    let mut out = PixelBuffer::default();
    let read = main.reader.read(&[ours], &mut out);
    read.map_err(|e| e.to_string())?;
    let px = out.get(0).ok_or("nothing read")?.bgra.as_chunks::<4>().0;
    let near = |p: &[u8; 4], c: [f64; 3]| {
        let want = [c[2], c[1], c[0]].map(|v| v * 255.0);
        p.iter()
            .zip(want)
            .all(|(a, b)| (f64::from(*a) - b).abs() < 12.0)
    };
    let (mut own, mut scene, mut other) = (0, 0, Vec::new());
    for (i, p) in px.iter().enumerate() {
        match (near(p, MAGENTA), near(p, GREY)) {
            (true, _) => own += 1,
            (_, true) => scene += 1,
            _ => other.push(Rect::at(i as i32 % 200, i as i32 / 200, 1, 1)),
        }
    }
    println!("where our own window is, pixels that show it: {own}, the scene behind it: {scene}");
    if let Some(at) = around(&other) {
        println!(
            "something else: {} pixels, within {at:?} of it",
            other.len()
        );
    }
    // Its edges may be mixed with the scene behind it.
    if own * 10 < px.len() * 9 {
        return Err("our own window isn't in the image, or something covers it".into());
    }
    Ok(())
}

fn frames(monitors: &[Monitor], scene: &Scene, seconds: u64) -> Result<(), String> {
    let _scene = Showing::start(scene)?;
    let (displays, _came) = opened(monitors)?;
    for d in &displays {
        d.counted();
    }
    let t0 = Instant::now();
    thread::sleep(Duration::from_secs(seconds));
    println!(
        "| Display | Frames a minute | Rects a minute | Rects a frame | Share of the display a frame | Late, ms p50 / p95 / max |\n| --- | --- | --- | --- | --- | --- |"
    );
    for d in &displays {
        let row = d.counted().row(t0.elapsed().as_secs_f64(), d.size);
        println!("| {}×{} | {row} |", d.size.0, d.size.1);
    }
    Ok(())
}

fn reads(monitors: &[Monitor], scene: &Scene, n: usize) -> Result<(), String> {
    let _scene = Showing::start(scene)?;
    let (mut displays, _came) = opened(monitors)?;
    let mut random = Random(11);
    println!(
        "| Display | 1 tile, ms p50 / p95 / max | 16 tiles | The whole display |\n| --- | --- | --- | --- |"
    );
    for d in &mut displays {
        let mut out = PixelBuffer::default();
        let all = [Rect::at(0, 0, d.size.0, d.size.1)];
        // The buffer's own growth isn't counted.
        d.reader.read(&all, &mut out).map_err(|e| e.to_string())?;
        let mut took: [Vec<f64>; 3] = Default::default();
        // A random order, so that no size always follows another.
        let mut order: Vec<usize> = (0..3 * n).map(|i| i % 3).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, random.below(i as u32 + 1) as usize);
        }
        for size in order {
            let at = Point::at(random.below(d.size.0) as i32, random.below(d.size.1) as i32);
            let areas = match size {
                0 => nearest_tiles(d.size, at, 1)?,
                1 => nearest_tiles(d.size, at, 16)?,
                _ => all.to_vec(),
            };
            let t = Instant::now();
            let read = d.reader.read(&areas, &mut out);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            read.map_err(|e| e.to_string())?;
            if out.len() != areas.len() {
                return Err(format!("{} of {} areas read", out.len(), areas.len()));
            }
            took[size].push(ms);
            thread::sleep(Duration::from_millis(150 + u64::from(random.below(100))));
        }
        let [one, sixteen, whole] = took.map(|t| times(&t));
        println!(
            "| {}×{} | {one} | {sixteen} | {whole} |",
            d.size.0, d.size.1
        );
    }
    Ok(())
}

/// From asking for a display to its first frame on the capture thread: each
/// display alone, then all at once, as Hootkey opens them at the hotkey.
fn opens(monitors: &[Monitor], scene: &Scene, n: usize) -> Result<(), String> {
    let _scene = Showing::start(scene)?;
    println!(
        "| Display | Opened | After a park, ms p50 / p95 / max | A new stream |\n| --- | --- | --- | --- |"
    );
    for m in monitors {
        opens_of(std::slice::from_ref(m), "alone", n)?;
    }
    if monitors.len() > 1 {
        opens_of(monitors, "together", n)?;
    }
    Ok(())
}

/// [`opens`] with `monitors` opened at the same moment.
fn opens_of(monitors: &[Monitor], how: &str, n: usize) -> Result<(), String> {
    let mut kept = vec![Vec::new(); monitors.len()];
    let mut new = vec![Vec::new(); monitors.len()];
    let ms = |from: Instant, to: Instant| to.duration_since(from).as_secs_f64() * 1e3;
    {
        let (displays, came) = opened(monitors)?;
        for _ in 0..n {
            for d in &displays {
                d.thread.switch().set(Capture::Parked);
            }
            thread::sleep(Duration::from_secs(1));
            while came.try_recv().is_ok() {}
            let asked = Instant::now();
            for d in &displays {
                d.thread.switch().set(Capture::Open);
            }
            for (took, at) in kept.iter_mut().zip(first_frames(&displays, &came)?) {
                took.push(ms(asked, at));
            }
            thread::sleep(Duration::from_millis(300));
        }
    }
    for _ in 0..n {
        thread::sleep(Duration::from_secs(1));
        let (sender, came) = mpsc::channel();
        let asked = Instant::now();
        let displays = open(monitors, &sender)?;
        for (took, at) in new.iter_mut().zip(first_frames(&displays, &came)?) {
            took.push(ms(asked, at));
        }
    }
    for ((m, kept), new) in monitors.iter().zip(&kept).zip(&new) {
        let (w, h) = points(m);
        println!("| {w}×{h} | {how} | {} | {} |", times(kept), times(new));
    }
    Ok(())
}

fn pages(monitors: &[Monitor], renders: &Path, out: &Path) -> Result<(), String> {
    let main = monitors.first().ok_or("no display")?;
    if main.px_per_global != 2.0 {
        return Err("the pages are rendered for a 2× display, and the main one isn't".into());
    }
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut raws: Vec<Raw> = Vec::new();
    for page in PAGES {
        let png = renders.join(format!("{page}.png"));
        let rendered = load(&png)?;
        let raw = fixtures::load_raw(&renders.join(format!("{page}.json")))?.at_points();
        let _scene = Showing::start(&Scene::Page(png))?;
        let (mut displays, _came) = opened(&monitors[..1])?;
        let display = displays.first_mut().ok_or("no display")?;
        let area = Rect::at(PAGE_AT.0, PAGE_AT.1, raw.width, raw.height);
        let mut read = PixelBuffer::default();
        let done = display.reader.read(&[area], &mut read);
        done.map_err(|e| e.to_string())?;
        let got = read.get(0).filter(|p| p.area == area);
        let got = Bgra {
            w: raw.width as usize,
            h: raw.height as usize,
            px: got
                .ok_or("the page isn't all on the display")?
                .bgra
                .to_vec(),
        };
        let off = share_off(&rendered, &got).ok_or("the render isn't 2× the page's size")?;
        println!(
            "{page}: {:.3}% of its pixels are off the render",
            off * 100.0
        );
        // Something else may be over the page, and only ours may be saved.
        if off > MOST_OFF {
            return Err(format!(
                "{page}: not only the page was on screen; nothing saved"
            ));
        }
        let name = fixtures::file_name(&raw);
        save_rgb(&out.join(name), got.w, got.h, &got.to_rgb())?;
        raws.push(raw);
    }
    coco::save(&out.join(run::ANNOTATIONS), &fixtures::dataset(&raws)?)
}

/// The most of a captured page that may differ from its render.
const MOST_OFF: f64 = 0.001;

/// How far a captured pixel may be outside the range of the render's pixels
/// around it, in each channel.
const SPREAD: u8 = 24;

/// The share of `got`'s pixels that `render`, the same page at 2×, doesn't
/// explain. A captured pixel is made of the render's pixels under it and a
/// pixel around them, by a filter of the window server's that is sharper
/// than their average, so each channel has to be within their range, give
/// or take [`SPREAD`]. `None` if the sizes don't match.
fn share_off(render: &Bgra, got: &Bgra) -> Option<f64> {
    if (render.w, render.h) != (got.w * 2, got.h * 2) {
        return None;
    }
    let off = |i: usize, p: &[u8; 4]| {
        let (x, y) = (i % got.w * 2, i / got.w * 2);
        let (mut low, mut high) = ([u8::MAX; 3], [0; 3]);
        for y in y.saturating_sub(1)..(y + 3).min(render.h) {
            for x in x.saturating_sub(1)..(x + 3).min(render.w) {
                let at = (y * render.w + x) * 4;
                for (c, v) in render.px[at..at + 3].iter().enumerate() {
                    low[c] = low[c].min(*v);
                    high[c] = high[c].max(*v);
                }
            }
        }
        (0..3)
            .any(|c| p[c] < low[c].saturating_sub(SPREAD) || p[c] > high[c].saturating_add(SPREAD))
    };
    let px = got.px.as_chunks::<4>().0;
    let n = px.iter().enumerate().filter(|(i, p)| off(*i, p)).count();
    Some(n as f64 / px.len().max(1) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: usize, h: usize, v: u8) -> Bgra {
        Bgra {
            w,
            h,
            px: vec![v; w * h * 4],
        }
    }

    #[test]
    fn a_pixel_of_something_else_is_off_the_render() {
        let render = flat(8, 8, 100);
        let mut got = flat(4, 4, 110);
        assert_eq!(share_off(&render, &got), Some(0.0));
        got.px[5] = 200;
        assert_eq!(share_off(&render, &got), Some(1.0 / 16.0));
        assert_eq!(share_off(&render, &flat(8, 8, 100)), None);
    }

    #[test]
    fn a_scene_is_shown_by_this_program() {
        assert_eq!(Scene::AsIs.args(), None);
        let args = Scene::Scroll("a.png".into()).args().unwrap();
        assert_eq!(
            args,
            ["capture", "show", "--scene", "scroll", "--image", "a.png"]
        );
    }
}
