// SPDX-License-Identifier: GPL-3.0-or-later
//! Taking a corpus run on the Mac: list what Hootkey's provider would walk,
//! walk it as its worker does (`hootkey_a11y::mac::inspect`), then take
//! each display's screenshot through ScreenCaptureKit at the display's
//! points, as Hootkey's capture reads it (D-050). Sends no input and moves
//! no window. It switches on the trees of the apps it is asked to wake, as
//! Hootkey does (D-030), and that lasts until those apps quit.
//!
//! The images are in points, so each is 96 dpi to the bench: one image
//! pixel per logical one, the scale Hootkey's vision runs at on the Mac.
//!
//! It needs Accessibility and Screen Recording for the app it runs in. A
//! program started from a terminal gets the terminal's, so this runs as
//! `hootkey-bench.app` (`scripts/mac-build.sh --bundle`), started with
//! `open`.

#![allow(unsafe_code, reason = "ScreenCaptureKit and Core Graphics calls")]

use std::collections::HashSet;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use block2::RcBlock;
use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::mac::inspect::{self, Found, What};
use hootkey_a11y::visibility::visible_windows;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
    kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent,
    SCStreamConfiguration,
};

use super::{Monitor, Walked, control_type_of};
use crate::coco::Dataset;
use crate::image::Bgra;

#[derive(Clone, Debug)]
pub struct Options {
    pub label: String,
    pub timeout_ms: u64,
    /// Rounds over every window. Chromium and Electron return a skeleton to
    /// the first query (D-013), so at least two.
    pub walks: usize,
    /// Apps whose trees are switched on when a walk finds no web area in
    /// them, by bundle identifier, as Hootkey's `Config::wake`.
    pub wake: Vec<String>,
}

/// How long an app's tree may take to come up after it is switched on:
/// 1–3 s the first time (D-030).
const AFTER_WAKE: Duration = Duration::from_secs(3);

/// How long a completion handler may take.
const ANSWER: Duration = Duration::from_secs(10);

/// `kCVPixelFormatType_32BGRA`, `'BGRA'`.
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

/// Lets a framework object cross a channel from its completion handler.
struct Sent<T>(T);

// SAFETY: the content is only used by the thread that waits for it.
unsafe impl<T> Send for Sent<T> {}

fn describe(e: &NSError) -> String {
    format!("{} ({} {})", e.localizedDescription(), e.domain(), e.code())
}

/// A display as ScreenCaptureKit lists it, in global points.
struct Display {
    rect: ScreenRect,
    main: bool,
    sc: Retained<SCDisplay>,
}

fn content() -> Result<Retained<SCShareableContent>, String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: both are null or valid for the length of the call.
            let result = unsafe {
                Retained::retain(content)
                    .ok_or_else(|| error.as_ref().map_or("no content".into(), describe))
            };
            let _ = sender.send(Sent(result));
        },
    );
    // SAFETY: the handler only uses what it is passed.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, true, &handler,
        );
    }
    let Sent(result) = receiver
        .recv_timeout(ANSWER)
        .map_err(|_| "no answer about what can be captured")?;
    result
}

/// Every display, left to right.
fn displays() -> Result<Vec<Display>, String> {
    let content = content()?;
    // SAFETY: plain getters on content kept alive here.
    let list = unsafe { content.displays() };
    let mut out: Vec<Display> = list
        .iter()
        .map(|d| {
            // SAFETY: a plain getter.
            let f = unsafe { d.frame() };
            let rect = ScreenRect::new(
                f.origin.x.round() as i32,
                f.origin.y.round() as i32,
                (f.origin.x + f.size.width).round() as i32,
                (f.origin.y + f.size.height).round() as i32,
            );
            Display {
                main: rect.left == 0 && rect.top == 0,
                rect,
                sc: d,
            }
        })
        .collect();
    out.sort_by_key(|d| (d.rect.left, d.rect.top));
    Ok(out)
}

/// A display's pixels at its points, BGRA, top row first, without the
/// cursor: drawn into a buffer of our own, whatever the image's layout.
fn screenshot(d: &Display) -> Result<Bgra, String> {
    let (w, h) = (d.rect.width() as usize, d.rect.height() as usize);
    // SAFETY: an initialiser with objects that outlive the call, and
    // setters with plain values and a CFString constant.
    let (filter, config) = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &d.sc,
            &NSArray::new(),
        );
        let config = SCStreamConfiguration::new();
        config.setWidth(w);
        config.setHeight(h);
        config.setCaptureResolution(SCCaptureResolutionType::Nominal);
        config.setPixelFormat(BGRA);
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setShowsCursor(false);
        (filter, config)
    };
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        // SAFETY: both are null or valid for the length of the call.
        let result = unsafe {
            match NonNull::new(image) {
                Some(i) => Ok(CFRetained::retain(i)),
                None => Err(error.as_ref().map_or("no image".into(), describe)),
            }
        };
        let _ = sender.send(Sent(result));
    });
    // SAFETY: the handler only uses what it is passed.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&handler),
        );
    }
    let Sent(image) = receiver.recv_timeout(ANSWER).map_err(|_| "no screenshot")?;
    let image = image?;
    let mut px = vec![0u8; w * h * 4];
    // SAFETY: a CFString constant.
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
    // SAFETY: the buffer holds `h` rows of `w * 4` bytes and outlives the
    // context, which is dropped below.
    let ctx = unsafe {
        CGBitmapContextCreate(
            px.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            srgb.as_deref(),
            info,
        )
    }
    .ok_or("no bitmap context")?;
    let rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: w as f64,
            height: h as f64,
        },
    };
    CGContext::draw_image(Some(&ctx), rect, Some(&image));
    drop(ctx);
    // Skipped, so whatever the context left.
    for p in px.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    Ok(Bgra { w, h, px })
}

/// What the walks give a window: its newest good walk, and how the last
/// one ended.
#[derive(Default)]
struct Kept {
    found: Option<Found>,
    outcome: String,
}

impl Kept {
    fn take(&mut self, r: Result<Found, String>) {
        match r {
            Ok(f) => {
                self.outcome = if f.truncated { "truncated" } else { "ok" }.into();
                self.found = Some(f);
            }
            Err(e) => self.outcome = e,
        }
    }
}

fn union(rects: impl Iterator<Item = ScreenRect>) -> ScreenRect {
    rects
        .reduce(|a, b| {
            ScreenRect::new(
                a.left.min(b.left),
                a.top.min(b.top),
                a.right.max(b.right),
                a.bottom.max(b.bottom),
            )
        })
        .unwrap_or_default()
}

/// The visible windows, topmost first, with the Dock at its items' area
/// rather than its window, which covers its display; the Dock is left out
/// when nothing of it was found.
fn visible(
    all: &[inspect::Window],
    dock: Option<ScreenRect>,
    monitors: &[ScreenRect],
) -> Vec<(inspect::Window, ScreenRect)> {
    let placed: Vec<(inspect::Window, ScreenRect)> = all
        .iter()
        .filter_map(|w| match w.what {
            What::Dock => dock.map(|r| (w.clone(), r)),
            _ => Some((w.clone(), w.rect)),
        })
        .collect();
    let rects: Vec<ScreenRect> = placed.iter().map(|(_, r)| *r).collect();
    placed
        .into_iter()
        .zip(visible_windows(&rects, monitors))
        .filter_map(|(w, v)| v.then_some(w))
        .collect()
}

fn walk_error(e: inspect::WalkError) -> String {
    format!("{e:?}").to_lowercase()
}

/// One run: the annotations and each display's pixels.
pub fn take(opts: &Options) -> Result<(Dataset, Vec<Bgra>), String> {
    // Both asked for at once, so that one visit to System Settings does.
    let mut missing = Vec::new();
    if !inspect::ask_for_trust() {
        missing.push("Accessibility");
    }
    if !CGPreflightScreenCaptureAccess() {
        CGRequestScreenCaptureAccess();
        missing.push("Screen & System Audio Recording");
    }
    if !missing.is_empty() {
        return Err(format!(
            "this app isn't allowed under {}; it is listed there now, under Privacy & \
             Security, to be switched on",
            missing.join(" and ")
        ));
    }
    inspect::set_timeout(Duration::from_millis(opts.timeout_ms));
    let limits = inspect::limits();
    let displays = displays()?;
    let monitors: Vec<Monitor> = displays
        .iter()
        .map(|d| Monitor {
            rect: d.rect,
            dpi: 96,
            primary: d.main,
        })
        .collect();
    let mons: Vec<ScreenRect> = monitors.iter().map(|m| m.rect).collect();
    let everywhere = union(mons.iter().copied());

    let listed = inspect::windows();
    // The Dock first: what it covers is its items' area, from its walk.
    let mut dock = Kept::default();
    if let Some(d) = listed.iter().find(|w| w.what == What::Dock) {
        dock.take(inspect::walk(d, everywhere, limits).map_err(walk_error));
    }
    let dock_area = dock.found.as_ref().and_then(|f| f.area);
    let shown = visible(&listed, dock_area, &mons);
    eprintln!(
        "{} displays, {} windows listed, {} visible",
        displays.len(),
        listed.len(),
        shown.len()
    );
    let strips: Vec<ScreenRect> = shown
        .iter()
        .filter(|(w, _)| w.what == What::MenuBar)
        .map(|(_, r)| *r)
        .collect();
    // The menu bar's app, should this process be the focused one.
    let front_pid = shown
        .iter()
        .find(|(w, _)| w.what == What::Window && w.layer == 0)
        .map(|(w, _)| w.pid);
    let mut kept: Vec<Kept> = shown.iter().map(|_| Kept::default()).collect();
    let mut woken: HashSet<i32> = HashSet::new();
    let mut round = 0;
    let mut rounds = opts.walks.max(1);
    while round < rounds {
        let t = Instant::now();
        let mut bars = inspect::menu_bar(&strips, everywhere, limits, front_pid).into_iter();
        for ((w, _), k) in shown.iter().zip(kept.iter_mut()) {
            match w.what {
                What::MenuBar => {
                    if let Some(f) = bars.next() {
                        k.take(Ok(f));
                    }
                }
                What::Dock if round == 0 => {
                    k.found.clone_from(&dock.found);
                    k.outcome.clone_from(&dock.outcome);
                }
                _ => k.take(inspect::walk(w, everywhere, limits).map_err(walk_error)),
            }
        }
        eprintln!(
            "walk round {round}: {:.0} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        // Trees to switch on, as the worker does after a walk that found no
        // web area.
        let mut woke = false;
        for ((w, _), k) in shown.iter().zip(&kept) {
            let no_page = k.found.as_ref().is_some_and(|f| !f.web_area);
            if w.what != What::Window || !no_page || woken.contains(&w.pid) {
                continue;
            }
            if inspect::bundle_id(w.pid).is_some_and(|id| opts.wake.contains(&id)) {
                let r = inspect::wake(w.pid);
                eprintln!(
                    "switched {}'s tree on: enhanced {}, status {}",
                    w.exe, r.enhanced, r.status
                );
                woken.insert(w.pid);
                woke = true;
            }
        }
        round += 1;
        if woke {
            std::thread::sleep(AFTER_WAKE);
            rounds = rounds.max(round + 1);
        }
    }

    let t = Instant::now();
    let shots = displays
        .iter()
        .map(screenshot)
        .collect::<Result<Vec<_>, _>>()?;
    eprintln!("screenshots: {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    let after = inspect::windows();
    let key = |w: &inspect::Window| (w.id, w.rect);
    let same =
        after.iter().map(key).collect::<Vec<_>>() == listed.iter().map(key).collect::<Vec<_>>();

    let front = shown
        .iter()
        .position(|(w, _)| w.what == What::Window && w.layer == 0);
    let walked: Vec<Walked> = shown
        .iter()
        .zip(kept)
        .enumerate()
        .map(|(i, ((w, rect), k))| {
            let found = k.found.unwrap_or_default();
            let class = match w.what {
                What::Window => found.subrole.clone().unwrap_or_else(|| "window".into()),
                What::Menu => "menu".into(),
                What::MenuBar => "menu_bar".into(),
                What::Dock => "dock".into(),
            };
            Walked {
                exe: w.exe.clone(),
                class,
                rect: *rect,
                foreground: front == Some(i),
                outcome: if k.outcome.is_empty() {
                    "not walked".into()
                } else {
                    k.outcome
                },
                control_types: found.raw.iter().map(|e| control_type_of(e.kind)).collect(),
                roles: found.roles,
                elements: found.raw,
            }
        })
        .collect();
    let unix_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut ds = super::dataset(&opts.label, unix_time, !same, &monitors, &walked);
    ds.info.description.push_str(
        " Mac: images and boxes at the displays' points, as Hootkey's capture reads them (D-050).",
    );
    Ok((ds, shots))
}
