// SPDX-License-Identifier: GPL-3.0-or-later
//! One `CALayer` per hint, with a glyph layer per key. The layers and the
//! glyph images are made once; a show only moves them and swaps images.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGImage};
use objc2_foundation::{NSNumber, NSString};
use objc2_quartz_core::{CABasicAnimation, CALayer, CAMediaTiming};

use crate::hints::{COLORS, GLYPH_H, GLYPH_W, Glyph, HINT_H, Hint, MARKER, PAD};

struct Slot {
    hint: Retained<CALayer>,
    glyphs: [Retained<CALayer>; 2],
}

pub struct Layers {
    root: Retained<CALayer>,
    /// Holds the hints and the marker, so that a hide is one change.
    all: Retained<CALayer>,
    slots: Vec<Slot>,
    marker: Retained<CALayer>,
    marker_colors: Vec<CFRetained<CGColor>>,
    images: Vec<Option<CFRetained<CGImage>>>,
    height: f64,
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect {
        origin: CGPoint { x, y },
        size: CGSize {
            width: w,
            height: h,
        },
    }
}

fn color(c: [f64; 3]) -> CFRetained<CGColor> {
    CGColor::new_srgb(c[0], c[1], c[2], 1.0)
}

impl Layers {
    pub fn new(w: f64, h: f64, scale: f64, most: usize, glyphs: &[Glyph]) -> Self {
        let root = CALayer::layer();
        let all = CALayer::layer();
        all.setFrame(rect(0.0, 0.0, w, h));
        all.setHidden(true);
        root.addSublayer(&all);
        let background = color([1.0, 0.83, 0.2]);
        let slots = (0..most)
            .map(|_| {
                let hint = CALayer::layer();
                hint.setBackgroundColor(Some(&background));
                hint.setCornerRadius(4.0);
                hint.setHidden(true);
                let glyphs = std::array::from_fn(|i| {
                    let glyph = CALayer::layer();
                    glyph.setContentsScale(scale);
                    glyph.setFrame(rect(PAD + i as f64 * GLYPH_W, 1.0, GLYPH_W, GLYPH_H));
                    hint.addSublayer(&glyph);
                    glyph
                });
                all.addSublayer(&hint);
                Slot { hint, glyphs }
            })
            .collect();
        let marker = CALayer::layer();
        all.addSublayer(&marker);
        Self {
            root,
            all,
            slots,
            marker,
            marker_colors: COLORS.into_iter().map(color).collect(),
            images: glyphs.iter().map(|g| g.image.clone()).collect(),
            height: h,
        }
    }

    pub fn root(&self) -> &CALayer {
        &self.root
    }

    /// Core Animation's y axis points up.
    fn up(&self, y: f64, h: f64) -> f64 {
        self.height - y - h
    }

    /// Inside the caller's transaction.
    pub fn show(&self, hints: &[Hint], marker: (f64, f64), color: usize) {
        for (i, slot) in self.slots.iter().enumerate() {
            let Some(h) = hints.get(i) else {
                slot.hint.setHidden(true);
                continue;
            };
            slot.hint
                .setFrame(rect(h.x, self.up(h.y, HINT_H), h.width(), HINT_H));
            for (n, layer) in slot.glyphs.iter().enumerate() {
                let image = (n < h.len)
                    .then(|| self.images[h.keys[n]].as_deref())
                    .flatten();
                let image: Option<&AnyObject> = image.map(|i| i.as_ref());
                // SAFETY: a CGImage is what a layer's contents take.
                unsafe { layer.setContents(image) };
            }
            slot.hint.setHidden(false);
        }
        self.marker
            .setFrame(rect(marker.0, self.up(marker.1, MARKER), MARKER, MARKER));
        self.marker
            .setBackgroundColor(Some(&self.marker_colors[color]));
        self.all.setHidden(false);
    }

    pub fn hide(&self) {
        self.all.setHidden(true);
    }
}

/// A nearly invisible square that always changes, so the window server keeps
/// composing the display it is on.
pub fn busy(w: f64) -> Retained<CALayer> {
    let layer = CALayer::layer();
    layer.setFrame(rect(w - 4.0, 0.0, 4.0, 4.0));
    let background = color([0.5, 0.5, 0.5]);
    layer.setBackgroundColor(Some(&background));
    layer.setOpacity(0.01);
    let animation = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    // SAFETY: opacity is a number, so its values are too.
    unsafe {
        animation.setFromValue(Some(&NSNumber::new_f64(0.005)));
        animation.setToValue(Some(&NSNumber::new_f64(0.02)));
    }
    animation.setDuration(0.5);
    animation.setAutoreverses(true);
    animation.setRepeatCount(f32::INFINITY);
    layer.addAnimation_forKey(&animation, Some(&NSString::from_str("busy")));
    layer
}
