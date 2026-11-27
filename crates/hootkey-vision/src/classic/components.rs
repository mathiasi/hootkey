// SPDX-License-Identifier: GPL-3.0-or-later
//! Luma, edges, and the edges' 8-connected components, each with its box
//! and what the rules ask of its shape. Runs of edge pixels are labelled,
//! not single pixels, so a tile costs about one pass over its pixels.

use crate::TileImage;

/// Edge pixels `x0..=x1` of row `y`, and the component they belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub y: u32,
    pub x0: u32,
    pub x1: u32,
    pub comp: u32,
}

/// One connected component of edge pixels. Bounds are inclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Comp {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub px: u32,
    /// Pixels in the box's first and second row, and its last two.
    pub top: [u32; 2],
    pub bottom: [u32; 2],
    /// Rows with a pixel near the box's left or right side.
    pub left: u32,
    pub right: u32,
    /// Pixels well inside the box: an outline has almost none.
    pub inner: u32,
    last_left: u32,
    last_right: u32,
}

impl Comp {
    fn new(r: &Run) -> Self {
        Self {
            x0: r.x0,
            y0: r.y,
            x1: r.x1,
            y1: r.y,
            px: r.x1 - r.x0 + 1,
            last_left: u32::MAX,
            last_right: u32::MAX,
            ..Self::default()
        }
    }

    fn grow(&mut self, r: &Run) {
        self.x0 = self.x0.min(r.x0);
        self.x1 = self.x1.max(r.x1);
        self.y0 = self.y0.min(r.y);
        self.y1 = self.y1.max(r.y);
        self.px += r.x1 - r.x0 + 1;
    }

    pub fn w(&self) -> u32 {
        self.x1 - self.x0 + 1
    }

    pub fn h(&self) -> u32 {
        self.y1 - self.y0 + 1
    }

    /// How far in from a side a pixel still counts for that side: rounded
    /// corners and pills reach their box's side only near its middle.
    pub fn side_band(&self) -> u32 {
        (self.w().min(self.h()) / 4).max(2)
    }

    /// How far in the inside starts.
    pub fn inner_margin(&self) -> u32 {
        (self.w().min(self.h()) / 5).max(3)
    }

    pub fn inner_area(&self) -> u32 {
        let m = 2 * self.inner_margin();
        self.w().saturating_sub(m) * self.h().saturating_sub(m)
    }

    /// The second pass: what a run adds to its component's sides and inside,
    /// now that the box is known.
    fn sides(&mut self, r: &Run) {
        let len = r.x1 - r.x0 + 1;
        if r.y == self.y0 {
            self.top[0] += len;
        } else if r.y == self.y0 + 1 {
            self.top[1] += len;
        }
        if r.y == self.y1 {
            self.bottom[0] += len;
        } else if r.y + 1 == self.y1 {
            self.bottom[1] += len;
        }
        let band = self.side_band();
        if r.x0 <= self.x0 + band && self.last_left != r.y {
            self.left += 1;
            self.last_left = r.y;
        }
        if r.x1 + band >= self.x1 && self.last_right != r.y {
            self.right += 1;
            self.last_right = r.y;
        }
        let m = self.inner_margin();
        if r.y >= self.y0 + m && r.y + m <= self.y1 {
            let (lo, hi) = (self.x0 + m, self.x1.saturating_sub(m));
            let (a, b) = (r.x0.max(lo), r.x1.min(hi));
            if a <= b && lo <= hi {
                self.inner += b - a + 1;
            }
        }
    }
}

/// Reused buffers, so a tile allocates nothing once they have grown.
#[derive(Debug, Default)]
pub(crate) struct Scratch {
    pub luma: Vec<u8>,
    pub runs: Vec<Run>,
    parent: Vec<u32>,
    index: Vec<u32>,
    pub comps: Vec<Comp>,
}

/// BT.601 luma of every pixel, row by row without the stride.
pub(crate) fn luma(tile: &TileImage<'_>, out: &mut Vec<u8>) {
    let (w, h) = (tile.width as usize, tile.height as usize);
    out.clear();
    out.reserve(w * h);
    for y in 0..h {
        let row = &tile.bgra[y * tile.stride..y * tile.stride + w * 4];
        out.extend(row.as_chunks::<4>().0.iter().map(|p| {
            let v = u32::from(p[2]) * 77 + u32::from(p[1]) * 150 + u32::from(p[0]) * 29 + 128;
            (v >> 8) as u8
        }));
    }
}

/// Runs of edge pixels: a pixel whose right or lower neighbour differs from
/// it by at least `t`. Only the size of a difference counts, not its sign,
/// so light-on-dark and dark-on-light give the same edges.
pub(crate) fn edge_runs(luma: &[u8], w: usize, h: usize, t: u8, runs: &mut Vec<Run>) {
    runs.clear();
    for y in 0..h {
        let row = &luma[y * w..(y + 1) * w];
        let below = (y + 1 < h).then(|| &luma[(y + 1) * w..(y + 2) * w]);
        let mut start = None;
        for x in 0..w {
            let v = row[x];
            let edge = (x + 1 < w && v.abs_diff(row[x + 1]) >= t)
                || below.is_some_and(|b| v.abs_diff(b[x]) >= t);
            match (edge, start) {
                (true, None) => start = Some(x),
                (false, Some(s)) => {
                    runs.push(run(y, s, x - 1));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            runs.push(run(y, s, w - 1));
        }
    }
}

fn run(y: usize, x0: usize, x1: usize) -> Run {
    // Tiles are far smaller than u32::MAX.
    Run {
        y: y as u32,
        x0: x0 as u32,
        x1: x1 as u32,
        comp: 0,
    }
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        let p = parent[parent[i as usize] as usize];
        parent[i as usize] = p;
        i = p;
    }
    i
}

fn union(parent: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(parent, a), find(parent, b));
    if ra != rb {
        let (lo, hi) = (ra.min(rb), ra.max(rb));
        parent[hi as usize] = lo;
    }
}

/// Labels `s.runs` (row order, as [`edge_runs`] makes them) into
/// 8-connected components in `s.comps`, and sets each run's `comp`.
pub(crate) fn components(s: &mut Scratch) {
    let n = s.runs.len();
    s.parent.clear();
    s.parent.extend(0..n as u32);
    let (mut prev, mut prev_end) = (0, 0);
    let mut i = 0;
    while i < n {
        let y = s.runs[i].y;
        let start = i;
        while i < n && s.runs[i].y == y {
            i += 1;
        }
        if prev_end > prev && s.runs[prev].y + 1 == y {
            let mut p = prev;
            for r in start..i {
                let (x0, x1) = (s.runs[r].x0, s.runs[r].x1);
                while p < prev_end && s.runs[p].x1 + 1 < x0 {
                    p += 1;
                }
                let mut q = p;
                while q < prev_end && s.runs[q].x0 <= x1 + 1 {
                    union(&mut s.parent, r as u32, q as u32);
                    q += 1;
                }
            }
        }
        (prev, prev_end) = (start, i);
    }

    s.comps.clear();
    s.index.clear();
    s.index.resize(n, u32::MAX);
    for r in 0..n {
        let root = find(&mut s.parent, r as u32) as usize;
        let run = s.runs[r];
        let c = if s.index[root] == u32::MAX {
            s.index[root] = s.comps.len() as u32;
            s.comps.push(Comp::new(&run));
            s.index[root]
        } else {
            let c = s.index[root];
            s.comps[c as usize].grow(&run);
            c
        };
        s.runs[r].comp = c;
    }
    for r in &s.runs {
        s.comps[r.comp as usize].sides(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(rows: &[&str]) -> Vec<Comp> {
        // '#' is an edge pixel: luma 255 next to 0 would mark neighbours
        // too, so the runs are built directly.
        let mut s = Scratch::default();
        for (y, row) in rows.iter().enumerate() {
            let b = row.as_bytes();
            let mut x = 0;
            while x < b.len() {
                if b[x] == b'#' {
                    let x0 = x;
                    while x < b.len() && b[x] == b'#' {
                        x += 1;
                    }
                    s.runs.push(run(y, x0, x - 1));
                } else {
                    x += 1;
                }
            }
        }
        components(&mut s);
        s.comps
    }

    #[test]
    fn diagonal_neighbours_join() {
        let c = label(&["#...", ".#..", "..#.", "...#"]);
        assert_eq!(c.len(), 1);
        assert_eq!(
            (c[0].x0, c[0].y0, c[0].x1, c[0].y1, c[0].px),
            (0, 0, 3, 3, 4)
        );
    }

    #[test]
    fn a_u_shape_is_one_component() {
        let c = label(&["#..#", "#..#", "####"]);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].px, 8);
    }

    #[test]
    fn a_gap_of_one_pixel_keeps_two_apart() {
        let c = label(&["##.##", "##.##"]);
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn an_outline_covers_its_sides_and_not_its_inside() {
        let mut rows = vec!["####################"];
        rows.extend(std::iter::repeat_n("#..................#", 10));
        rows.push("####################");
        let c = label(&rows);
        assert_eq!(c.len(), 1);
        let o = c[0];
        assert_eq!((o.w(), o.h()), (20, 12));
        assert_eq!(o.top[0], 20);
        assert_eq!(o.bottom[0], 20);
        assert_eq!(o.left, 12);
        assert_eq!(o.right, 12);
        assert_eq!(o.inner, 0);
    }

    #[test]
    fn edges_ignore_the_sign_of_a_difference() {
        let (w, h) = (6, 3);
        let light: Vec<u8> = (0..w * h)
            .map(|i| if i % w == 3 { 30 } else { 230 })
            .collect();
        let dark: Vec<u8> = light.iter().map(|v| 255 - v).collect();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        edge_runs(&light, w, h, 20, &mut a);
        edge_runs(&dark, w, h, 20, &mut b);
        assert_eq!(a, b);
        assert_eq!(a[0], run(0, 2, 3));
    }

    #[test]
    fn luma_skips_the_stride() {
        // Two pixels per row, a stride of three: the third is padding.
        let px = [
            255, 255, 255, 0, 0, 0, 0, 0, 9, 9, 9, 9, //
            0, 0, 255, 0, 255, 0, 0, 0, 9, 9, 9, 9,
        ];
        let tile = TileImage {
            bgra: &px,
            stride: 12,
            width: 2,
            height: 2,
        };
        let mut out = Vec::new();
        luma(&tile, &mut out);
        // White, black, then pure red and pure blue.
        assert_eq!(out, vec![255, 0, 77, 29]);
    }
}
