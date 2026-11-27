// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact areas, pixel by pixel, one monitor at a time: which window shows
//! at each pixel, and whether that window's accessibility knows it.
//!
//! `hootkey_a11y::geom::uncovered` keeps at most 64 pieces, which is right
//! for visibility but not for measuring area under hundreds of elements.

use hootkey_a11y::geom::ScreenRect;
use hootkey_core::Rect;
use hootkey_tilecache::TileGrid;

use crate::rules::N;

pub const NOBODY: u16 = u16::MAX;

/// A gap counts towards a tile only where it holds a whole cell of this
/// many logical pixels: any 16 × 16 px target holds one, and the slivers
/// between elements don't.
pub const CELL_LOGICAL: f64 = 8.0;

pub struct Masks {
    pub monitor: ScreenRect,
    pub scale: f64,
    pub w: usize,
    pub h: usize,
    /// The topmost window at each pixel, by its index in the run, or
    /// [`NOBODY`].
    pub owner: Vec<u16>,
    /// Per rule: 1 where the window at the pixel knows it.
    pub known: [Vec<u8>; N],
}

/// A connected area of whole gap cells: its pixels and its bounding box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blob {
    pub px: u64,
    pub w: u32,
    pub h: u32,
}

/// One window's pixels on one monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cover {
    pub visible: u64,
    pub known: [u64; N],
    /// Per rule, its largest connected gap: a canvas is one large area,
    /// the space between elements many small ones.
    pub largest: [Blob; N],
}

impl Cover {
    pub fn add(&mut self, other: &Cover) {
        self.visible += other.visible;
        for (a, b) in self.known.iter_mut().zip(other.known) {
            *a += b;
        }
        for (a, b) in self.largest.iter_mut().zip(other.largest) {
            if b.px > a.px {
                *a = b;
            }
        }
    }

    pub fn gap(&self, rule: usize) -> u64 {
        self.visible.saturating_sub(self.known[rule])
    }

    /// The gap's share of the visible area, 0–1; `None` for no area.
    pub fn gap_share(&self, rule: usize) -> Option<f64> {
        (self.visible > 0).then(|| self.gap(rule) as f64 / self.visible as f64)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorCover {
    /// Pixels on no listed window.
    pub nobody: u64,
    pub windows: Cover,
    pub tiles: usize,
    /// Tiles with a whole gap cell in them, per rule.
    pub gap_tiles: [usize; N],
}

fn clip(r: &ScreenRect, monitor: &ScreenRect) -> Option<(usize, usize, usize, usize)> {
    let c = r.intersect(monitor)?;
    let x0 = (c.left - monitor.left) as usize;
    let y0 = (c.top - monitor.top) as usize;
    let x1 = (c.right - monitor.left) as usize;
    let y1 = (c.bottom - monitor.top) as usize;
    Some((x0, y0, x1, y1))
}

impl Masks {
    /// `windows` topmost first; `known[i]` per rule for window `i`, its
    /// rectangles already clipped to the window.
    pub fn new(
        monitor: ScreenRect,
        scale: f64,
        windows: &[ScreenRect],
        known: &[[Vec<ScreenRect>; N]],
    ) -> Self {
        let (w, h) = (monitor.width() as usize, monitor.height() as usize);
        let mut owner = vec![NOBODY; w * h];
        for (i, win) in windows.iter().enumerate().take(usize::from(NOBODY)) {
            let Some((x0, y0, x1, y1)) = clip(win, &monitor) else {
                continue;
            };
            let i = i as u16;
            for y in y0..y1 {
                for o in &mut owner[y * w + x0..y * w + x1] {
                    if *o == NOBODY {
                        *o = i;
                    }
                }
            }
        }
        let known = std::array::from_fn(|rule| {
            let mut mask = vec![0u8; w * h];
            for (i, per_rule) in known.iter().enumerate().take(usize::from(NOBODY)) {
                let i = i as u16;
                for r in &per_rule[rule] {
                    let Some((x0, y0, x1, y1)) = clip(r, &monitor) else {
                        continue;
                    };
                    for y in y0..y1 {
                        let row = y * w + x0..y * w + x1;
                        for (o, k) in owner[row.clone()].iter().zip(&mut mask[row]) {
                            if *o == i {
                                *k = 1;
                            }
                        }
                    }
                }
            }
            mask
        });
        Self {
            monitor,
            scale,
            w,
            h,
            owner,
            known,
        }
    }

    pub fn is_gap(&self, rule: usize, p: usize) -> bool {
        self.owner[p] != NOBODY && self.known[rule][p] == 0
    }

    /// Per window (by index), its pixels on this monitor; and the monitor's.
    pub fn count(&self, windows: usize) -> (Vec<Cover>, MonitorCover) {
        let mut per = vec![Cover::default(); windows];
        let mut mon = MonitorCover::default();
        for (p, &o) in self.owner.iter().enumerate() {
            if o == NOBODY {
                mon.nobody += 1;
                continue;
            }
            let c = &mut per[usize::from(o)];
            c.visible += 1;
            for (k, mask) in c.known.iter_mut().zip(&self.known) {
                *k += u64::from(mask[p]);
            }
        }
        let tiles = self.tiles();
        mon.tiles = tiles.len();
        for rule in 0..N {
            let cells = self.gap_cells(rule);
            mon.gap_tiles[rule] = tiles.iter().filter(|t| cells.any_in(t)).count();
            for (w, blob) in self.blobs(&cells) {
                if blob.px > per[w].largest[rule].px {
                    per[w].largest[rule] = blob;
                }
            }
        }
        for c in &per {
            mon.windows.add(c);
        }
        (per, mon)
    }

    /// Every 4-connected area of gap cells, with the window it is on: the
    /// one at each cell's centre.
    fn blobs(&self, cells: &Cells) -> Vec<(usize, Blob)> {
        let s = cells.size;
        let owner = |c: usize| {
            let (cx, cy) = (c % cells.cw, c / cells.cw);
            self.owner[(cy * s + s / 2) * self.w + cx * s + s / 2]
        };
        let mut seen = vec![false; cells.gap.len()];
        let mut out = Vec::new();
        let mut stack = Vec::new();
        for start in 0..cells.gap.len() {
            if seen[start] || !cells.gap[start] {
                continue;
            }
            let o = owner(start);
            seen[start] = true;
            stack.push(start);
            let (mut n, mut x0, mut y0, mut x1, mut y1) = (0u64, usize::MAX, usize::MAX, 0, 0);
            while let Some(c) = stack.pop() {
                let (cx, cy) = (c % cells.cw, c / cells.cw);
                n += 1;
                (x0, y0, x1, y1) = (x0.min(cx), y0.min(cy), x1.max(cx), y1.max(cy));
                let mut next = |d: usize| {
                    if !seen[d] && cells.gap[d] && owner(d) == o {
                        seen[d] = true;
                        stack.push(d);
                    }
                };
                if cx > 0 {
                    next(c - 1);
                }
                if cx + 1 < cells.cw {
                    next(c + 1);
                }
                if cy > 0 {
                    next(c - cells.cw);
                }
                if cy + 1 < cells.ch {
                    next(c + cells.cw);
                }
            }
            if o != NOBODY {
                let blob = Blob {
                    px: n * (s * s) as u64,
                    w: ((x1 - x0 + 1) * s) as u32,
                    h: ((y1 - y0 + 1) * s) as u32,
                };
                out.push((usize::from(o), blob));
            }
        }
        out
    }

    /// The tile grid, in this monitor's physical pixels.
    pub fn tiles(&self) -> Vec<ScreenRect> {
        let logical = (
            (self.w as f64 / self.scale).round() as u32,
            (self.h as f64 / self.scale).round() as u32,
        );
        let Ok(grid) = TileGrid::new(logical, TileGrid::DEFAULT_TILE, TileGrid::DEFAULT_OVERLAP)
        else {
            return Vec::new();
        };
        let s = self.scale;
        grid.tiles()
            .map(|t: Rect| {
                let px = |v: f64| (v * s).round() as i32;
                ScreenRect::new(
                    px(f64::from(t.x)),
                    px(f64::from(t.y)),
                    px(f64::from(t.x) + f64::from(t.w)).min(self.w as i32),
                    px(f64::from(t.y) + f64::from(t.h)).min(self.h as i32),
                )
            })
            .collect()
    }

    /// Whole cells that are gap everywhere, under `rule`.
    pub fn gap_cells(&self, rule: usize) -> Cells {
        let size = (CELL_LOGICAL * self.scale).round().max(1.0) as usize;
        let (cw, ch) = (self.w / size, self.h / size);
        let mut gap = vec![false; cw * ch];
        for cy in 0..ch {
            for cx in 0..cw {
                gap[cy * cw + cx] = (cy * size..(cy + 1) * size).all(|y| {
                    (cx * size..(cx + 1) * size).all(|x| self.is_gap(rule, y * self.w + x))
                });
            }
        }
        Cells { size, cw, ch, gap }
    }
}

pub struct Cells {
    pub size: usize,
    pub cw: usize,
    pub ch: usize,
    pub gap: Vec<bool>,
}

impl Cells {
    /// Whether a gap cell overlaps `r`, in the monitor's pixels.
    pub fn any_in(&self, r: &ScreenRect) -> bool {
        if r.is_empty() || self.cw == 0 || self.ch == 0 {
            return false;
        }
        let s = self.size as i32;
        let x0 = (r.left.max(0) / s) as usize;
        let y0 = (r.top.max(0) / s) as usize;
        let x1 = (((r.right - 1) / s) as usize).min(self.cw - 1);
        let y1 = (((r.bottom - 1) / s) as usize).min(self.ch - 1);
        (y0..=y1).any(|y| (x0..=x1).any(|x| self.gap[y * self.cw + x]))
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.gap.iter().filter(|g| **g).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: ScreenRect = ScreenRect::new(-100, 0, 100, 100);

    fn r(l: i32, t: i32, rt: i32, b: i32) -> ScreenRect {
        ScreenRect::new(l, t, rt, b)
    }

    fn same(rects: Vec<ScreenRect>) -> [Vec<ScreenRect>; N] {
        std::array::from_fn(|_| rects.clone())
    }

    #[test]
    fn the_topmost_window_owns_its_pixels() {
        // Window 0 covers the left half; window 1 the whole monitor.
        let windows = [r(-100, 0, 0, 100), r(-100, 0, 100, 100)];
        let known = [same(vec![]), same(vec![])];
        let m = Masks::new(MON, 1.0, &windows, &known);
        let (per, mon) = m.count(2);
        assert_eq!(per[0].visible, 100 * 100);
        assert_eq!(per[1].visible, 100 * 100);
        assert_eq!(mon.nobody, 0);
    }

    #[test]
    fn known_counts_only_where_its_window_shows() {
        // Window 1's element lies half under window 0.
        let windows = [r(-100, 0, 0, 100), r(-100, 0, 100, 100)];
        let known = [same(vec![]), same(vec![r(-50, 0, 50, 10)])];
        let m = Masks::new(MON, 1.0, &windows, &known);
        let (per, _) = m.count(2);
        assert_eq!(per[1].known, [50 * 10; N]);
        assert_eq!(per[1].gap(0), 100 * 100 - 500);
    }

    #[test]
    fn overlapping_known_rects_count_once() {
        let windows = [r(-100, 0, 100, 100)];
        let known = [same(vec![r(-100, 0, 0, 10), r(-50, 0, 50, 10)])];
        let m = Masks::new(MON, 1.0, &windows, &known);
        let (per, _) = m.count(1);
        assert_eq!(per[0].known[0], 150 * 10);
    }

    #[test]
    fn parts_off_the_monitor_and_on_no_window_are_left_out() {
        let windows = [r(-300, 0, -50, 50)];
        let known = [same(vec![])];
        let m = Masks::new(MON, 1.0, &windows, &known);
        let (per, mon) = m.count(1);
        assert_eq!(per[0].visible, 50 * 50);
        assert_eq!(mon.nobody, 200 * 100 - 50 * 50);
    }

    #[test]
    fn a_tile_needs_a_whole_gap_cell() {
        // A 300 × 300 monitor: 4 tiles at (0, 0), (44, 0), (0, 44), (44, 44).
        let mon = r(0, 0, 300, 300);
        let windows = [mon];
        // Everything known but a 4-px sliver, then also an 8 × 8 hole.
        let mut known = vec![r(0, 0, 100, 300), r(104, 0, 300, 300)];
        let sliver = [same(known.clone())];
        let m = Masks::new(mon, 1.0, &windows, &sliver);
        assert_eq!(m.count(1).1.gap_tiles, [0; N]);
        known[1] = r(104, 0, 300, 280);
        known.push(r(104, 288, 300, 300));
        known.push(r(104, 280, 280, 288));
        known.push(r(288, 280, 300, 288));
        let hole = [same(known)];
        let m = Masks::new(mon, 1.0, &windows, &hole);
        let cells = m.gap_cells(0);
        assert_eq!(cells.count(), 1);
        // The hole at (280..288, 280..288) is only in the bottom-right tile.
        let (_, mc) = m.count(1);
        assert_eq!(mc.tiles, 4);
        assert_eq!(mc.gap_tiles, [1; N]);
    }

    #[test]
    fn the_largest_gap_is_the_largest_connected_one() {
        // One window, known but for a 40 × 40 hole and a separate 16 × 16 one.
        let mon = r(0, 0, 200, 200);
        let known = vec![
            r(0, 0, 200, 40),
            r(0, 80, 200, 200),
            r(0, 40, 40, 80),
            r(80, 40, 120, 80),
            r(136, 40, 200, 80),
            r(120, 40, 136, 56),
            r(120, 72, 136, 80),
        ];
        // Holes: (40..80, 40..80), and (120..136, 56..72).
        let m = Masks::new(mon, 1.0, &[mon], &[same(known)]);
        let (per, mon_cover) = m.count(1);
        let blob = per[0].largest[1];
        assert_eq!(
            blob,
            Blob {
                px: 40 * 40,
                w: 40,
                h: 40
            }
        );
        assert_eq!(per[0].gap(1), 40 * 40 + 16 * 16);
        assert_eq!(mon_cover.windows.largest[1], blob);
    }

    #[test]
    fn tiles_match_the_plan_on_both_monitor_kinds() {
        let windows: [ScreenRect; 0] = [];
        let known: [[Vec<ScreenRect>; N]; 0] = [];
        let big = Masks::new(r(0, 0, 2560, 1440), 1.0, &windows, &known);
        assert_eq!(big.tiles().len(), 84);
        let panel = Masks::new(r(0, 0, 2560, 1600), 1.5, &windows, &known);
        assert_eq!(panel.tiles().len(), 40);
    }
}
