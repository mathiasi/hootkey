// SPDX-License-Identifier: GPL-3.0-or-later
//! Calibration's dot with its caption, and its notes (M4): their sizes, and
//! where a caption goes. The Windows and Mac overlays draw them alike, in
//! the labels' font and colours, made opaque, with their keyline round them
//! if they have one, so that a style with faint labels can't hide the dot.
//! Platform-free, so that it is tested everywhere.

#![cfg_attr(
    not(any(windows, target_os = "macos")),
    allow(
        dead_code,
        reason = "only the overlays on Windows and the Mac draw dots"
    )
)]

use hootkey_core::Point;

use crate::{Style, label_origin};

/// The caption's and the note's text, in logical pixels.
const CAPTION_SIZE: f32 = 18.0;
/// The space round a caption's text, in logical pixels.
const CAPTION_PAD: f32 = 10.0;
/// From the dot's edge to its caption, in logical pixels.
const CAPTION_GAP: f32 = 16.0;
/// The dot's radius, without its ring, in logical pixels.
const DOT_RADIUS: f32 = 14.0;
/// The dark middle of the dot, for the eye to rest on.
const DOT_PUPIL: f32 = 3.0;
/// A caption's or a note's lines wrap at this share of the monitor's width.
const WRAP: f32 = 0.8;

/// The dot's and its caption's sizes on one monitor, in its pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TargetSizes {
    /// The dot's radius, without its ring.
    pub dot: f32,
    /// The ring round the dot, and the edge round the caption: the labels'
    /// border, at least a pixel wide.
    pub border: f32,
    /// The labels' keyline, round the ring and the caption; 0 without one.
    pub keyline: f32,
    /// The radius of the dot's dark middle.
    pub pupil: f32,
    /// The text's size.
    pub text: f32,
    /// The space round the text in its panel.
    pub pad: f32,
    /// The panel's corners.
    pub radius: f32,
    /// From the dot's middle to its caption's nearest edge.
    pub gap: f32,
}

impl TargetSizes {
    /// For a monitor at `scale` logical pixels to one.
    pub fn new(style: &Style, scale: f32) -> Self {
        let dot = DOT_RADIUS * scale;
        let border = (style.border_width * scale).max(1.0);
        Self {
            dot,
            border,
            keyline: style.keyline_width() * scale,
            pupil: DOT_PUPIL * scale,
            text: CAPTION_SIZE * scale,
            pad: CAPTION_PAD * scale,
            radius: style.radius * scale,
            gap: dot + border + CAPTION_GAP * scale,
        }
    }
}

/// How wide a caption's or a note's text may be on a monitor `width`
/// pixels wide, before its lines wrap.
pub(crate) fn wrap_width(width: u32) -> f32 {
    (width as f32 * WRAP).max(1.0)
}

/// The top-left corner of a caption's panel, `w` × `h` pixels, on a
/// `monitor` of that many pixels: centred under the dot at `at`, `gap` from
/// its middle, or above it when it doesn't fit below. A note, without a
/// dot, goes in the monitor's middle. Either way it stays on screen.
pub(crate) fn caption_origin(
    at: Option<Point>,
    (w, h): (f32, f32),
    gap: f32,
    monitor: (u32, u32),
) -> Point {
    let (mw, mh) = (monitor.0 as f32, monitor.1 as f32);
    let (x, y) = match at {
        Some(p) => {
            let below = p.y as f32 + gap;
            let y = if below + h <= mh {
                below
            } else {
                p.y as f32 - gap - h
            };
            (p.x as f32 - w / 2.0, y)
        }
        None => ((mw - w) / 2.0, (mh - h) / 2.0),
    };
    label_origin(
        Point::new(x as i32, y as i32),
        w.ceil() as u32,
        h.ceil() as u32,
        monitor.0,
        monitor.1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: (u32, u32) = (2560, 1440);

    #[test]
    fn a_caption_goes_under_its_dot() {
        let at = caption_origin(Some(Point::new(1280, 720)), (300.0, 60.0), 40.0, MONITOR);
        assert_eq!(at, Point::new(1130, 760));
    }

    #[test]
    fn a_caption_goes_above_a_dot_near_the_bottom() {
        let at = caption_origin(Some(Point::new(1280, 1400)), (300.0, 60.0), 40.0, MONITOR);
        assert_eq!(at, Point::new(1130, 1300));
    }

    #[test]
    fn a_caption_at_an_edge_stays_on_screen() {
        let at = caption_origin(Some(Point::new(40, 720)), (300.0, 60.0), 40.0, MONITOR);
        assert_eq!(at, Point::new(0, 760));
        let at = caption_origin(Some(Point::new(2540, 720)), (300.0, 60.0), 40.0, MONITOR);
        assert_eq!(at, Point::new(2260, 760));
    }

    #[test]
    fn a_note_goes_in_the_middle() {
        let at = caption_origin(None, (600.0, 200.0), 40.0, MONITOR);
        assert_eq!(at, Point::new(980, 620));
    }

    #[test]
    fn sizes_follow_the_scale_and_the_style() {
        let style = Style::default();
        let one = TargetSizes::new(&style, 1.0);
        let two = TargetSizes::new(&style, 2.0);
        assert_eq!(two.dot, 2.0 * one.dot);
        assert_eq!(two.text, 2.0 * one.text);
        assert_eq!(one.gap, one.dot + one.border + 16.0);
        // The default style has no keyline.
        assert_eq!(one.keyline, 0.0);
        let thin = Style {
            border_width: 0.25,
            keyline_width: 2.0,
            ..style
        };
        let sizes = TargetSizes::new(&thin, 1.0);
        assert_eq!(sizes.border, 1.0, "at least a pixel");
        assert_eq!(sizes.keyline, 2.0);
    }

    #[test]
    fn lines_wrap_before_the_monitors_edges() {
        assert_eq!(wrap_width(2560), 2048.0);
        assert_eq!(wrap_width(0), 1.0);
    }
}
