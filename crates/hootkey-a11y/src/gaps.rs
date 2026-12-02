// SPDX-License-Identifier: GPL-3.0-or-later
//! A monitor's gaps (docs/PLAN.md, "Gaps"): the visible area of each
//! window, less what accessibility knows, counted in whole cells of
//! [`CELL_LOGICAL`] logical pixels, as Spike F counted them. Any target of
//! 16 × 16 logical pixels holds a whole cell, around its middle too; the
//! slivers between known elements don't.
//!
//! Exact pixel areas would take a mask of the whole monitor, millions of
//! pixels at every composition. Cells take about 58,000 on a 2560 × 1440
//! monitor at 100%.

use hootkey_core::Rect;

/// A cell's side in logical pixels.
pub const CELL_LOGICAL: f64 = 8.0;

/// A cell's side in physical pixels on a monitor at `scale`.
pub fn cell_px(scale: f32) -> u32 {
    let s = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    (CELL_LOGICAL * s).round().max(1.0) as u32
}

/// One monitor's cells, in its physical pixels.
#[derive(Clone, Debug)]
pub struct GapCells {
    size: (u32, u32),
    cell: u32,
    cols: usize,
    rows: usize,
    /// Pixels of each cell that some window shows. Pieces of windows don't
    /// overlap, so a cell is all shown when this is its area.
    shown: Vec<u32>,
    /// Something known touches the cell.
    known: Vec<bool>,
}

impl GapCells {
    pub fn new(size_px: (u32, u32), cell_px: u32) -> Self {
        let cell = cell_px.max(1);
        let cols = size_px.0.div_ceil(cell) as usize;
        let rows = size_px.1.div_ceil(cell) as usize;
        Self {
            size: size_px,
            cell,
            cols,
            rows,
            shown: vec![0; cols * rows],
            known: vec![false; cols * rows],
        }
    }

    /// `r`, clipped to the monitor, as cell ranges and pixel edges.
    fn span(&self, r: &Rect) -> Option<(i64, i64, i64, i64)> {
        let c = r.intersection(&Rect::new(0, 0, self.size.0, self.size.1))?;
        let (x0, y0) = (i64::from(c.x), i64::from(c.y));
        Some((x0, y0, x0 + i64::from(c.w), y0 + i64::from(c.h)))
    }

    /// `piece` of a window's visible area. The pieces passed must not
    /// overlap one another.
    pub fn shown(&mut self, piece: &Rect) {
        let Some((x0, y0, x1, y1)) = self.span(piece) else {
            return;
        };
        let c = i64::from(self.cell);
        let (cx0, cx1) = ((x0 / c) as usize, ((x1 - 1) / c) as usize);
        let (cy0, cy1) = ((y0 / c) as usize, ((y1 - 1) / c) as usize);
        for cy in cy0..=cy1 {
            let top = (cy as i64 * c).max(y0);
            let bottom = ((cy as i64 + 1) * c).min(y1);
            let oy = (bottom - top) as u32;
            let row = cy * self.cols;
            for cx in cx0..=cx1 {
                let left = (cx as i64 * c).max(x0);
                let right = ((cx as i64 + 1) * c).min(x1);
                self.shown[row + cx] += (right - left) as u32 * oy;
            }
        }
    }

    /// Something accessibility knows, at `r`.
    pub fn known(&mut self, r: &Rect) {
        let Some((x0, y0, x1, y1)) = self.span(r) else {
            return;
        };
        let c = i64::from(self.cell);
        let (cx0, cx1) = ((x0 / c) as usize, ((x1 - 1) / c) as usize);
        for cy in (y0 / c) as usize..=((y1 - 1) / c) as usize {
            let row = cy * self.cols;
            self.known[row + cx0..=row + cx1].fill(true);
        }
    }

    fn area(&self, cx: usize, cy: usize) -> u32 {
        let w = (self.size.0 - cx as u32 * self.cell).min(self.cell);
        let h = (self.size.1 - cy as u32 * self.cell).min(self.cell);
        w * h
    }

    fn is_gap(&self, cx: usize, cy: usize) -> bool {
        let i = cy * self.cols + cx;
        !self.known[i] && self.shown[i] >= self.area(cx, cy)
    }

    /// The gap cells as rectangles: each row's runs of them, joined with
    /// the same run in the rows above.
    pub fn rects(&self) -> Vec<Rect> {
        let mut out = Vec::new();
        // Runs still growing downwards: first column, end column, first row.
        let mut open: Vec<(usize, usize, usize)> = Vec::new();
        let mut next: Vec<(usize, usize, usize)> = Vec::new();
        for cy in 0..self.rows {
            next.clear();
            let (mut cx, mut k) = (0, 0);
            while cx < self.cols {
                if !self.is_gap(cx, cy) {
                    cx += 1;
                    continue;
                }
                let a = cx;
                while cx < self.cols && self.is_gap(cx, cy) {
                    cx += 1;
                }
                while k < open.len() && open[k].0 < a {
                    out.push(self.rect(open[k], cy));
                    k += 1;
                }
                if k < open.len() && open[k].0 == a && open[k].1 == cx {
                    next.push(open[k]);
                    k += 1;
                } else {
                    next.push((a, cx, cy));
                }
            }
            for &run in &open[k..] {
                out.push(self.rect(run, cy));
            }
            std::mem::swap(&mut open, &mut next);
        }
        for &run in &open {
            out.push(self.rect(run, self.rows));
        }
        out
    }

    /// A run of columns `a..b` from row `r0` to before row `r1`, in pixels.
    fn rect(&self, (a, b, r0): (usize, usize, usize), r1: usize) -> Rect {
        let c = self.cell;
        let (x0, y0) = (a as u32 * c, r0 as u32 * c);
        let x1 = (b as u32 * c).min(self.size.0);
        let y1 = (r1 as u32 * c).min(self.size.1);
        Rect::new(x0 as i32, y0 as i32, x1 - x0, y1 - y0)
    }
}

#[cfg(test)]
mod tests {
    use hootkey_core::Point;

    use super::*;

    fn area(rects: &[Rect]) -> u64 {
        rects.iter().map(Rect::area).sum()
    }

    #[test]
    fn cells_follow_the_scale() {
        assert_eq!(cell_px(1.0), 8);
        assert_eq!(cell_px(1.5), 12);
        assert_eq!(cell_px(0.0), 8);
    }

    #[test]
    fn an_unknown_window_is_all_gap() {
        let mut g = GapCells::new((100, 60), 8);
        g.shown(&Rect::new(0, 0, 100, 60));
        assert_eq!(g.rects(), vec![Rect::new(0, 0, 100, 60)]);
    }

    #[test]
    fn nothing_shown_is_no_gap() {
        let g = GapCells::new((100, 60), 8);
        assert!(g.rects().is_empty());
    }

    #[test]
    fn a_known_element_takes_every_cell_it_touches() {
        let mut g = GapCells::new((64, 64), 8);
        g.shown(&Rect::new(0, 0, 64, 64));
        // Touches cells 1..=3 across and 1..=2 down.
        g.known(&Rect::new(10, 9, 20, 10));
        let gaps = g.rects();
        assert_eq!(area(&gaps), 64 * 64 - 24 * 16);
        for p in [Point::new(9, 9), Point::new(30, 23), Point::new(12, 12)] {
            assert!(!gaps.iter().any(|r| r.contains(p)), "{p:?}");
        }
        assert!(gaps.iter().any(|r| r.contains(Point::new(32, 12))));
        // The rows above and below the element are single runs.
        assert!(gaps.contains(&Rect::new(0, 0, 64, 8)));
        assert!(gaps.contains(&Rect::new(0, 24, 64, 40)));
    }

    #[test]
    fn two_windows_side_by_side_fill_the_cells_between_them() {
        let mut g = GapCells::new((64, 16), 8);
        // The edge at x = 37 cuts a cell.
        g.shown(&Rect::new(0, 0, 37, 16));
        g.shown(&Rect::new(37, 0, 27, 16));
        assert_eq!(g.rects(), vec![Rect::new(0, 0, 64, 16)]);
    }

    #[test]
    fn a_cell_partly_shown_is_no_gap() {
        let mut g = GapCells::new((32, 8), 8);
        g.shown(&Rect::new(0, 0, 20, 8));
        assert_eq!(g.rects(), vec![Rect::new(0, 0, 16, 8)]);
    }

    #[test]
    fn edge_cells_count_by_what_is_on_the_monitor() {
        // 30 px wide: the last cell is 6 px.
        let mut g = GapCells::new((30, 10), 8);
        g.shown(&Rect::new(-5, -5, 100, 100));
        assert_eq!(g.rects(), vec![Rect::new(0, 0, 30, 10)]);
    }

    #[test]
    fn runs_that_change_width_start_a_new_rectangle() {
        let mut g = GapCells::new((32, 32), 8);
        g.shown(&Rect::new(0, 0, 32, 32));
        g.known(&Rect::new(24, 16, 8, 16));
        let gaps = g.rects();
        assert_eq!(
            gaps,
            vec![Rect::new(0, 0, 32, 16), Rect::new(0, 16, 24, 16)]
        );
    }
}
