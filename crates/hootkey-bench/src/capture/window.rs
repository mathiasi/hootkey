// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows of the bench's own to capture, on the main thread: a plain
//! colour or an image, never taking focus or the mouse.

#![allow(unsafe_code, reason = "AppKit, Core Animation and Core Graphics calls")]

use std::ptr;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSPanel, NSScreen, NSView,
    NSWindowAnimationBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{
    CFData, CFRetained, CFRunLoop, CGPoint, CGRect, CGSize, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{
    CGBitmapInfo, CGColor, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::image::Bgra;

/// With apps' windows: in front of those open now, under the menu bar.
pub const NORMAL: isize = 0;
/// Above apps' windows and the menu bar, under Hootkey's panels.
pub const ABOVE: isize = 26;

/// What a panel shows.
#[derive(Debug)]
pub enum Fill {
    /// sRGB, 0–1.
    Colour([f64; 3]),
    Image(CFRetained<CGImage>),
}

/// Makes this process an app that can have windows, with no Dock icon.
pub fn become_app(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

/// Runs the main thread's run loop for `d`, which windows need.
pub fn pump(d: Duration) {
    // SAFETY: a constant of the framework's.
    let mode = unsafe { kCFRunLoopDefaultMode };
    CFRunLoop::run_in_mode(mode, d.as_secs_f64(), false);
}

/// `img` as a Core Graphics image, in sRGB.
pub fn image(img: &Bgra) -> Option<CFRetained<CGImage>> {
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&img.px)))?;
    // SAFETY: a constant of the framework's.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info =
        CGBitmapInfo(CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0);
    // SAFETY: the provider holds `w * 4 * h` bytes; no decode array.
    unsafe {
        CGImage::new(
            img.w,
            img.h,
            8,
            32,
            img.w * 4,
            Some(&space),
            info,
            Some(&provider),
            ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// A borderless window, closed when dropped.
#[derive(Debug)]
pub struct Panel {
    window: Retained<NSPanel>,
    layer: Retained<CALayer>,
}

impl Panel {
    /// `[x, y, w, h]` in global points, from the main display's top left.
    /// An image has `scale` pixels a point.
    pub fn show(
        mtm: MainThreadMarker,
        [x, y, w, h]: [f64; 4],
        level: isize,
        fill: &Fill,
        scale: f64,
    ) -> Self {
        let size = CGSize {
            width: w,
            height: h,
        };
        let screens = NSScreen::screens(mtm);
        let main_height = screens.iter().next().map_or(0.0, |s| s.frame().size.height);
        let frame = CGRect {
            origin: CGPoint {
                x,
                y: main_height - y - h,
            },
            size,
        };
        let window = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: the panel is kept in a Retained.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setLevel(level);
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setIgnoresMouseEvents(true);
        window.setOpaque(true);
        window.setHasShadow(false);
        window.setHidesOnDeactivate(false);
        let bounds = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size,
        };
        let layer = CALayer::layer();
        layer.setFrame(bounds);
        layer.setContentsScale(scale);
        match fill {
            Fill::Colour([r, g, b]) => {
                layer.setBackgroundColor(Some(&CGColor::new_srgb(*r, *g, *b, 1.0)));
            }
            Fill::Image(image) => {
                // SAFETY: a CGImage is a valid layer content.
                unsafe { layer.setContents(Some(&*(&raw const **image).cast::<AnyObject>())) };
            }
        }
        let view = NSView::initWithFrame(NSView::alloc(mtm), bounds);
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        window.setFrame_display(frame, true);
        window.orderFrontRegardless();
        CATransaction::flush();
        Self { window, layer }
    }

    /// Shows the half of the image that starts `from` down it, 0–0.5.
    pub fn scroll_to(&self, from: f64) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setContentsRect(CGRect {
            origin: CGPoint { x: 0.0, y: from },
            size: CGSize {
                width: 1.0,
                height: 0.5,
            },
        });
        CATransaction::commit();
        CATransaction::flush();
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.window.orderOut(None);
        self.window.close();
        CATransaction::flush();
    }
}
