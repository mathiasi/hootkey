// SPDX-License-Identifier: GPL-3.0-or-later
//! The window list, and the spike's own windows: an image shown at the
//! display's 2×, for the points-or-pixels check. AppKit runs on the main
//! thread; other threads reach it through `on_main`.

use std::cell::RefCell;
use std::ptr;
use std::sync::mpsc;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSScreen, NSView, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{
    CFArray, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGWindowListCopyWindowInfo, CGWindowListOption, kCGColorSpaceSRGB,
    kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowOwnerName,
    kCGWindowOwnerPID,
};
use objc2_quartz_core::{CALayer, CATextLayer, CATransaction};

use crate::sck::R;

/// Runs `f` on the main thread and waits for it.
pub fn on_main<T: Send + 'static>(
    f: impl FnOnce(MainThreadMarker) -> T + Send + 'static,
) -> Result<T, String> {
    let (sender, receiver) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            let _ = sender.send(f(mtm));
        }
    });
    receiver
        .recv()
        .map_err(|_| "the main thread is gone".into())
}

#[derive(Clone, Debug)]
pub struct Listed {
    pub pid: i32,
    pub owner: String,
    pub layer: i64,
    pub alpha: f64,
    /// Global points, top-left origin.
    pub frame: R,
    /// The title: never logged, only read for our own pages' windows.
    pub title: Option<String>,
}

/// The on-screen windows, topmost first. Owners are executable names.
pub fn windows() -> Vec<Listed> {
    let option = CGWindowListOption::OptionOnScreenOnly;
    let Some(list) = CGWindowListCopyWindowInfo(option, 0) else {
        return Vec::new();
    };
    // SAFETY: documented as an array of dictionaries with CFString keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    // SAFETY: CoreGraphics' window list keys, constant for the process.
    let (k_pid, k_owner, k_layer, k_bounds, k_alpha, k_name) = unsafe {
        (
            kCGWindowOwnerPID,
            kCGWindowOwnerName,
            kCGWindowLayer,
            kCGWindowBounds,
            kCGWindowAlpha,
            kCGWindowName,
        )
    };
    let num = |d: &CFDictionary<CFString, CFType>, k: &CFString| {
        d.get(k)?.downcast_ref::<CFNumber>()?.as_f64()
    };
    let edges = ["X", "Y", "Width", "Height"].map(CFString::from_static_str);
    let mut out = Vec::new();
    for d in list.iter() {
        let (Some(pid), Some(layer)) = (num(&d, k_pid), num(&d, k_layer)) else {
            continue;
        };
        let owner = d
            .get(k_owner)
            .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string))
            .unwrap_or_default();
        let Some(b) = d.get(k_bounds) else { continue };
        let Some(b) = b.downcast_ref::<CFDictionary>() else {
            continue;
        };
        // SAFETY: the bounds are a dictionary with CFString keys.
        let b = unsafe { &*ptr::from_ref(b).cast::<CFDictionary<CFString, CFType>>() };
        let [x, y, w, h] = edges.each_ref().map(|k| num(b, k).unwrap_or(0.0));
        out.push(Listed {
            pid: pid as i32,
            owner,
            layer: layer as i64,
            alpha: num(&d, k_alpha).unwrap_or(1.0),
            frame: R::new(x, y, w, h),
            title: d
                .get(k_name)
                .and_then(|v| v.downcast_ref::<CFString>().map(ToString::to_string)),
        });
    }
    out
}

/// A BGRA image as a `CGImage` in sRGB.
pub fn image(bgra: &[u8], w: usize, h: usize, stride: usize) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(bgra);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: a constant of the framework's.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info =
        CGBitmapInfo(CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0);
    // SAFETY: the provider holds `stride * h` bytes; no decode array.
    unsafe {
        CGImage::new(
            w,
            h,
            8,
            32,
            stride,
            Some(&space),
            info,
            Some(&provider),
            ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

thread_local! {
    static SHOWN: RefCell<Vec<Retained<NSPanel>>> = const { RefCell::new(Vec::new()) };
}

/// AppKit's frame, bottom-left origin, for a global top-left frame.
fn appkit_frame(mtm: MainThreadMarker, f: R) -> CGRect {
    let screens = NSScreen::screens(mtm);
    let top = screens.iter().next().map_or(0.0, |s| s.frame().size.height);
    CGRect {
        origin: CGPoint {
            x: f.x,
            y: top - f.y - f.h,
        },
        size: CGSize {
            width: f.w,
            height: f.h,
        },
    }
}

/// Shows `image` filling `frame` (global points) at `scale` pixels a
/// point, above other windows, never taking focus or the mouse.
pub fn show_image(image: CFRetained<CGImage>, frame: R, scale: f64) -> Result<(), String> {
    struct Img(CFRetained<CGImage>);
    // SAFETY: a CGImage is immutable.
    unsafe impl Send for Img {}
    let img = Img(image);
    on_main(move |mtm| {
        let img = img;
        let rect = appkit_frame(mtm, frame);
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let window = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: the panel is kept in a Retained.
        unsafe { window.setReleasedWhenClosed(false) };
        // Above normal windows and the menu bar (24), below Hootkey's panels.
        window.setLevel(26);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setIgnoresMouseEvents(true);
        window.setOpaque(true);
        window.setBackgroundColor(Some(&NSColor::whiteColor()));
        window.setHasShadow(false);
        window.setHidesOnDeactivate(false);
        let layer = CALayer::layer();
        layer.setFrame(CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: rect.size,
        });
        layer.setContentsScale(scale);
        // SAFETY: a CGImage is a valid layer content.
        unsafe {
            layer.setContents(Some(&*(&raw const *img.0).cast::<AnyObject>()));
        }
        let view = NSView::initWithFrame(NSView::alloc(mtm), rect);
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        window.setFrame_display(rect, true);
        window.orderFrontRegardless();
        CATransaction::flush();
        SHOWN.with_borrow_mut(|s| s.push(window));
    })
}

/// A plain grey window over each display at normal window level: apps'
/// windows go under it, Chrome windows opened later above it, and the menu
/// bar and the Dock stay. It never changes.
pub fn curtain(displays: &[crate::sck::Display]) -> Result<(), String> {
    let frames: Vec<R> = displays.iter().map(|d| d.frame).collect();
    on_main(move |mtm| {
        for f in frames {
            let rect = appkit_frame(mtm, f);
            let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
            let window = NSPanel::initWithContentRect_styleMask_backing_defer(
                NSPanel::alloc(mtm),
                rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            // SAFETY: the panel is kept in a Retained.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setLevel(0);
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.setIgnoresMouseEvents(true);
            window.setOpaque(true);
            window.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.55, 1.0)));
            window.setHasShadow(false);
            window.setHidesOnDeactivate(false);
            window.setFrame_display(rect, true);
            window.orderFrontRegardless();
            SHOWN.with_borrow_mut(|s| s.push(window));
        }
        CATransaction::flush();
    })
}

/// Takes down every image window and the curtain.
pub fn hide_images() -> Result<(), String> {
    on_main(|_| {
        SHOWN.with_borrow_mut(|s| {
            for w in s.drain(..) {
                w.orderOut(None);
                w.close();
            }
        });
        CATransaction::flush();
    })
}

thread_local! {
    static LABEL: RefCell<Option<(Retained<NSPanel>, Retained<CATextLayer>)>> = const { RefCell::new(None) };
}

/// A small label at the bottom of the main display saying `text`, for
/// whoever watches the menu bar; none if `text` is empty. It changes only
/// with the text.
pub fn label(text: &str) -> Result<(), String> {
    let text = text.to_string();
    on_main(move |mtm| {
        LABEL.with_borrow_mut(|l| {
            if text.is_empty() {
                if let Some((w, _)) = l.take() {
                    w.orderOut(None);
                    w.close();
                }
                return;
            }
            if l.is_none() {
                let screens = NSScreen::screens(mtm);
                let Some(main) = screens.iter().next() else {
                    return;
                };
                let f = main.frame();
                let rect = CGRect {
                    origin: CGPoint {
                        x: f.origin.x + f.size.width / 2.0 - 160.0,
                        y: f.origin.y + 90.0,
                    },
                    size: CGSize {
                        width: 320.0,
                        height: 44.0,
                    },
                };
                let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
                let window = NSPanel::initWithContentRect_styleMask_backing_defer(
                    NSPanel::alloc(mtm),
                    rect,
                    style,
                    NSBackingStoreType::Buffered,
                    false,
                );
                // SAFETY: the panel is kept in a Retained.
                unsafe { window.setReleasedWhenClosed(false) };
                window.setLevel(26);
                window.setIgnoresMouseEvents(true);
                window.setHasShadow(false);
                window.setBackgroundColor(Some(&NSColor::blackColor()));
                let layer = CATextLayer::layer();
                layer.setFrame(CGRect {
                    origin: CGPoint { x: 0.0, y: 8.0 },
                    size: CGSize {
                        width: 320.0,
                        height: 30.0,
                    },
                });
                layer.setFontSize(20.0);
                layer.setContentsScale(main.backingScaleFactor());
                // SAFETY: a constant of the framework's.
                layer.setAlignmentMode(unsafe { objc2_quartz_core::kCAAlignmentCenter });
                let view = NSView::initWithFrame(NSView::alloc(mtm), rect);
                view.setWantsLayer(true);
                if let Some(root) = view.layer() {
                    root.addSublayer(&layer);
                }
                window.setContentView(Some(&view));
                window.orderFrontRegardless();
                *l = Some((window, layer));
            }
            if let Some((_, layer)) = l.as_ref() {
                let s = objc2_foundation::NSString::from_str(&text);
                // SAFETY: a string is a valid text layer content.
                unsafe { layer.setString(Some(&*(&raw const *s).cast::<AnyObject>())) };
            }
        });
        CATransaction::flush();
    })
}
