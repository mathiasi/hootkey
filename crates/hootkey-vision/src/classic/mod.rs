// SPDX-License-Identifier: GPL-3.0-or-later
//! The classical baseline (M2): no model, our own loops over one tile.
//!
//! 1. **Luma and local contrast:** an edge is a pixel whose right or lower
//!    neighbour differs from it by at least a threshold, in either
//!    direction, so dark themes and light ones give the same edges.
//! 2. **Edges to connected components**, each with its box. A component
//!    that runs along all four sides of its box and has nothing inside is
//!    an outline: a button, a field, a check box, or a panel if it's large.
//! 3. **Text:** the other small components, merged sideways into words, and
//!    words into lines. A line that is mostly icons is a toolbar, and is
//!    split into its icons.
//! 4. **Rules** by size, aspect and nesting give each box a confidence:
//!    an outline of a control's size with text or an icon inside is a
//!    control, and its contents aren't hinted again. A short line on its
//!    own is a label, a menu entry or a link, unless all its words are
//!    taller than a control's text; long lines above each other are prose. A compact
//!    shape on its own is an icon.
//!
//! Sizes are in logical pixels, as tiles are.

mod components;
mod text;

use hootkey_core::space::{self, Tile};
use hootkey_core::{Point, Rect, Scale};

use crate::{DetectError, Detection, DetectionKind, Detector, TileImage};
use components::{Comp, Scratch};
use text::{Bx, Piece};

/// What the rules are tuned by. The bench picks the values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// The smallest luma difference between neighbours that is an edge, for
    /// tiles from a 100% monitor.
    pub edge: u8,
    /// The same for tiles downscaled from a monitor above 100%, whose edges
    /// are softer.
    pub edge_scaled: u8,
    /// Detections below this aren't returned at all.
    pub floor: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            edge: 12,
            edge_scaled: 10,
            floor: 0.15,
        }
    }
}

/// Confidences, a different one per rule, so the bench and the golden
/// files can tell which rule made a detection.
pub mod confidence {
    /// An outline of a control's size with text or an icon inside.
    pub const FILLED_BOX: f32 = 0.85;
    /// An empty square outline of a check box's size.
    pub const CHECK_BOX: f32 = 0.7;
    /// One compact shape on its own: an icon.
    pub const ICON: f32 = 0.6;
    /// An empty outline wider than tall: a text field.
    pub const FIELD: f32 = 0.55;
    /// A short line of text on its own, or in a list.
    pub const LABEL: f32 = 0.5;
    /// Any other empty outline of a control's size.
    pub const EMPTY_BOX: f32 = 0.4;
    /// A long line on its own.
    pub const LONG_LINE: f32 = 0.35;
    /// A long line with another long one just above or below: prose.
    pub const PROSE: f32 = 0.2;
    /// Every word, whatever it's in. Words aren't hints in M2.
    pub const WORD: f32 = 0.3;

    /// The rule an element's confidence comes from.
    pub fn rule(c: f32) -> &'static str {
        const RULES: [(f32, &str); 8] = [
            (FILLED_BOX, "filled box"),
            (CHECK_BOX, "check box"),
            (ICON, "icon"),
            (FIELD, "field"),
            (LABEL, "label"),
            (EMPTY_BOX, "empty box"),
            (LONG_LINE, "long line"),
            (PROSE, "prose"),
        ];
        RULES
            .iter()
            .find(|(v, _)| (v - c).abs() < 1e-6)
            .map_or("other", |(_, name)| name)
    }
}

/// Outlines of a control's size: larger ones are panels.
const BOX_MIN: u32 = 10;
const BOX_MAX_W: u32 = 480;
const BOX_MAX_H: u32 = 64;
/// Text and icons are at most this tall; taller shapes are icons or
/// pictures if compact, and nothing otherwise.
const TEXT_MAX_H: u32 = 40;
const ICON_MIN: u32 = 8;
const ICON_MAX: u32 = 64;
/// A line this many times wider than tall is long, as prose is; one half
/// as wide is wide enough to be prose if another is above or below it.
const LONG: u32 = 16;
const WIDE: u32 = 8;
/// One component this many times wider than tall is a bar, not a word.
const BAR: u32 = 12;
/// A line or shape on its own smaller than this is a fragment: of a
/// diagonal, a texture or a picture.
const LONE_MIN_W: u32 = 5;
const LONE_MIN_H: u32 = 6;
/// A line whose words are all taller than this isn't a control's label:
/// it is a heading, or lettering in a picture or on a 3D model.
const LABEL_MAX_H: u32 = 24;
/// Short bars, as in a menu, list or alignment icon.
const SHORT_BAR_MIN: u32 = 9;
const SHORT_BAR_MAX: u32 = 32;

/// The classical detector. It keeps its buffers between tiles.
#[derive(Debug, Default)]
pub struct ClassicDetector {
    pub params: Params,
    s: Scratch,
    pieces: Vec<Piece>,
    words: Vec<Piece>,
    lines: Vec<Piece>,
    /// Per line, the height of its shortest word.
    line_low: Vec<u32>,
    boxes: Vec<Outline>,
    blobs: Vec<Bx>,
    bars: Vec<Bx>,
    parent: Vec<u32>,
    of: Vec<u32>,
    absorbed: Vec<bool>,
}

#[derive(Clone, Copy, Debug)]
struct Outline {
    b: Bx,
    /// It reaches the tile's edge, so part of it may be in the next tile.
    cut: bool,
    /// Lines and shapes inside it.
    contents: u32,
    /// Lines inside it that are above one another.
    stacked: bool,
    /// Other control-sized outlines inside it.
    boxes: u32,
}

impl Outline {
    /// Several controls in one frame: a panel with lines above each other,
    /// a frame around other frames, or a toolbar with three or more things
    /// in a row, or two if the tile's edge cuts it and more may be beyond.
    /// Its contents are hinted, not the frame.
    fn holds_controls(&self) -> bool {
        let many = if self.cut { 2 } else { 3 };
        (self.stacked && self.b.h() >= 40) || self.boxes >= 2 || self.contents >= many
    }
}

impl ClassicDetector {
    pub fn new(params: Params) -> Self {
        Self {
            params,
            ..Self::default()
        }
    }
}

/// Whether a component is an outline: it reaches every side of its box,
/// along most of the side, and has almost nothing inside. A side on the
/// tile's edge counts as reached, since the rest may be in the next tile,
/// but not two opposite sides.
fn is_outline(c: &Comp, w: u32, h: u32) -> bool {
    if c.w() < BOX_MIN || c.h() < BOX_MIN {
        return false;
    }
    let (cut_l, cut_r) = (c.x0 == 0, c.x1 + 1 == w);
    let (cut_t, cut_b) = (c.y0 == 0, c.y1 + 1 == h);
    if (cut_l && cut_r) || (cut_t && cut_b) {
        return false;
    }
    // Three quarters, in integers: 4 * covered >= 3 * length.
    let enough = |covered: u32, len: u32, cut: bool| cut || 4 * covered >= 3 * len;
    enough(c.top[0].max(c.top[1]), c.w(), cut_t)
        && enough(c.bottom[0].max(c.bottom[1]), c.w(), cut_b)
        && enough(c.left, c.h(), cut_l)
        && enough(c.right, c.h(), cut_r)
        && 10 * c.inner <= c.inner_area().max(40)
}

fn bx(c: &Comp) -> Bx {
    Bx {
        x0: c.x0,
        y0: c.y0,
        x1: c.x1,
        y1: c.y1,
    }
}

fn rect(b: &Bx) -> Rect<Tile> {
    // Tiles are far smaller than i32::MAX.
    Rect::at(b.x0 as i32, b.y0 as i32, b.w(), b.h())
}

fn detection(b: &Bx, confidence: f32, kind: DetectionKind) -> Detection<Tile> {
    let r = rect(b);
    Detection {
        bounds: r,
        click_point: Point::at(r.x + (r.w / 2) as i32, r.y + (r.h / 2) as i32),
        confidence,
        kind,
    }
}

fn compact(b: &Bx) -> bool {
    let (w, h) = (b.w(), b.h());
    (ICON_MIN..=ICON_MAX).contains(&w)
        && (ICON_MIN..=ICON_MAX).contains(&h)
        && w <= 2 * h
        && h <= 2 * w
}

impl ClassicDetector {
    /// Sorts components into outlines, pieces of text and other shapes.
    fn sort_components(&mut self, w: u32, h: u32) {
        self.pieces.clear();
        self.boxes.clear();
        self.blobs.clear();
        self.bars.clear();
        for c in &self.s.comps {
            let b = bx(c);
            if is_outline(c, w, h) {
                self.boxes.push(Outline {
                    b,
                    cut: c.x0 == 0 || c.y0 == 0 || c.x1 + 1 == w || c.y1 + 1 == h,
                    contents: 0,
                    stacked: false,
                    boxes: 0,
                });
                continue;
            }
            let (cw, ch) = (c.w(), c.h());
            let dot = cw <= 3 && ch <= 3;
            let dash = ch <= 2 && cw <= 8;
            // Across the whole tile, or far wider than tall: a bar, a rule
            // or a strip of controls, whose parts are found on their own.
            let spans = (c.x0 == 0 && c.x1 + 1 == w) || (c.y0 == 0 && c.y1 + 1 == h);
            if spans || (ch >= 3 && cw > BAR * ch) {
                continue;
            }
            // A short flat bar, antialiased lines included, may be part of
            // an icon of bars above each other.
            if ch <= 4 && cw >= 3 * ch && (SHORT_BAR_MIN..=SHORT_BAR_MAX).contains(&cw) {
                self.bars.push(b);
                continue;
            }
            if ch <= 2 || (cw <= 2 && ch > TEXT_MAX_H) {
                // A dash is text; longer rules are separators.
                if dash {
                    self.pieces.push(Piece {
                        b,
                        core: 0,
                        parts: 1,
                    });
                }
                continue;
            }
            if ch <= TEXT_MAX_H {
                self.pieces.push(Piece {
                    b,
                    core: if dot { 0 } else { ch },
                    parts: 1,
                });
            } else if compact(&b) {
                self.blobs.push(b);
            }
        }
        self.pieces.sort_by_key(|p| p.b.x0);
        self.stack_bars();
    }

    /// Two or more short bars above each other, close together and of a
    /// similar width, are one icon: a menu, list or alignment icon.
    fn stack_bars(&mut self) {
        self.bars.sort_by_key(|b| (b.y0, b.x0));
        let n = self.bars.len();
        let mut used = vec![false; n];
        for i in 0..n {
            if used[i] {
                continue;
            }
            let mut group = self.bars[i];
            let mut count = 1;
            let mut last = self.bars[i];
            for (b, u) in self.bars.iter().zip(used.iter_mut()).skip(i + 1) {
                if *u || b.y0 > last.y1 + 6 {
                    continue;
                }
                if b.y0 > last.y1 && 2 * b.h_overlap(&last) >= b.w().min(last.w()) {
                    let b = *b;
                    *u = true;
                    group = group.union(&b);
                    last = b;
                    count += 1;
                }
            }
            if count >= 2 && compact(&group) {
                self.blobs.push(group);
            }
        }
    }

    fn group_text(&mut self) {
        self.words.clear();
        self.lines.clear();
        let max_word = text::word_gap(TEXT_MAX_H);
        text::join(
            &self.pieces,
            text::words,
            max_word,
            &mut self.parent,
            &mut self.of,
            &mut self.words,
        );
        let max_line = text::line_gap(TEXT_MAX_H);
        text::join(
            &self.words,
            text::lines,
            max_line,
            &mut self.parent,
            &mut self.of,
            &mut self.lines,
        );
        self.split_icon_rows();
    }

    /// A line that is mostly icons is a toolbar, not text: its words are
    /// joined again only where they nearly touch, as one icon's parts do,
    /// so each icon is a line of its own. Also notes, per line, the height
    /// of its shortest word.
    fn split_icon_rows(&mut self) {
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); self.lines.len()];
        for (w, &l) in self.of.iter().enumerate() {
            members[l as usize].push(w);
        }
        let mut lines = Vec::with_capacity(self.lines.len());
        self.line_low.clear();
        for (line, words) in self.lines.iter().zip(&members) {
            let lowest = |ws: &[usize]| {
                ws.iter()
                    .map(|&w| &self.words[w])
                    .filter(|p| p.core > 0)
                    .map(|p| p.b.h())
                    .min()
                    .unwrap_or(0)
            };
            let icons: u32 = words
                .iter()
                .map(|&w| &self.words[w])
                .filter(|p| text::icon_like(p))
                .map(|p| p.b.w())
                .sum();
            if words.len() < 2 || 2 * icons < line.b.w() {
                lines.push(*line);
                self.line_low.push(lowest(words));
                continue;
            }
            // Words are sorted by x0, so a row is regrouped left to right.
            let gap = text::icon_gap(line.core);
            let mut start = 0;
            while start < words.len() {
                let mut group = self.words[words[start]];
                let mut end = start + 1;
                while end < words.len() && self.words[words[end]].b.x0 <= group.b.x1 + gap + 1 {
                    let p = self.words[words[end]];
                    group.b = group.b.union(&p.b);
                    group.core = group.core.max(p.core);
                    group.parts += p.parts;
                    end += 1;
                }
                lines.push(group);
                self.line_low.push(lowest(&words[start..end]));
                start = end;
            }
        }
        self.lines = lines;
    }

    /// Lines and shapes inside a control-sized outline belong to its
    /// smallest one; outlines that hold stacked lines or other outlines are
    /// panels.
    fn nest(&mut self) {
        let control = |b: &Bx| b.w() <= BOX_MAX_W && b.h() <= BOX_MAX_H;
        let n_lines = self.lines.len();
        self.absorbed.clear();
        self.absorbed.resize(n_lines + self.blobs.len(), false);
        let mut owner: Vec<Option<usize>> = vec![None; n_lines + self.blobs.len()];
        let inner: Vec<Bx> = self
            .lines
            .iter()
            .map(|l| l.b)
            .chain(self.blobs.iter().copied())
            .collect();
        for (i, item) in inner.iter().enumerate() {
            let mut best: Option<usize> = None;
            for (k, o) in self.boxes.iter().enumerate() {
                if control(&o.b)
                    && o.b.holds(item)
                    && *item != o.b
                    && best.is_none_or(|b| {
                        self.boxes[b].b.w() * self.boxes[b].b.h() > o.b.w() * o.b.h()
                    })
                {
                    best = Some(k);
                }
            }
            owner[i] = best;
        }
        for (i, own) in owner.iter().enumerate() {
            let Some(k) = *own else { continue };
            let o = &mut self.boxes[k];
            o.contents += 1;
            if i < n_lines {
                let others_above = inner[..n_lines]
                    .iter()
                    .zip(&owner)
                    .any(|(l, ok)| *ok == Some(k) && l.v_overlap(&inner[i]) == 0);
                o.stacked |= others_above;
            }
        }
        let n = self.boxes.len();
        for k in 0..n {
            let outer = self.boxes[k].b;
            self.boxes[k].boxes = (0..n)
                .filter(|&j| {
                    j != k
                        && control(&self.boxes[j].b)
                        && outer.holds(&self.boxes[j].b)
                        && self.boxes[j].b != outer
                })
                .count() as u32;
        }
        for (i, own) in owner.iter().enumerate() {
            if let Some(k) = *own {
                // A panel's or a toolbar's contents are hinted on their own.
                self.absorbed[i] = !self.boxes[k].holds_controls();
            }
        }
    }

    /// `w` is the tile's width: a line that reaches a side of the tile may
    /// go on in the next one, so it counts as wide at half the width.
    fn line_confidence(&self, i: usize, w: u32) -> Option<f32> {
        let l = &self.lines[i];
        if l.core == 0 || l.b.w() < LONE_MIN_W || l.b.h() < LONE_MIN_H {
            return None;
        }
        let h = l.b.h().max(1);
        // One compact shape, or several that make an icon's height.
        if compact(&l.b) && (l.parts == 1 || h >= text::ICON_LIKE_MIN) {
            return Some(confidence::ICON);
        }
        // Every word taller than a control's text: a heading, or lettering
        // in a picture or on a 3D model.
        if self.line_low[i] > LABEL_MAX_H {
            return None;
        }
        let cut = |p: &Piece| p.b.x0 == 0 || p.b.x1 + 1 == w;
        let wide = |p: &Piece| {
            let need = if cut(p) { WIDE / 2 } else { WIDE };
            p.b.w() >= need * p.b.h().max(1)
        };
        let stacked = wide(l)
            && self.lines.iter().enumerate().any(|(j, m)| {
                j != i
                    && wide(m)
                    && l.b.v_gap(&m.b) <= h
                    && l.b.v_overlap(&m.b) == 0
                    && 2 * l.b.h_overlap(&m.b) >= l.b.w().min(m.b.w())
            });
        Some(if stacked {
            confidence::PROSE
        } else if l.b.w() >= LONG * h {
            confidence::LONG_LINE
        } else {
            confidence::LABEL
        })
    }

    fn emit(&self, w: u32, out: &mut Vec<Detection<Tile>>) {
        let floor = self.params.floor;
        let mut push = |b: &Bx, c: f32, kind| {
            if c >= floor {
                out.push(detection(b, c, kind));
            }
        };
        for o in &self.boxes {
            let control = o.b.w() <= BOX_MAX_W && o.b.h() <= BOX_MAX_H;
            if !control || o.holds_controls() {
                continue;
            }
            let (w, h) = (o.b.w(), o.b.h());
            let c = if o.contents > 0 {
                confidence::FILLED_BOX
            } else if w <= 24 && h <= 24 && w <= h + h / 2 && h <= w + w / 2 {
                confidence::CHECK_BOX
            } else if w >= 2 * h {
                confidence::FIELD
            } else {
                confidence::EMPTY_BOX
            };
            push(&o.b, c, DetectionKind::Element);
        }
        let n_lines = self.lines.len();
        for i in 0..n_lines {
            if self.absorbed[i] {
                continue;
            }
            if let Some(c) = self.line_confidence(i, w) {
                push(&self.lines[i].b, c, DetectionKind::Element);
            }
        }
        for (k, b) in self.blobs.iter().enumerate() {
            if !self.absorbed[n_lines + k] {
                push(b, confidence::ICON, DetectionKind::Element);
            }
        }
        for wd in &self.words {
            if wd.core >= 5 {
                push(&wd.b, confidence::WORD, DetectionKind::Word);
            }
        }
    }
}

impl Detector for ClassicDetector {
    fn name(&self) -> &'static str {
        "classic"
    }

    fn detect(
        &mut self,
        tile: &TileImage<'_>,
        scale: Scale<space::Image>,
        out: &mut Vec<Detection<Tile>>,
    ) -> Result<(), DetectError> {
        tile.check()?;
        let (w, h) = (tile.width, tile.height);
        if w == 0 || h == 0 {
            return Ok(());
        }
        let t = if scale.get() > 1.01 {
            self.params.edge_scaled
        } else {
            self.params.edge
        };
        components::luma(tile, &mut self.s.luma);
        components::edge_runs(&self.s.luma, w as usize, h as usize, t, &mut self.s.runs);
        components::components(&mut self.s);
        self.sort_components(w, h);
        self.group_text();
        self.nest();
        self.emit(w, out);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
