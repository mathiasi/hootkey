// SPDX-License-Identifier: GPL-3.0-or-later
//! The detector on tiles drawn here: rectangles for controls, small blocks
//! for letters.

use super::*;

const WHITE: [u8; 3] = [255, 255, 255];
const PANEL: [u8; 3] = [232, 232, 232];
const INK: [u8; 3] = [30, 30, 30];
const BLUE: [u8; 3] = [40, 100, 220];

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        let mut c = Self {
            w,
            h,
            px: vec![255; w * h * 4],
        };
        c.fill(0, 0, w, h, bg);
        c
    }

    fn set(&mut self, x: usize, y: usize, c: [u8; 3]) {
        if x < self.w && y < self.h {
            let i = (y * self.w + x) * 4;
            // BGRA
            self.px[i..i + 3].copy_from_slice(&[c[2], c[1], c[0]]);
        }
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, c: [u8; 3]) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.set(xx, yy, c);
            }
        }
    }

    fn frame(&mut self, x: usize, y: usize, w: usize, h: usize, c: [u8; 3]) {
        self.fill(x, y, w, 1, c);
        self.fill(x, y + h - 1, w, 1, c);
        self.fill(x, y, 1, h, c);
        self.fill(x + w - 1, y, 1, h, c);
    }

    /// `n` letters of 5 × 9 px, 2 px apart, from `x`; returns the end.
    fn word(&mut self, x: usize, y: usize, n: usize, c: [u8; 3]) -> usize {
        for i in 0..n {
            self.fill(x + i * 7, y, 5, 9, c);
        }
        x + n * 7 - 2
    }

    /// Words of `n` letters each, a space of 5 px between them.
    fn line(&mut self, x: usize, y: usize, words: &[usize], c: [u8; 3]) -> usize {
        let mut at = x;
        for &n in words {
            at = self.word(at, y, n, c) + 6;
        }
        at - 6
    }

    fn invert(&mut self) {
        for p in self.px.as_chunks_mut::<4>().0 {
            for v in &mut p[..3] {
                *v = 255 - *v;
            }
        }
    }

    fn detect(&self) -> Vec<Detection<Tile>> {
        let tile = TileImage {
            bgra: &self.px,
            stride: self.w * 4,
            width: self.w as u32,
            height: self.h as u32,
        };
        let mut d = ClassicDetector::default();
        let mut out = Vec::new();
        d.detect(&tile, Scale::new(1.0), &mut out).unwrap();
        out
    }
}

fn elements(d: &[Detection<Tile>]) -> Vec<(Rect<Tile>, f32)> {
    d.iter()
        .filter(|d| d.kind == DetectionKind::Element)
        .map(|d| (d.bounds, d.confidence))
        .collect()
}

fn words(d: &[Detection<Tile>]) -> usize {
    d.iter().filter(|d| d.kind == DetectionKind::Word).count()
}

#[test]
fn a_filled_button_is_one_element_and_its_label_is_not_another() {
    let mut c = Canvas::new(256, 256, WHITE);
    c.fill(40, 50, 100, 26, BLUE);
    c.line(52, 58, &[4, 3], WHITE);
    let d = c.detect();
    // The outline's edges sit one pixel above and left of the fill.
    assert_eq!(
        elements(&d),
        vec![(Rect::at(39, 49, 101, 27), confidence::FILLED_BOX)]
    );
    assert_eq!(words(&d), 2);
    let e = d.iter().find(|d| d.kind == DetectionKind::Element).unwrap();
    assert_eq!(e.click_point, Point::at(89, 62));
}

#[test]
fn dark_and_light_themes_give_the_same_detections() {
    let mut c = Canvas::new(256, 200, PANEL);
    c.frame(20, 20, 120, 24, INK);
    c.line(26, 27, &[3, 5], INK);
    c.line(20, 80, &[4], INK);
    c.line(80, 80, &[4], INK);
    c.frame(20, 120, 14, 14, INK);
    let light = c.detect();
    c.invert();
    assert_eq!(c.detect(), light);
    assert_eq!(elements(&light).len(), 4);
}

#[test]
fn empty_outlines_are_fields_and_check_boxes() {
    let mut c = Canvas::new(256, 256, WHITE);
    c.frame(20, 20, 160, 26, INK);
    c.frame(20, 80, 14, 14, INK);
    let got = elements(&c.detect());
    assert_eq!(
        got,
        vec![
            (Rect::at(19, 19, 161, 27), confidence::FIELD),
            (Rect::at(19, 79, 15, 15), confidence::CHECK_BOX),
        ]
    );
}

#[test]
fn menu_entries_far_apart_are_labels_of_their_own() {
    let mut c = Canvas::new(256, 64, WHITE);
    let mut x = 10;
    for n in [4, 4, 4] {
        x = c.word(x, 20, n, INK) + 24;
    }
    let got = elements(&c.detect());
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|(_, conf)| *conf == confidence::LABEL));
}

#[test]
fn prose_ranks_below_labels() {
    let mut c = Canvas::new(256, 128, WHITE);
    for row in 0..3 {
        c.line(4, 10 + row * 16, &[5, 7, 4, 6, 5], INK);
    }
    let got = elements(&c.detect());
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|(_, conf)| *conf == confidence::PROSE));
}

#[test]
fn a_compact_shape_alone_is_an_icon() {
    let mut c = Canvas::new(128, 128, WHITE);
    // A diamond, 17 px across.
    for dy in 0..17usize {
        let half = 8 - dy.abs_diff(8);
        c.fill(60 - half, 40 + dy, 2 * half + 1, 1, INK);
    }
    let got = elements(&c.detect());
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1, confidence::ICON);
}

fn diamond(c: &mut Canvas, x: usize, y: usize, size: usize) {
    let r = size / 2;
    for dy in 0..size {
        let half = r - dy.abs_diff(r).min(r);
        c.fill(x + r - half, y + dy, 2 * half + 1, 1, INK);
    }
}

#[test]
fn a_toolbar_row_is_split_into_its_icons() {
    // Five 25 px icons 12 px apart: close enough to join as words of text.
    let mut c = Canvas::new(256, 64, WHITE);
    for k in 0..5 {
        diamond(&mut c, 10 + k * 37, 20, 25);
    }
    let got = elements(&c.detect());
    assert_eq!(got.len(), 5);
    assert!(got.iter().all(|(_, conf)| *conf == confidence::ICON));
}

#[test]
fn a_line_with_short_words_stays_one_label() {
    // Words of 4, 2, 2 and 5 letters: the short ones are about as wide as
    // tall, but the line is mostly not icons.
    let mut c = Canvas::new(256, 64, WHITE);
    c.line(10, 20, &[4, 2, 2, 5], INK);
    let got = elements(&c.detect());
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1, confidence::LABEL);
}

#[test]
fn the_one_edge_that_shows_of_a_faint_box_does_not_join_two_buttons() {
    // Buttons of a fill too light to see, a label each, and between them
    // only the first box's right edge, 1 px wide and as tall as the box:
    // at 150% a light fill's edge can land on a pixel of its own like this.
    // The edge 5 px after the text tries the words' gap, 6 px the lines'.
    for after in [6, 7] {
        let mut c = Canvas::new(256, 64, WHITE);
        let end = c.line(10, 24, &[7], INK);
        let edge = end + after;
        c.fill(edge, 16, 1, 24, INK);
        let next = edge + 17;
        c.line(next, 24, &[5], INK);
        let got = elements(&c.detect());
        assert_eq!(got.len(), 2, "{after}: {got:?}");
        let inside = |r: &Rect<Tile>, x: usize| r.x <= x as i32 && x as i32 <= r.x + r.w as i32;
        assert!(got.iter().all(|(r, _)| !(inside(r, 10) && inside(r, next))));
        assert!(got.iter().all(|(_, conf)| *conf == confidence::LABEL));
    }
}

#[test]
fn lettering_taller_than_text_is_no_label() {
    // Two words of 30 px letters, as on a 3D model or in a heading: each
    // letter an L, so it isn't an outline.
    let mut c = Canvas::new(256, 80, WHITE);
    for (x, n) in [(10, 4), (110, 3)] {
        for i in 0..n {
            c.fill(x + i * 22, 20, 5, 30, INK);
            c.fill(x + i * 22, 45, 18, 5, INK);
        }
    }
    assert!(elements(&c.detect()).is_empty());
}

#[test]
fn a_smooth_gradient_has_nothing_in_it() {
    let mut c = Canvas::new(256, 256, WHITE);
    for y in 0..256 {
        for x in 0..256 {
            let v = (40 + (x + y) / 4) as u8;
            c.set(x, y, [v, v, v.saturating_add(10)]);
        }
    }
    assert!(c.detect().is_empty());
}

#[test]
fn a_button_cut_by_the_tile_edge_is_still_a_box() {
    let mut c = Canvas::new(200, 100, WHITE);
    c.fill(150, 30, 90, 26, BLUE);
    c.line(160, 38, &[6], WHITE);
    let got = elements(&c.detect());
    assert_eq!(
        got,
        vec![(Rect::at(149, 29, 51, 27), confidence::FILLED_BOX)]
    );
}

#[test]
fn a_panel_is_not_a_target_but_its_buttons_are() {
    let mut c = Canvas::new(256, 256, WHITE);
    c.frame(10, 10, 230, 200, INK);
    c.frame(30, 30, 80, 24, INK);
    c.line(38, 37, &[3], INK);
    c.frame(130, 30, 80, 24, INK);
    c.line(138, 37, &[5], INK);
    let got = elements(&c.detect());
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|(_, conf)| *conf == confidence::FILLED_BOX));
}

#[test]
fn a_short_buffer_is_an_error() {
    let px = [0u8; 10];
    let tile = TileImage {
        bgra: &px,
        stride: 16,
        width: 4,
        height: 2,
    };
    let mut out = Vec::new();
    assert!(
        ClassicDetector::default()
            .detect(&tile, Scale::new(1.0), &mut out)
            .is_err()
    );
}
