// SPDX-License-Identifier: GPL-3.0-or-later
//! The macOS overlay (D-031), from Spike J.
//!
//! - One borderless, non-activating `NSPanel` per display, at
//!   `NSScreenSaverWindowLevel`, ignoring the mouse, on every Space and
//!   beside full-screen apps. Always on screen: a hide empties it, and
//!   nothing is ordered in or out, which cost a frame or more in Spike J.
//! - Hints are Core Animation layers: one per hint, with its fill, border
//!   and corners, and one per glyph. A pool of them is made in `prepare` and
//!   grows when a show needs more. Glyph images are made once per character
//!   and ink, for the label texts given to [`MacOverlay::set_warm_up`], and
//!   on first use for any other character.
//! - A show sets frames and images inside one transaction with implicit
//!   animations off, commits it and flushes it to the window server at
//!   once. [`Presented`] is sent then (t1).
//! - Everything here runs on the main thread: AppKit windows can be used on
//!   no other. A show was handed over in 0.9 ms at p50 in Spike J.
//!
//! [`MacOverlay::shown`] tells another thread whether hints are up, for the
//! app's watchdog: a hung main thread must not leave labels on screen
//! (D-031).
//!
//! Sizes in [`Hint`] are monitor-local pixels (D-001); layers are in points,
//! a pixel being `1 / scale` of one.

#![allow(
    unsafe_code,
    reason = "Core Text and Core Graphics bitmap calls, and AppKit and Core Animation setters that objc2 marks unsafe"
)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use hootkey_core::{GlobalPoint, Label, Monitor, MonitorId, PhysicalKey, Timestamp};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSScreen, NSScreenSaverWindowLevel, NSView,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{
    CFAttributedString, CFData, CFDictionary, CFRetained, CFString, CFType, CGFloat, CGPoint,
    CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGPath,
};
use objc2_core_text::{
    CTFont, CTFontManagerCreateFontDescriptorFromData, CTFontUIFontType, CTLine,
    kCTFontAttributeName, kCTForegroundColorAttributeName,
};
use objc2_foundation::{NSNumber, NSString};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::{
    Hint, LabelFont, NUNITO_EXTRA_BOLD, OverlayError, OverlayRenderer, Presented, SHADOW_BLUR,
    SHADOW_OFFSET, Style, label_origin,
};

/// The measuring marker (`hootkey --measure`): a square at (x, y) from a
/// display's top-left corner, `side` points wide, all in points. Away from
/// the corners and below the menu bar, where Spike J's observer watched.
pub const MARKER: (f64, f64, f64) = (200.0, 200.0, 12.0);

/// The marker's sRGB for show number `show`: magenta when even, yellow when
/// odd, as on Windows. Each channel fully on or off survives the display's
/// colour profile.
pub fn marker_rgb(show: u64) -> [f64; 3] {
    if show.is_multiple_of(2) {
        [1.0, 0.0, 1.0]
    } else {
        [1.0, 1.0, 0.0]
    }
}

/// Hints a display's pool starts with; it grows when a show needs more.
const DEFAULT_CAPACITY: usize = 300;

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect {
        origin: CGPoint { x, y },
        size: CGSize {
            width: w,
            height: h,
        },
    }
}

fn color(c: [f32; 4]) -> CFRetained<CGColor> {
    let [r, g, b, a] = c.map(f64::from);
    CGColor::new_srgb(r, g, b, a)
}

/// The display's `CGDirectDisplayID`, which is what its monitor id is.
fn screen_number(screen: &NSScreen) -> Option<u32> {
    let key = NSString::from_str("NSScreenNumber");
    screen
        .deviceDescription()
        .objectForKey(&key)
        .and_then(|n| n.downcast::<NSNumber>().ok())
        .map(|n| n.as_u32())
}

/// The displays, as monitors: ids are their `CGDirectDisplayID`s, origins
/// and `px_per_global` in global points (top left of the main display at
/// 0, 0), sizes in backing pixels.
pub fn monitors(mtm: MainThreadMarker) -> Vec<Monitor> {
    let screens = NSScreen::screens(mtm);
    let main_height = screens.iter().next().map_or(0.0, |s| s.frame().size.height);
    screens
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let f = s.frame();
            let scale = s.backingScaleFactor();
            Monitor {
                id: MonitorId(screen_number(&s).unwrap_or(1000 + i as u32)),
                name: s.localizedName().to_string(),
                size_px: (
                    (f.size.width * scale).round() as u32,
                    (f.size.height * scale).round() as u32,
                ),
                scale: scale as f32,
                origin: GlobalPoint::new(f.origin.x, main_height - f.origin.y - f.size.height),
                px_per_global: scale,
                primary: i == 0,
            }
        })
        .collect()
}

/// One character's images, in the plain ink and the typed one.
struct Glyph {
    plain: CFRetained<CGImage>,
    typed: CFRetained<CGImage>,
    /// In points.
    width: f64,
}

/// Glyph images for one display's scale, made once each.
struct Glyphs {
    font: CFRetained<CTFont>,
    scale: f64,
    /// In pixels.
    ascent: f64,
    descent: f64,
    ink: CFRetained<CGColor>,
    typed_ink: CFRetained<CGColor>,
    made: HashMap<char, Glyph>,
}

impl Glyphs {
    fn new(style: &Style, scale: f64) -> Result<Self, OverlayError> {
        let size = f64::from(style.font_size) * scale as CGFloat;
        let font = match style.font {
            // SAFETY: a UI font of a fixed kind and size, with no language.
            LabelFont::System => unsafe {
                CTFont::new_ui_font_for_language(CTFontUIFontType::EmphasizedSystem, size, None)
            }
            .ok_or_else(|| OverlayError::Os("no system font".into()))?,
            LabelFont::Nunito => {
                let data = CFData::from_static_bytes(NUNITO_EXTRA_BOLD);
                // SAFETY: the data is a font file, and lives as long as the
                // program.
                let descriptor = unsafe { CTFontManagerCreateFontDescriptorFromData(&data) }
                    .ok_or_else(|| OverlayError::Os("Nunito didn't load".into()))?;
                // SAFETY: no matrix is given.
                unsafe { CTFont::with_font_descriptor(&descriptor, size, std::ptr::null()) }
            }
        };
        // SAFETY: plain getters on a live font.
        let (ascent, descent) = unsafe { (font.ascent(), font.descent()) };
        Ok(Self {
            font,
            scale,
            ascent,
            descent,
            ink: color(style.ink),
            typed_ink: color(style.typed_ink),
            made: HashMap::new(),
        })
    }

    /// A glyph's height, in points.
    fn height(&self) -> f64 {
        (self.ascent + self.descent).ceil() / self.scale
    }

    fn get(&mut self, c: char) -> Option<&Glyph> {
        if !self.made.contains_key(&c) {
            let plain = self.draw(c, &self.ink)?;
            let typed = self.draw(c, &self.typed_ink)?;
            self.made.insert(
                c,
                Glyph {
                    plain: plain.0,
                    typed: typed.0,
                    width: plain.1,
                },
            );
        }
        self.made.get(&c)
    }

    /// `c` in `ink` on nothing, and its width in points.
    fn draw(&self, c: char, ink: &CGColor) -> Option<(CFRetained<CGImage>, f64)> {
        // SAFETY: constants of the framework's.
        let keys = unsafe { [kCTFontAttributeName, kCTForegroundColorAttributeName] };
        let font: &CFType = &self.font;
        let ink: &CFType = ink;
        let attributes = CFDictionary::<CFString, CFType>::from_slices(&keys, &[font, ink]);
        let text = CFString::from_str(&c.to_string());
        // SAFETY: the attributes are a CTFont and a CGColor under their keys.
        let string =
            unsafe { CFAttributedString::new(None, Some(&text), Some(attributes.as_opaque())) }?;
        // SAFETY: the string is alive, and no bounds are asked for through
        // pointers.
        let (line, advance) = unsafe {
            let line = CTLine::with_attributed_string(&string);
            let advance = line.typographic_bounds(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            (line, advance)
        };
        let w = advance.ceil().max(1.0) as usize;
        let h = (self.ascent + self.descent).ceil().max(1.0) as usize;
        let mut pixels = vec![0u8; w * h * 4];
        let space = CGColorSpace::new_device_rgb()?;
        // SAFETY: the buffer has the size the width, height and row length
        // say, and outlives the context, which is dropped below.
        let context = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast::<c_void>(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }?;
        // SAFETY: the line and the context are alive.
        unsafe {
            CGContext::set_text_position(Some(&context), 0.0, self.descent);
            line.draw(&context);
        }
        let image = CGBitmapContextCreateImage(Some(&context));
        drop(context);
        Some((image?, w as f64 / self.scale))
    }
}

/// A hint's layers: its box, its keyline if it has one, and one per key of
/// the longest label.
struct Slot {
    hint: Retained<CALayer>,
    /// A ring just outside the box, drawn by its border (D-056).
    keyline: Option<Retained<CALayer>>,
    glyphs: [Retained<CALayer>; Label::MAX_LEN],
}

/// One display's panel and what is on it.
struct Panel {
    monitor: Monitor,
    window: Retained<NSPanel>,
    /// Holds the hints and the marker, so that a hide is one change.
    all: Retained<CALayer>,
    slots: Vec<Slot>,
    /// Slots shown since the last show began.
    used: usize,
    hints: Vec<Hint>,
    glyphs: Glyphs,
    marker: Option<Retained<CALayer>>,
    /// Shows so far, for the marker's colour and [`Presented::show`].
    shows: u64,
    /// In points.
    height: f64,
}

/// The overlays for all displays. Lives on the main thread.
pub struct MacOverlay {
    mtm: MainThreadMarker,
    style: Style,
    presented: Option<Sender<Presented>>,
    warm_up: Vec<char>,
    marker: bool,
    capacity: usize,
    panels: Vec<Panel>,
    typed: Vec<PhysicalKey>,
    shown: Arc<AtomicBool>,
}

impl std::fmt::Debug for MacOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacOverlay")
            .field("style", &self.style)
            .field(
                "monitors",
                &self.panels.iter().map(|p| p.monitor.id).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl MacOverlay {
    /// `presented` gets one message per show, when its transaction has been
    /// flushed to the window server.
    pub fn new(mtm: MainThreadMarker, style: Style, presented: Option<Sender<Presented>>) -> Self {
        Self {
            mtm,
            style,
            presented,
            warm_up: Vec::new(),
            marker: false,
            capacity: DEFAULT_CAPACITY,
            panels: Vec::new(),
            typed: Vec::new(),
            shown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Paints the measuring [`MARKER`] with every show. Takes effect at the
    /// next [`OverlayRenderer::prepare`].
    pub fn set_marker(&mut self, on: bool) {
        self.marker = on;
    }

    /// The characters of these label texts get their glyph images in
    /// `prepare`, so the first show doesn't make them. Takes effect at the
    /// next [`OverlayRenderer::prepare`].
    pub fn set_warm_up(&mut self, texts: Vec<String>) {
        let mut chars: Vec<char> = texts.iter().flat_map(|t| t.chars()).collect();
        chars.sort_unstable();
        chars.dedup();
        self.warm_up = chars;
    }

    /// How many hints each display's pool starts with. Takes effect at the
    /// next [`OverlayRenderer::prepare`].
    pub fn set_capacity(&mut self, hints: usize) {
        self.capacity = hints;
    }

    /// Whether hints are up, readable from any thread.
    pub fn shown(&self) -> Arc<AtomicBool> {
        self.shown.clone()
    }

    fn panel(&self, monitor: MonitorId) -> Result<usize, OverlayError> {
        self.panels
            .iter()
            .position(|p| p.monitor.id == monitor)
            .ok_or(OverlayError::UnknownMonitor(monitor))
    }

    fn make_panel(&self, monitor: &Monitor, screen: &NSScreen) -> Result<Panel, OverlayError> {
        let mtm = self.mtm;
        let frame = screen.frame();
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let window = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            style,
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

        let scale = screen.backingScaleFactor();
        let (w, h) = (frame.size.width, frame.size.height);
        let root = CALayer::layer();
        let all = CALayer::layer();
        all.setFrame(rect(0.0, 0.0, w, h));
        all.setHidden(true);
        root.addSublayer(&all);
        let marker = self.marker.then(|| {
            let layer = CALayer::layer();
            let (x, y, side) = MARKER;
            layer.setFrame(rect(x, h - y - side, side, side));
            all.addSublayer(&layer);
            layer
        });
        let mut glyphs = Glyphs::new(&self.style, scale)?;
        for &c in &self.warm_up {
            glyphs.get(c);
        }
        let mut panel = Panel {
            monitor: monitor.clone(),
            window,
            all,
            slots: Vec::new(),
            used: 0,
            hints: Vec::new(),
            glyphs,
            marker,
            shows: 0,
            height: h,
        };
        panel.grow(self.capacity, &self.style);

        let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
        // The layer first, so that the view hosts it and never draws.
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        panel.window.setContentView(Some(&view));
        panel.window.setFrame_display(frame, true);
        panel.window.orderFrontRegardless();
        Ok(panel)
    }
}

impl Panel {
    /// Makes slots until there are `n`, under the marker.
    fn grow(&mut self, n: usize, style: &Style) {
        let (fill, border) = (color(style.fill), color(style.border));
        let keyline = color(style.keyline);
        let k = f64::from(style.keyline_width());
        let scale = self.glyphs.scale;
        while self.slots.len() < n {
            let hint = CALayer::layer();
            hint.setBackgroundColor(Some(&fill));
            hint.setBorderColor(Some(&border));
            hint.setBorderWidth(f64::from(style.border_width));
            hint.setCornerRadius(f64::from(style.radius));
            hint.setHidden(true);
            // A layer's border is drawn inside its bounds, so the ring's, in
            // a frame a keyline's width larger all round, lies just outside
            // the box's own.
            let keyline = (k > 0.0).then(|| {
                let ring = CALayer::layer();
                ring.setBorderColor(Some(&keyline));
                ring.setBorderWidth(k);
                ring.setCornerRadius(f64::from(style.radius) + k);
                ring.setContentsScale(scale);
                hint.addSublayer(&ring);
                ring
            });
            if style.has_shadow() {
                // The colour opaque and its alpha as the opacity; the path
                // is set with the box's size in `place`, so Core Animation
                // needn't find the shape in the layer's pixels.
                let [r, g, b, a] = style.shadow;
                hint.setShadowColor(Some(&color([r, g, b, 1.0])));
                hint.setShadowOpacity(a);
                hint.setShadowOffset(CGSize {
                    width: 0.0,
                    height: -f64::from(SHADOW_OFFSET),
                });
                // Core Animation's radius is about half of CSS's blur.
                hint.setShadowRadius(f64::from(SHADOW_BLUR) / 2.0);
            }
            let glyphs = std::array::from_fn(|_| {
                let glyph = CALayer::layer();
                glyph.setContentsScale(scale);
                hint.addSublayer(&glyph);
                glyph
            });
            match &self.marker {
                Some(marker) => self.all.insertSublayer_below(&hint, Some(marker)),
                None => self.all.addSublayer(&hint),
            }
            self.slots.push(Slot {
                hint,
                keyline,
                glyphs,
            });
        }
    }

    /// Lays hint `i` out at its anchor, its first `typed` glyphs in the
    /// typed ink. Inside the caller's transaction.
    fn place(&mut self, i: usize, style: &Style, typed: usize) {
        let Some(hint) = self.hints.get(i).copied() else {
            return;
        };
        let Some(slot) = self.slots.get(i) else {
            return;
        };
        let keys = hint.label.keys().len().min(Label::MAX_LEN);
        let (pad_x, pad_y) = (f64::from(style.pad_x), f64::from(style.pad_y));
        let glyph_h = self.glyphs.height();
        let mut images: [Option<(CFRetained<CGImage>, f64)>; Label::MAX_LEN] = Default::default();
        let mut text_w = 0.0;
        for (n, image) in images.iter_mut().enumerate().take(keys) {
            if let Some(g) = self.glyphs.get(hint.glyphs[n]) {
                let chosen = if n < typed { &g.typed } else { &g.plain };
                *image = Some((chosen.clone(), g.width));
                text_w += g.width;
            }
        }
        let scale = self.glyphs.scale;
        let (w, h) = (text_w + 2.0 * pad_x, glyph_h + 2.0 * pad_y);
        let (size_w, size_h) = self.monitor.size_px;
        let at = label_origin(
            hint.anchor,
            (w * scale).ceil() as u32,
            (h * scale).ceil() as u32,
            size_w,
            size_h,
        );
        let (x, y) = (f64::from(at.x) / scale, f64::from(at.y) / scale);
        // Core Animation's y axis points up.
        slot.hint.setFrame(rect(x, self.height - y - h, w, h));
        // The keyline and the shadow go round the box, outside it.
        let k = f64::from(style.keyline_width());
        let outline = rect(-k, -k, w + 2.0 * k, h + 2.0 * k);
        if let Some(ring) = &slot.keyline {
            ring.setFrame(outline);
        }
        if style.has_shadow() {
            let corner = f64::from(style.radius) + k;
            // SAFETY: no transform is given.
            let path =
                unsafe { CGPath::with_rounded_rect(outline, corner, corner, std::ptr::null()) };
            slot.hint.setShadowPath(Some(&path));
        }
        let mut gx = pad_x;
        for (layer, image) in slot.glyphs.iter().zip(&images) {
            match image {
                Some((image, width)) => {
                    layer.setFrame(rect(gx, pad_y, *width, glyph_h));
                    let image: &CGImage = image;
                    let contents: &AnyObject = image.as_ref();
                    // SAFETY: a CGImage is what a layer's contents take.
                    unsafe { layer.setContents(Some(contents)) };
                    layer.setHidden(false);
                    gx += width;
                }
                None => layer.setHidden(true),
            }
        }
        slot.hint.setHidden(false);
    }
}

/// Opens a transaction without implicit animations, runs `f`, and commits
/// and flushes it to the window server now rather than when the run loop
/// next turns.
fn transaction<R>(f: impl FnOnce() -> R) -> R {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let out = f();
    CATransaction::commit();
    CATransaction::flush();
    out
}

impl OverlayRenderer for MacOverlay {
    fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), OverlayError> {
        for p in self.panels.drain(..) {
            p.window.orderOut(None);
        }
        self.shown.store(false, Ordering::Release);
        let screens = NSScreen::screens(self.mtm);
        let mut panels = Vec::new();
        for m in monitors {
            let screen = screens
                .iter()
                .find(|s| screen_number(s) == Some(m.id.0))
                .ok_or(OverlayError::UnknownMonitor(m.id))?;
            panels.push(self.make_panel(m, &screen)?);
        }
        self.panels = panels;
        // Hands the new layers to the window server now: otherwise the first
        // show takes them along, and took 11-14 ms instead of about 1.
        CATransaction::flush();
        Ok(())
    }

    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError> {
        let index = self.panel(monitor)?;
        self.typed.clear();
        let style = self.style;
        let p = &mut self.panels[index];
        if hints.is_empty() {
            transaction(|| p.all.setHidden(true));
            p.hints.clear();
            return Ok(());
        }
        let shows = p.shows + 1;
        transaction(|| {
            p.grow(hints.len(), &style);
            p.hints = hints.to_vec();
            for i in 0..hints.len() {
                p.place(i, &style, 0);
            }
            for slot in p.slots.iter().take(p.used).skip(hints.len()) {
                slot.hint.setHidden(true);
            }
            p.used = hints.len();
            if let Some(marker) = &p.marker {
                let [r, g, b] = marker_rgb(shows);
                marker.setBackgroundColor(Some(&CGColor::new_srgb(r, g, b, 1.0)));
            }
            p.all.setHidden(false);
        });
        p.shows = shows;
        self.shown.store(true, Ordering::Release);
        if let Some(tx) = &self.presented {
            let _ = tx.send(Presented {
                monitor,
                at: Timestamp::now(),
                drawn: true,
                show: shows,
            });
        }
        Ok(())
    }

    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError> {
        self.typed = typed.to_vec();
        let style = self.style;
        let typed = &self.typed;
        transaction(|| {
            for p in &mut self.panels {
                for i in 0..p.hints.len() {
                    if p.hints[i].label.starts_with(typed) {
                        p.place(i, &style, typed.len());
                    } else if let Some(slot) = p.slots.get(i) {
                        slot.hint.setHidden(true);
                    }
                }
            }
        });
        Ok(())
    }

    fn hide_all(&mut self) {
        transaction(|| {
            for p in &mut self.panels {
                p.all.setHidden(true);
                p.hints.clear();
            }
        });
        self.typed.clear();
        self.shown.store(false, Ordering::Release);
    }
}

impl Drop for MacOverlay {
    fn drop(&mut self) {
        for p in self.panels.drain(..) {
            p.window.orderOut(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyphs(font: LabelFont) -> Glyphs {
        let style = Style {
            font,
            ..Style::default()
        };
        Glyphs::new(&style, 2.0).unwrap()
    }

    #[test]
    fn nunito_loads_from_the_app_and_draws_its_letters() {
        let mut nunito = glyphs(LabelFont::Nunito);
        // SAFETY: a plain getter on a live font.
        let name = unsafe { nunito.font.family_name() }.to_string();
        assert!(name.starts_with("Nunito"), "{name}");
        for c in "ASDFJKLÆØÅGH".chars() {
            let g = nunito.get(c).unwrap();
            assert!(g.width > 0.0, "{c}");
        }
        // Its letters are its own, not the system font's.
        let mut system = glyphs(LabelFont::System);
        let (n, s) = (
            nunito.get('W').unwrap().width,
            system.get('W').unwrap().width,
        );
        assert!((n - s).abs() > 0.1, "{n} {s}");
    }
}
