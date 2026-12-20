// SPDX-License-Identifier: GPL-3.0-or-later
//! The dots and the banner: small panels over everything that take no mouse
//! and no focus. One dot panel for each display, so none moves between them.

use std::cell::RefCell;
use std::sync::mpsc;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSScreen, NSScreenSaverWindowLevel, NSView,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, CATextLayer, CATransaction, kCAAlignmentCenter};

use crate::log::now_ns;
use crate::order::Rect;

/// The dot's width, points: 9 mm on the user's larger display.
const DOT: f64 = 44.0;
const BANNER: [f64; 2] = [900.0, 230.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    /// What it is, not its model's name.
    pub name: &'static str,
    /// In points.
    pub rect: Rect,
    /// The one with the menu bar, where the banner goes.
    pub main: bool,
}

struct Stage {
    dots: Vec<Retained<NSPanel>>,
    banner: Retained<NSPanel>,
    text: Retained<CATextLayer>,
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

/// Runs `f` on the main thread and waits for it.
pub fn on_main<R: Send + 'static>(
    f: impl FnOnce(MainThreadMarker) -> R + Send + 'static,
) -> Result<R, String> {
    let (sender, receiver) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = sender.send(f(mtm));
        }
    });
    let gone = |_| "the main thread is gone".to_string();
    receiver.recv().map_err(gone)
}

fn with<R: Send + 'static>(f: impl FnOnce(&Stage) -> R + Send + 'static) -> Result<R, String> {
    on_main(move |_| {
        STAGE.with_borrow(|s| {
            let s = s.as_ref()?;
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            let r = f(s);
            CATransaction::commit();
            // Now, not when the run loop next turns.
            CATransaction::flush();
            Some(r)
        })
    })?
    .ok_or_else(|| "no stage".into())
}

/// The displays from left to right, and the main one's height, from which
/// AppKit's heights are turned round: it counts them from below.
fn look(mtm: MainThreadMarker) -> (Vec<Display>, f64) {
    let screens = NSScreen::screens(mtm);
    // The first is the one with the menu bar.
    let high = screens.iter().next().map_or(0.0, |s| s.frame().size.height);
    let mut all: Vec<Display> = screens
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let f = s.frame();
            let top = high - f.origin.y - f.size.height;
            Display {
                name: if i == 0 { "main" } else { "other" },
                rect: [
                    f.origin.x,
                    top,
                    f.origin.x + f.size.width,
                    top + f.size.height,
                ],
                main: i == 0,
            }
        })
        .collect();
    all.sort_by(|a, b| {
        a.rect[0]
            .total_cmp(&b.rect[0])
            .then(a.rect[1].total_cmp(&b.rect[1]))
    });
    (all, high)
}

/// What is connected now, and where.
pub fn displays() -> Result<Vec<Display>, String> {
    on_main(|mtm| look(mtm).0)
}

/// A frame in AppKit's coordinates round a point in ours.
fn round(at: [f64; 2], size: [f64; 2], high: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(at[0] - size[0] / 2.0, high - at[1] - size[1] / 2.0),
        NSSize::new(size[0], size[1]),
    )
}

fn color(r: f64, g: f64, b: f64, a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

fn panel(frame: NSRect, layer: &CALayer, unseen: bool, mtm: MainThreadMarker) -> Retained<NSPanel> {
    let window = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        frame,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the panel is kept in a Retained, so closing must not free it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setLevel(NSScreenSaverWindowLevel);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setIgnoresMouseEvents(true);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setHidesOnDeactivate(false);
    if unseen {
        window.setAlphaValue(0.0);
    }
    let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
    // The layer first, so that the view hosts it and never draws.
    view.setLayer(Some(layer));
    view.setWantsLayer(true);
    window.setContentView(Some(&view));
    window
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

/// Red with a white middle, to look at.
fn dot() -> Retained<CALayer> {
    let (red, white) = (CALayer::new(), CALayer::new());
    red.setFrame(rect(0.0, 0.0, DOT, DOT));
    red.setCornerRadius(DOT / 2.0);
    red.setBackgroundColor(Some(&color(0.88, 0.13, 0.0, 1.0).CGColor()));
    let m = DOT / 2.0 - 5.0;
    white.setFrame(rect(m, m, 10.0, 10.0));
    white.setCornerRadius(5.0);
    white.setBackgroundColor(Some(&NSColor::whiteColor().CGColor()));
    red.addSublayer(&white);
    red
}

fn banner(scale: f64) -> (Retained<CALayer>, Retained<CATextLayer>) {
    let [w, h] = BANNER;
    let (back, text) = (CALayer::new(), CATextLayer::new());
    back.setFrame(rect(0.0, 0.0, w, h));
    back.setCornerRadius(16.0);
    back.setBackgroundColor(Some(&color(0.13, 0.13, 0.19, 0.96).CGColor()));
    text.setFrame(rect(24.0, 20.0, w - 48.0, h - 40.0));
    text.setContentsScale(scale);
    text.setFontSize(28.0);
    text.setWrapped(true);
    text.setForegroundColor(Some(&NSColor::whiteColor().CGColor()));
    // SAFETY: a constant.
    text.setAlignmentMode(unsafe { kCAAlignmentCenter });
    back.addSublayer(&text);
    (back, text)
}

/// Makes the panels for what is connected now. `unseen` ones are there, but
/// clear: to try a pass without disturbing anyone.
pub fn build(unseen: bool) -> Result<Vec<Display>, String> {
    on_main(move |mtm| {
        let (all, high) = look(mtm);
        let main = all.iter().find(|d| d.main).ok_or("no displays")?;
        let [l, t, r, b] = main.rect;
        let scale = NSScreen::screens(mtm)
            .iter()
            .next()
            .map_or(2.0, |s| s.backingScaleFactor());
        let (back, text) = banner(scale);
        let middle = [f64::midpoint(l, r), f64::midpoint(t, b)];
        let stage = Stage {
            dots: all
                .iter()
                .map(|d| {
                    let at = [d.rect[0] + DOT, d.rect[1] + DOT];
                    panel(round(at, [DOT, DOT], high), &dot(), unseen, mtm)
                })
                .collect(),
            banner: panel(round(middle, BANNER, high), &back, unseen, mtm),
            text,
        };
        STAGE.set(Some(stage));
        Ok(all)
    })?
}

/// Shows the dot at `at` on display `i`, and no other. Gives the time when
/// the change was handed to the window server; when the display lit isn't
/// measured.
pub fn show_dot(i: usize, at: [f64; 2]) -> Result<u64, String> {
    with(move |s| {
        let high = MainThreadMarker::new().map_or(0.0, |mtm| look(mtm).1);
        for (k, p) in s.dots.iter().enumerate() {
            if k == i {
                p.setFrame_display(round(at, [DOT, DOT], high), true);
                p.orderFrontRegardless();
            } else {
                p.orderOut(None);
            }
        }
    })?;
    Ok(now_ns())
}

pub fn hide_dot() -> Result<(), String> {
    with(|s| s.dots.iter().for_each(|p| p.orderOut(None)))
}

pub fn show_banner(lines: String) -> Result<(), String> {
    with(move |s| {
        // SAFETY: a string is one of the types it takes.
        unsafe { s.text.setString(Some(&NSString::from_str(&lines))) };
        s.banner.orderFrontRegardless();
    })
}

pub fn hide_banner() -> Result<(), String> {
    with(|s| s.banner.orderOut(None))
}

/// Where the panels on screen really are, in our coordinates, whether any
/// takes the mouse or the keys, and which app is in front, for the checks.
pub fn really() -> Result<serde_json::Value, String> {
    with(|s| {
        let high = MainThreadMarker::new().map_or(0.0, |mtm| look(mtm).1);
        let panels: Vec<_> = s.dots.iter().chain([&s.banner]).collect();
        let at = |p: &NSPanel| {
            let f = p.frame();
            let middle = f.origin.x + f.size.width / 2.0;
            [middle, high - f.origin.y - f.size.height / 2.0]
        };
        serde_json::json!({
            "seen": panels.iter().filter(|p| p.isVisible()).map(|p| at(p)).collect::<Vec<_>>(),
            "mouse": panels.iter().any(|p| !p.ignoresMouseEvents()),
            "key": panels.iter().any(|p| p.isKeyWindow() || p.isMainWindow()),
            "front": NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map_or(0, |a| a.processIdentifier()),
        })
    })
}

/// Draws the banner and a dot, and nothing else, into a picture: its width
/// and height, and its pixels as RGBA from the top.
pub fn picture(lines: String) -> Result<(usize, usize, Vec<u8>), String> {
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo};
    with(move |s| {
        // SAFETY: as in `show_banner`.
        unsafe { s.text.setString(Some(&NSString::from_str(&lines))) };
        s.text.displayIfNeeded();
        let (w, h) = (BANNER[0] as usize, BANNER[1] as usize + DOT as usize + 10);
        let mut px = vec![0u8; w * h * 4];
        let space = CGColorSpace::new_device_rgb();
        // SAFETY: `px` has `h` rows of `w` RGBA pixels and outlives the context.
        let ctx = unsafe {
            CGBitmapContextCreate(
                px.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                space.as_deref(),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        };
        let Some(ctx) = ctx else {
            return (0, 0, Vec::new());
        };
        if let Some(l) = s.banner.contentView().and_then(|v| v.layer()) {
            l.renderInContext(&ctx);
        }
        CGContext::translate_ctm(Some(&ctx), 20.0, BANNER[1] + 5.0);
        dot().renderInContext(&ctx);
        drop(ctx);
        (w, h, px)
    })
}
