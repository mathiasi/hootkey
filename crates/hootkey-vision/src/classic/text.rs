// SPDX-License-Identifier: GPL-3.0-or-later
//! Text: small components merged sideways, first into words, then words
//! into lines. A stroke's height doesn't set the gap beside it (D-051).

/// A box with inclusive bounds, in tile pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bx {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl Bx {
    pub fn w(&self) -> u32 {
        self.x1 - self.x0 + 1
    }

    pub fn h(&self) -> u32 {
        self.y1 - self.y0 + 1
    }

    pub fn union(&self, o: &Bx) -> Bx {
        Bx {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }

    /// Whether `o` lies within this box.
    pub fn holds(&self, o: &Bx) -> bool {
        o.x0 >= self.x0 && o.x1 <= self.x1 && o.y0 >= self.y0 && o.y1 <= self.y1
    }

    /// Rows both boxes span.
    pub fn v_overlap(&self, o: &Bx) -> u32 {
        let (a, b) = (self.y0.max(o.y0), self.y1.min(o.y1));
        if a <= b { b - a + 1 } else { 0 }
    }

    /// Columns both boxes span.
    pub fn h_overlap(&self, o: &Bx) -> u32 {
        let (a, b) = (self.x0.max(o.x0), self.x1.min(o.x1));
        if a <= b { b - a + 1 } else { 0 }
    }

    /// Empty columns between the two, or 0 if they overlap.
    pub fn h_gap(&self, o: &Bx) -> u32 {
        if o.x0 > self.x1 {
            o.x0 - self.x1 - 1
        } else if self.x0 > o.x1 {
            self.x0 - o.x1 - 1
        } else {
            0
        }
    }

    /// Empty rows between the two, or 0 if they overlap.
    pub fn v_gap(&self, o: &Bx) -> u32 {
        if o.y0 > self.y1 {
            o.y0 - self.y1 - 1
        } else if self.y0 > o.y1 {
            self.y0 - o.y1 - 1
        } else {
            0
        }
    }
}

/// A piece of text, or a group of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub b: Bx,
    /// Height of its tallest part that isn't a dot or a dash; 0 if all are.
    pub core: u32,
    /// Components in it.
    pub parts: u32,
}

/// Whether two pieces, `a` left of or level with `b`, belong together, for
/// a gap allowed of `gap(a, b)`.
fn belong(a: &Piece, b: &Piece, gap: fn(&Piece, &Piece) -> u32) -> bool {
    if a.b.h_gap(&b.b) > gap(a, b) {
        return false;
    }
    // A piece inside a large one is a label in a frame, not part of the
    // same word; inside a small one it is a hole or a detail of a letter or
    // an icon.
    let inside = |outer: &Bx, inner: &Bx| outer.holds(inner);
    let small = |o: &Bx| o.w() <= ICON_LIKE_MAX && o.h() <= ICON_LIKE_MAX;
    if inside(&a.b, &b.b) || inside(&b.b, &a.b) {
        return (inside(&a.b, &b.b) && small(&a.b)) || (inside(&b.b, &a.b) && small(&b.b));
    }
    match (a.core, b.core) {
        // Two dots or dashes: only when they touch, as in "...".
        (0, 0) => a.b.h_gap(&b.b) <= 1 && a.b.v_overlap(&b.b) > 0,
        // A dot, dash or accent beside or over a letter: near its rows.
        (0, _) => near_rows(&a.b, &b.b),
        (_, 0) => near_rows(&b.b, &a.b),
        (ha, hb) => {
            let (lo, hi) = (ha.min(hb), ha.max(hb));
            hi <= 3 * lo && a.b.v_overlap(&b.b) * 2 >= a.b.h().min(b.b.h())
        }
    }
}

/// A small mark's middle within a third of a letter's height of its rows.
fn near_rows(mark: &Bx, letter: &Bx) -> bool {
    let mid = mark.y0 + mark.y1;
    let reach = letter.h() / 3 + 1;
    mid + 2 * reach >= 2 * letter.y0 && mid <= 2 * (letter.y1 + reach)
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        let p = parent[parent[i as usize] as usize];
        parent[i as usize] = p;
        i = p;
    }
    i
}

/// Joins `pieces` (sorted by `b.x0`) into groups, appended to `out` sorted
/// by `b.x0`. `of[i]` is set to the group piece `i` went into.
pub(crate) fn join(
    pieces: &[Piece],
    gap: fn(&Piece, &Piece) -> u32,
    max_gap: u32,
    parent: &mut Vec<u32>,
    of: &mut Vec<u32>,
    out: &mut Vec<Piece>,
) {
    let n = pieces.len();
    parent.clear();
    parent.extend(0..n as u32);
    for i in 0..n {
        let reach = pieces[i].b.x1 + max_gap + 1;
        for j in i + 1..n {
            if pieces[j].b.x0 > reach {
                break;
            }
            if belong(&pieces[i], &pieces[j], gap) {
                let (ri, rj) = (find(parent, i as u32), find(parent, j as u32));
                if ri != rj {
                    parent[ri.max(rj) as usize] = ri.min(rj);
                }
            }
        }
    }
    let first = out.len();
    of.clear();
    of.resize(n, u32::MAX);
    // Roots are each group's smallest index, so groups come out by x0.
    for i in 0..n {
        let root = find(parent, i as u32) as usize;
        if root == i {
            of[i] = (out.len() - first) as u32;
            out.push(pieces[i]);
        } else {
            let g = of[root];
            of[i] = g;
            let p = &mut out[first + g as usize];
            p.b = p.b.union(&pieces[i].b);
            p.core = p.core.max(pieces[i].core);
            p.parts += pieces[i].parts;
        }
    }
    out[first..].sort_by_key(|p| p.b.x0);
}

/// Letters of a word are at most this far apart: about a fifth of the
/// text's height, and at least 2 px, since edges close a 1 px gap already.
pub(crate) fn word_gap(core: u32) -> u32 {
    (core / 5).max(2)
}

/// Words of one line or label: about three quarters of the text's height.
/// Menu entries and separate buttons are farther apart.
pub(crate) fn line_gap(core: u32) -> u32 {
    (core * 3 / 4).max(3)
}

/// A word at least as tall as an icon and about as wide as tall: an icon,
/// or a short word of large text. Words of a control's text are wider.
pub(crate) fn icon_like(p: &Piece) -> bool {
    p.core >= ICON_LIKE_MIN && 2 * p.b.w() <= 3 * p.b.h()
}

/// Icons are this tall and up; a shape larger than the largest is no icon.
pub(crate) const ICON_LIKE_MIN: u32 = 14;
pub(crate) const ICON_LIKE_MAX: u32 = 64;

/// Two icon-sized shapes join only when nearly touching, as the letters
/// of large text do; icons in a toolbar sit farther apart.
pub(crate) fn icon_gap(core: u32) -> u32 {
    (core / 10).max(2)
}

/// A piece at least three times as tall as wide is one stroke: a letter
/// such as "l", a rule, or the one edge that shows of a box too faint for
/// the rest, as a light fill's can at 150%.
fn stroke(p: &Piece) -> bool {
    3 * p.b.w() <= p.b.h()
}

/// The height that sets the gap allowed between two pieces. A stroke's
/// doesn't beside a piece that isn't one: a box's edge is as tall as the
/// box, and by its height the gap would reach the next box's text.
fn gap_core(a: &Piece, b: &Piece) -> u32 {
    match (stroke(a), stroke(b)) {
        (true, false) => b.core,
        (false, true) => a.core,
        _ => a.core.max(b.core),
    }
}

pub(crate) fn words(a: &Piece, b: &Piece) -> u32 {
    let core = gap_core(a, b);
    if icon_like(a) && icon_like(b) {
        icon_gap(core)
    } else {
        word_gap(core)
    }
}

/// Two words that are each one stroke are rarely words of one line, and
/// often the facing edges of two boxes: they get the least gap.
pub(crate) fn lines(a: &Piece, b: &Piece) -> u32 {
    if stroke(a) && stroke(b) {
        return line_gap(0);
    }
    line_gap(gap_core(a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x0: u32, y0: u32, x1: u32, y1: u32) -> Piece {
        let b = Bx { x0, y0, x1, y1 };
        let core = if b.w() <= 3 && b.h() <= 3 { 0 } else { b.h() };
        Piece { b, core, parts: 1 }
    }

    fn groups(pieces: &[Piece], gap: fn(&Piece, &Piece) -> u32) -> Vec<Bx> {
        let mut sorted = pieces.to_vec();
        sorted.sort_by_key(|p| p.b.x0);
        let (mut parent, mut of, mut out) = (Vec::new(), Vec::new(), Vec::new());
        join(&sorted, gap, 40, &mut parent, &mut of, &mut out);
        out.iter().map(|g| g.b).collect()
    }

    #[test]
    fn letters_join_into_words_and_words_stay_apart() {
        // Two words of three letters, 10 px tall: 2 px between letters, 5
        // between words.
        let letters = [
            p(0, 0, 5, 9),
            p(8, 0, 13, 9),
            p(16, 0, 21, 9),
            p(27, 0, 32, 9),
            p(35, 0, 40, 9),
            p(43, 0, 48, 9),
        ];
        let words = groups(&letters, words);
        assert_eq!(
            words,
            vec![
                Bx {
                    x0: 0,
                    y0: 0,
                    x1: 21,
                    y1: 9
                },
                Bx {
                    x0: 27,
                    y0: 0,
                    x1: 48,
                    y1: 9
                }
            ]
        );
    }

    #[test]
    fn words_join_into_a_line_and_menu_entries_stay_apart() {
        let words = [p(0, 0, 30, 11), p(36, 0, 70, 11), p(95, 0, 130, 11)];
        let lines = groups(&words, lines);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            Bx {
                x0: 0,
                y0: 0,
                x1: 70,
                y1: 11
            }
        );
    }

    #[test]
    fn a_dot_joins_the_letter_below_it() {
        // An "i": its dot 2 px above the stem.
        let i = [p(4, 0, 5, 1), p(4, 4, 5, 13), p(8, 4, 14, 13)];
        let words = groups(&i, words);
        assert_eq!(
            words,
            vec![Bx {
                x0: 4,
                y0: 0,
                x1: 14,
                y1: 13
            }]
        );
    }

    #[test]
    fn lines_above_each_other_stay_apart() {
        let rows = [p(0, 0, 40, 11), p(0, 16, 40, 27)];
        assert_eq!(groups(&rows, lines).len(), 2);
    }

    #[test]
    fn a_hole_joins_its_letter_and_a_label_in_a_frame_stays_apart() {
        let hole = [p(0, 0, 39, 39), p(12, 12, 27, 27)];
        assert_eq!(groups(&hole, words).len(), 1);
        let framed = [p(0, 0, 199, 29), p(20, 8, 60, 20)];
        assert_eq!(groups(&framed, words).len(), 2);
    }

    #[test]
    fn a_stroke_does_not_widen_the_gap_to_the_next_word() {
        // A label, its box's right edge 4 px after it and as tall as the
        // box, then the next box's label 16 px on: by the edge's height the
        // gap would be 18 px, by the text's it is 8.
        let pieces = [p(0, 6, 40, 16), p(45, 0, 45, 23), p(62, 6, 100, 16)];
        assert_eq!(
            groups(&pieces, lines),
            vec![
                Bx {
                    x0: 0,
                    y0: 0,
                    x1: 45,
                    y1: 23
                },
                Bx {
                    x0: 62,
                    y0: 6,
                    x1: 100,
                    y1: 16
                }
            ]
        );
        // Two edges facing each other across the gap between boxes.
        let edges = [p(45, 0, 45, 23), p(54, 0, 54, 23)];
        assert_eq!(groups(&edges, lines).len(), 2);
    }

    #[test]
    fn a_tall_shape_does_not_join_small_text() {
        let pieces = [p(0, 0, 30, 39), p(33, 14, 60, 23)];
        assert_eq!(groups(&pieces, lines).len(), 2);
    }
}
