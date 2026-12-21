// SPDX-License-Identifier: GPL-3.0-or-later
//! Hint overlays: one pre-created, click-through, never-focused window per
//! monitor, always visible. On Windows that is the native DirectComposition
//! renderer from Spike A (D-011); on the Mac, Core Animation layers in one
//! panel per display (D-031).

use hootkey_core::{Label, Monitor, MonitorId, PhysicalKey, Point, Rect, Timestamp};

#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
// Platform-free, so that it is tested everywhere.
#[cfg(any(test, windows))]
mod recovery;
mod target;
#[cfg(windows)]
pub mod win;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint {
    pub label: Label,
    /// What each key of `label` prints on the active keyboard layout, ready
    /// to draw; only the first `label.keys().len()` are used.
    pub glyphs: [char; Label::MAX_LEN],
    /// Where the label's top-left corner goes, in monitor-local pixels: the
    /// target's top-left corner. Backends keep the label on screen.
    pub anchor: Point,
    pub target: Rect,
}

impl Hint {
    /// The text to draw: one glyph per key.
    pub fn text(&self) -> String {
        self.glyphs[..self.label.keys().len()].iter().collect()
    }
}

/// The typeface of the labels' letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelFont {
    /// The system's own, bold: Segoe UI on Windows, the system font on the
    /// Mac.
    System,
    /// Nunito ExtraBold, built in: the brand's (D-057).
    Nunito,
}

/// Nunito ExtraBold, under the SIL Open Font License 1.1 (`fonts/OFL.txt`).
#[cfg(any(windows, target_os = "macos"))]
pub(crate) const NUNITO_EXTRA_BOLD: &[u8] = include_bytes!("../fonts/Nunito-ExtraBold.ttf");

/// How hints look. Sizes are in logical pixels (points on the Mac), scaled
/// per monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub font: LabelFont,
    pub font_size: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub radius: f32,
    /// The edge's width; 0 draws none.
    pub border_width: f32,
    /// Straight (not premultiplied) RGBA.
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub ink: [f32; 4],
    /// The part of a label that has already been typed.
    pub typed_ink: [f32; 4],
    /// A line just outside the border, `keyline_width` wide, so that a
    /// label holds on yellow, amber and mid-grey content (D-056).
    pub keyline: [f32; 4],
    /// 0 draws no keyline. The soft label's ink edge does its work, so it
    /// is off by default (D-057).
    pub keyline_width: f32,
    /// A soft shadow under the label, [`SHADOW_OFFSET`] down and
    /// [`SHADOW_BLUR`] wide; its alpha is its strength, and 0 draws none.
    pub shadow: [f32; 4],
}

/// How far a label's shadow falls below it, in logical pixels.
pub const SHADOW_OFFSET: f32 = 1.0;
/// The shadow's blur, as CSS gives it (`0 1px 3px`): a Gaussian of half this
/// for its standard deviation, in logical pixels.
pub const SHADOW_BLUR: f32 = 3.0;

impl Style {
    /// The keyline's width, or 0 when there is none to draw.
    pub fn keyline_width(&self) -> f32 {
        if self.keyline[3] > 0.0 {
            self.keyline_width.max(0.0)
        } else {
            0.0
        }
    }

    /// Whether a shadow is drawn.
    pub fn has_shadow(&self) -> bool {
        self.shadow[3] > 0.0
    }
}

impl Default for Style {
    /// The brand's soft label (D-057): Nunito ExtraBold on owl yellow, with
    /// 8 px corners and a 1.5 px ink edge.
    fn default() -> Self {
        Self {
            font: LabelFont::Nunito,
            font_size: 12.5,
            pad_x: 6.0,
            pad_y: 1.0,
            radius: 8.0,
            border_width: 1.5,
            fill: [1.0, 0.85, 0.1, 1.0],
            border: [0.1, 0.1, 0.1, 1.0],
            ink: [0.1, 0.1, 0.1, 1.0],
            typed_ink: [0.55, 0.42, 0.0, 1.0],
            keyline: [0.1, 0.1, 0.1, 1.0],
            keyline_width: 0.0,
            shadow: [0.0; 4],
        }
    }
}

/// When a show was handed to the compositor, or that it couldn't be drawn.
/// Backends send one per show on a channel given to their constructor, for
/// the latency logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presented {
    pub monitor: MonitorId,
    pub at: Timestamp,
    /// False if the hints couldn't be drawn, so none are on screen. `at` is
    /// then when the overlay gave up.
    pub drawn: bool,
    /// That monitor's show count, from 1. With the measuring marker on, odd
    /// and even shows paint it in different colours.
    pub show: u64,
}

/// Lives on the UI thread that owns the windows, so it is not `Send`; other
/// threads drive it through a command channel.
pub trait OverlayRenderer {
    /// At startup and on display changes. Never called on the hotkey path.
    fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), OverlayError>;
    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError>;
    /// Keeps only the hints whose labels start with what has been typed, and
    /// marks the typed part.
    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError>;
    /// Takes down hints, dots and notes on every monitor.
    fn hide_all(&mut self);

    /// Calibration (M4): a dot to look at on `monitor`, at `at` in its
    /// pixels, with `caption` under it, in place of whatever that overlay
    /// showed. As with hints, no window is made and none takes focus.
    /// Refused by a backend that can't draw one yet: the Mac's, until its
    /// part of M4.
    fn show_target(
        &mut self,
        monitor: MonitorId,
        at: Point,
        caption: &str,
    ) -> Result<(), OverlayError> {
        let _ = (at, caption);
        Err(OverlayError::Unsupported(monitor))
    }

    /// Calibration's notes, such as its report: `text`, its lines as given,
    /// in a panel at the middle of `monitor`, in place of whatever that
    /// overlay showed. Refused where [`OverlayRenderer::show_target`] is.
    fn show_note(&mut self, monitor: MonitorId, text: &str) -> Result<(), OverlayError> {
        let _ = text;
        Err(OverlayError::Unsupported(monitor))
    }

    /// When the dot [`OverlayRenderer::show_target`] put at `at` on
    /// `monitor` was handed to the compositor: the first time it was, not
    /// again for a new caption. None until then, once it has moved or been
    /// taken down, and on a backend without dots. Calibration's samples
    /// count from here.
    fn target_drawn(&self, monitor: MonitorId, at: Point) -> Option<Timestamp> {
        let _ = (monitor, at);
        None
    }

    /// When the note [`OverlayRenderer::show_note`] last put on `monitor`
    /// was handed to the compositor. None until then, if it couldn't be
    /// drawn, once it has been replaced or taken down, and on a backend
    /// without notes. A note the keyboard waits on is checked here.
    fn note_drawn(&self, monitor: MonitorId) -> Option<Timestamp> {
        let _ = monitor;
        None
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OverlayError {
    #[error("no overlay prepared for monitor {0:?}")]
    UnknownMonitor(MonitorId),
    #[error("overlay failed: {0}")]
    Os(String),
    /// Calibration's dots and notes, on a backend without them.
    #[error("this overlay can't draw calibration's dots on monitor {0:?} yet")]
    Unsupported(MonitorId),
}

/// Where a `w` × `h` label anchored at `anchor` goes on a `monitor_w` ×
/// `monitor_h` monitor: at the anchor, moved in just enough to stay on screen.
pub fn label_origin(anchor: Point, w: u32, h: u32, monitor_w: u32, monitor_h: u32) -> Point {
    let clamp = |v: i32, size: u32, limit: u32| {
        let max = i64::from(limit).saturating_sub(i64::from(size)).max(0);
        i64::from(v).clamp(0, max) as i32
    };
    Point::new(clamp(anchor.x, w, monitor_w), clamp(anchor.y, h, monitor_h))
}

/// Every label text of 1 to `max_len` glyphs from `glyphs`: whatever an
/// invoke can draw with that alphabet, for warming a renderer's text cache.
pub fn label_texts(glyphs: &[char], max_len: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut level = vec![String::new()];
    for _ in 0..max_len {
        level = level
            .iter()
            .flat_map(|prefix| glyphs.iter().map(move |g| format!("{prefix}{g}")))
            .collect();
        all.extend(level.iter().cloned());
    }
    all
}

#[cfg(test)]
mod tests {
    use hootkey_core::PhysicalKey::{KeyA, KeyS};

    use super::*;

    #[test]
    fn label_texts_cover_every_length_up_to_the_max() {
        let glyphs: Vec<char> = "ASDFJKLÆGH".chars().collect();
        let texts = label_texts(&glyphs, 3);
        assert_eq!(texts.len(), 10 + 100 + 1000);
        assert_eq!(texts[0], "A");
        assert!(texts.contains(&"ÆÆÆ".to_string()));
        assert!(label_texts(&glyphs, 0).is_empty());
    }

    #[test]
    fn labels_sit_at_the_anchor_when_they_fit() {
        assert_eq!(
            label_origin(Point::new(100, 50), 30, 20, 2560, 1440),
            Point::new(100, 50)
        );
    }

    #[test]
    fn labels_are_pulled_back_on_screen() {
        assert_eq!(
            label_origin(Point::new(2550, 1435), 30, 20, 2560, 1440),
            Point::new(2530, 1420)
        );
        assert_eq!(
            label_origin(Point::new(-40, -5), 30, 20, 2560, 1440),
            Point::new(0, 0)
        );
    }

    #[test]
    fn a_label_wider_than_the_monitor_starts_at_its_edge() {
        assert_eq!(
            label_origin(Point::new(5, 5), 900, 20, 800, 600),
            Point::new(0, 5)
        );
    }

    /// Hints only, as the Mac's overlay is until its part of M4.
    struct HintsOnly;

    impl OverlayRenderer for HintsOnly {
        fn prepare(&mut self, _: &[Monitor]) -> Result<(), OverlayError> {
            Ok(())
        }
        fn show(&mut self, _: MonitorId, _: &[Hint]) -> Result<(), OverlayError> {
            Ok(())
        }
        fn filter(&mut self, _: &[PhysicalKey]) -> Result<(), OverlayError> {
            Ok(())
        }
        fn hide_all(&mut self) {}
    }

    #[test]
    fn a_backend_without_dots_refuses_them() {
        let m = MonitorId(2);
        assert_eq!(
            HintsOnly.show_target(m, Point::new(1, 2), "Look at the dot"),
            Err(OverlayError::Unsupported(m))
        );
        assert_eq!(
            HintsOnly.show_note(m, "Saved"),
            Err(OverlayError::Unsupported(m))
        );
        assert_eq!(HintsOnly.target_drawn(m, Point::new(1, 2)), None);
        assert_eq!(HintsOnly.note_drawn(m), None);
    }

    #[test]
    fn hint_text_has_one_glyph_per_key() {
        let hint = Hint {
            label: Label::new(&[KeyA, KeyS]).unwrap(),
            glyphs: ['A', 'S', '?', '?'],
            anchor: Point::new(0, 0),
            target: Rect::new(0, 0, 10, 10),
        };
        assert_eq!(hint.text(), "AS");
    }
}
