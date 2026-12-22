// SPDX-License-Identifier: GPL-3.0-or-later
//! Seams: tiles overlap, so an element near a tile's edge is found twice,
//! and one wider than the overlap is cut in two. Both are joined here.
//!
//! Two detections of the same kind from different tiles are one element if
//! - they overlap by an IoU of at least a half (found twice), or
//! - one of them reaches a tile edge that isn't the monitor's, they
//!   overlap across that edge, and along it they share at least half of
//!   the shorter one's extent (cut in two).
//!
//! A piece cut by its tile's edge that lies whole in another tile, which
//! cuts it on fewer sides, is a sliver of something that tile saw better.
//! If that tile found something of the same kind over it, the sliver gives
//! way: it is dropped rather than joined. A tile that sees only a few
//! pixels of a row of buttons can take them for one wide element, and
//! joined, that would make the whole row one box (D-052).

use hootkey_core::Rect;
use hootkey_core::space::{Logical, Tile};
use hootkey_vision::Detection;

/// One tile's detections, in the tile's own pixels and within it.
#[derive(Clone, Copy, Debug)]
pub struct TileDetections<'a> {
    /// The tile, on its monitor.
    pub tile: Rect<Logical>,
    pub detections: &'a [Detection<Tile>],
}

/// A tile's detection that went into a joined one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    /// Its tile's place in what was joined.
    pub tile: usize,
    /// Its place in that tile's detections.
    pub index: usize,
    /// The joined one's place in the list. One that is a single tile's has
    /// one piece.
    pub of: usize,
}

#[derive(Clone, Copy, Debug)]
struct Item {
    b: Rect<Logical>,
    tile: usize,
    /// Its place in the tile's detections.
    index: usize,
    /// Reaches a cut left or right edge of its tile.
    cut_x: bool,
    /// Reaches a cut top or bottom edge.
    cut_y: bool,
    /// Lies in another tile too, so it may have a partner.
    shared: bool,
}

// Sides of a box, as bits.
const LEFT: u8 = 1;
const TOP: u8 = 2;
const RIGHT: u8 = 4;
const BOTTOM: u8 = 8;

fn right(r: &Rect<Logical>) -> i64 {
    i64::from(r.x) + i64::from(r.w)
}

fn bottom(r: &Rect<Logical>) -> i64 {
    i64::from(r.y) + i64::from(r.h)
}

/// The sides on which `b` reaches an edge of `tile` that isn't the
/// monitor's.
fn cuts(b: &Rect<Logical>, tile: &Rect<Logical>, screen: &Rect<Logical>) -> u8 {
    let mut c = 0;
    if tile.x > screen.x && b.x <= tile.x {
        c |= LEFT;
    }
    if tile.y > screen.y && b.y <= tile.y {
        c |= TOP;
    }
    if right(tile) < right(screen) && right(b) >= right(tile) {
        c |= RIGHT;
    }
    if bottom(tile) < bottom(screen) && bottom(b) >= bottom(tile) {
        c |= BOTTOM;
    }
    c
}

fn inside(b: &Rect<Logical>, outer: &Rect<Logical>) -> bool {
    b.x >= outer.x && b.y >= outer.y && right(b) <= right(outer) && bottom(b) <= bottom(outer)
}

fn union(a: &Rect<Logical>, b: &Rect<Logical>) -> Rect<Logical> {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let (r, bt) = (right(a).max(right(b)), bottom(a).max(bottom(b)));
    Rect::at(
        x,
        y,
        u32::try_from(r - i64::from(x)).unwrap_or(u32::MAX),
        u32::try_from(bt - i64::from(y)).unwrap_or(u32::MAX),
    )
}

fn overlap_1d(a0: i64, a1: i64, b0: i64, b1: i64) -> i64 {
    a1.min(b1) - a0.max(b0)
}

/// Two pieces of one element cut by a seam: overlapping across it, and
/// sharing half the shorter one's extent along it. Tiles overlap, so the
/// other tile saw past the cut: a piece that only touches it is something
/// else.
fn cut_pair(a: &Item, b: &Item) -> bool {
    let (ra, rb) = (&a.b, &b.b);
    let ox = overlap_1d(i64::from(ra.x), right(ra), i64::from(rb.x), right(rb));
    let oy = overlap_1d(i64::from(ra.y), bottom(ra), i64::from(rb.y), bottom(rb));
    let across_x = (a.cut_x || b.cut_x) && ox > 0 && oy > 0 && 2 * oy >= i64::from(ra.h.min(rb.h));
    let across_y = (a.cut_y || b.cut_y) && oy > 0 && ox > 0 && 2 * ox >= i64::from(ra.w.min(rb.w));
    across_x || across_y
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Every tile's detections joined into one list in the monitor's logical
/// pixels, sorted top to bottom, then left to right. `monitor` is the
/// monitor's logical size, whose edges aren't cuts.
pub fn join(monitor: (u32, u32), tiles: &[TileDetections<'_>]) -> Vec<Detection<Logical>> {
    join_pieces(monitor, tiles, |_, _| true).0
}

/// [`join`] of the detections that `keep` takes, asked with each one's tile
/// and its place there; and the pieces of every joined one. A sliver that
/// gave way is no piece of any.
pub(crate) fn join_pieces(
    monitor: (u32, u32),
    tiles: &[TileDetections<'_>],
    keep: impl Fn(usize, usize) -> bool,
) -> (Vec<Detection<Logical>>, Vec<Piece>) {
    let found = Found::collect(monitor, tiles, keep);
    let grid = Grid::new(monitor, &found.items);
    let dropped = found.slivers(&grid);
    let mut parent = found.pair_up(&grid, &dropped);
    let (joined, pieces) = found.join_groups(&mut parent, &dropped);
    in_reading_order(&joined, pieces)
}

/// The detections to join, on the monitor. The lists are in the same order.
struct Found {
    items: Vec<Item>,
    dets: Vec<Detection<Logical>>,
    /// For each piece cut by its tile, the other tiles that saw it whole and
    /// cut it on fewer sides.
    better: Vec<Vec<usize>>,
}

impl Found {
    /// The detections that `keep` takes, with what the other tiles saw of
    /// each.
    fn collect(
        monitor: (u32, u32),
        tiles: &[TileDetections<'_>],
        keep: impl Fn(usize, usize) -> bool,
    ) -> Self {
        let mut items: Vec<Item> = Vec::new();
        let mut dets: Vec<Detection<Logical>> = Vec::new();
        let mut better: Vec<Vec<usize>> = Vec::new();
        let screen = Rect::at(0, 0, monitor.0, monitor.1);
        // The tiles that overlap the one at hand: eight inside a grid, and up to
        // 15 near its shifted last row and column. What lies in it can be in no
        // others, and asking every tile about every detection was most of the
        // join's time on a large monitor (#91).
        let mut near: Vec<usize> = Vec::new();
        for (t, td) in tiles.iter().enumerate() {
            let tile = td.tile;
            near.clear();
            if !td.detections.is_empty() {
                let others = tiles.iter().enumerate().filter(|&(o, _)| o != t);
                near.extend(
                    others
                        .filter(|(_, other)| other.tile.intersection(&tile).is_some())
                        .map(|(o, _)| o),
                );
            }
            let kept = td.detections.iter().enumerate();
            for (index, d) in kept.filter(|&(k, _)| keep(t, k)) {
                let d = d.on_monitor(&tile);
                let b = d.bounds;
                let own = cuts(&b, &tile, &screen);
                let mut shared = false;
                let mut seen_better = Vec::new();
                for &o in &near {
                    let other = &tiles[o];
                    if own != 0 && inside(&b, &other.tile) {
                        shared = true;
                        let c = cuts(&b, &other.tile, &screen);
                        if c & !own == 0 && c != own {
                            seen_better.push(o);
                        }
                    } else if !shared && other.tile.intersection(&b).is_some() {
                        shared = true;
                        if own == 0 {
                            break;
                        }
                    }
                }
                items.push(Item {
                    b,
                    tile: t,
                    index,
                    cut_x: own & (LEFT | RIGHT) != 0,
                    cut_y: own & (TOP | BOTTOM) != 0,
                    shared,
                });
                better.push(seen_better);
                dets.push(d);
            }
        }
        Self {
            items,
            dets,
            better,
        }
    }

    /// Which pieces are slivers that give way: true for those to drop.
    ///
    /// A sliver gives way to what a tile that saw it whole found over it.
    /// What it gives way to must not be a sliver itself, so two pieces
    /// that each lie in the other's tile are both kept.
    fn slivers(&self, grid: &Grid) -> Vec<bool> {
        let Self {
            items,
            dets,
            better,
        } = self;
        let mut dropped = vec![false; items.len()];
        for (i, it) in items.iter().enumerate() {
            if better[i].is_empty() {
                continue;
            }
            dropped[i] = grid.cells_of(&it.b).any(|c| {
                grid.cells[c].iter().any(|&j| {
                    better[j].is_empty()
                        && better[i].contains(&items[j].tile)
                        && dets[j].kind == dets[i].kind
                        && items[j].b.intersection(&it.b).is_some()
                })
            });
        }
        dropped
    }

    /// Puts the pieces of one element in one group: each piece's parent, for
    /// [`find`]. A group's root is its first piece.
    fn pair_up(&self, grid: &Grid, dropped: &[bool]) -> Vec<usize> {
        let Self { items, dets, .. } = self;
        let mut parent: Vec<usize> = (0..items.len()).collect();
        for members in &grid.cells {
            for (k, &i) in members.iter().enumerate() {
                for &j in &members[k + 1..] {
                    let (a, b) = (&items[i], &items[j]);
                    if a.tile == b.tile || dets[i].kind != dets[j].kind || dropped[i] || dropped[j]
                    {
                        continue;
                    }
                    let same = a.b.iou(&b.b) >= 0.5 || cut_pair(a, b);
                    if same {
                        let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                        if ri != rj {
                            parent[ri.max(rj)] = ri.min(rj);
                        }
                    }
                }
            }
        }
        parent
    }

    /// Each group as one detection, in the order of their first pieces, and
    /// the pieces of all of them.
    fn join_groups(
        &self,
        parent: &mut [usize],
        dropped: &[bool],
    ) -> (Vec<Detection<Logical>>, Vec<Piece>) {
        let Self { items, dets, .. } = self;
        let mut out: Vec<Detection<Logical>> = Vec::new();
        let mut members: Vec<u32> = Vec::new();
        let mut largest: Vec<u64> = Vec::new();
        let mut slot: Vec<Option<usize>> = vec![None; items.len()];
        let mut pieces: Vec<Piece> = Vec::with_capacity(items.len());
        for (i, d) in dets.iter().enumerate() {
            if dropped[i] {
                continue;
            }
            let root = find(parent, i);
            pieces.push(Piece {
                tile: items[i].tile,
                index: items[i].index,
                of: slot[root].unwrap_or(out.len()),
            });
            match slot[root] {
                None => {
                    slot[root] = Some(out.len());
                    out.push(*d);
                    members.push(1);
                    largest.push(d.bounds.area());
                }
                Some(k) => {
                    // The piece that saw most of the element decides what it is:
                    // a tile that saw only a sliver of a long line can't tell.
                    let o = &mut out[k];
                    if d.bounds.area() > largest[k] {
                        largest[k] = d.bounds.area();
                        o.confidence = d.confidence;
                    }
                    o.bounds = union(&o.bounds, &d.bounds);
                    members[k] += 1;
                }
            }
        }
        // A joined element is clicked in the middle of the joined box.
        for (o, &m) in out.iter_mut().zip(&members) {
            if m > 1 {
                o.click_point = o.bounds.center();
            }
        }
        (out, pieces)
    }
}

/// The items that are in more than one tile, by the cells of a coarse grid
/// over the monitor that they are in: only those can pair, and only with one
/// in the same cell.
struct Grid {
    cols: i64,
    rows: i64,
    /// Places in the items, row by row.
    cells: Vec<Vec<usize>>,
}

impl Grid {
    const CELL: i64 = 64;

    fn new(monitor: (u32, u32), items: &[Item]) -> Self {
        let cols = ((i64::from(monitor.0) + Self::CELL - 1) / Self::CELL).max(1);
        let rows = ((i64::from(monitor.1) + Self::CELL - 1) / Self::CELL).max(1);
        let mut grid = Self {
            cols,
            rows,
            cells: vec![Vec::new(); (cols * rows) as usize],
        };
        for (i, it) in items.iter().enumerate().filter(|(_, it)| it.shared) {
            for c in grid.cells_of(&it.b) {
                grid.cells[c].push(i);
            }
        }
        grid
    }

    /// The cells `b` is in. A box past the monitor's edge goes in the edge's
    /// cells.
    fn cells_of(&self, b: &Rect<Logical>) -> impl Iterator<Item = usize> + use<> {
        let (cols, rows) = (self.cols, self.rows);
        let col = |v: i64| v.div_euclid(Self::CELL).clamp(0, cols - 1);
        let row = |v: i64| v.div_euclid(Self::CELL).clamp(0, rows - 1);
        let (x0, x1) = (col(i64::from(b.x)), col(right(b) - 1));
        let (y0, y1) = (row(i64::from(b.y)), row(bottom(b) - 1));
        (y0..=y1).flat_map(move |y| (x0..=x1).map(move |x| (y * cols + x) as usize))
    }
}

/// The joined ones sorted top to bottom, then left to right, with their
/// pieces' places in that list.
fn in_reading_order(
    joined: &[Detection<Logical>],
    mut pieces: Vec<Piece>,
) -> (Vec<Detection<Logical>>, Vec<Piece>) {
    let mut order: Vec<usize> = (0..joined.len()).collect();
    order.sort_by_key(|&k| {
        let b = joined[k].bounds;
        (b.y, b.x, b.w, b.h)
    });
    let mut place = vec![0; joined.len()];
    for (to, &from) in order.iter().enumerate() {
        place[from] = to;
    }
    for p in &mut pieces {
        p.of = place[p.of];
    }
    (order.into_iter().map(|k| joined[k]).collect(), pieces)
}

#[cfg(test)]
mod tests {
    use hootkey_core::Point;
    use hootkey_vision::DetectionKind;

    use super::*;

    fn det(x: i32, y: i32, w: u32, h: u32) -> Detection<Tile> {
        let bounds = Rect::at(x, y, w, h);
        Detection {
            bounds,
            click_point: bounds.center(),
            confidence: 0.5,
            kind: DetectionKind::Element,
        }
    }

    const A: Rect<Logical> = Rect::at(0, 0, 256, 256);
    const B: Rect<Logical> = Rect::at(224, 0, 256, 256);
    const MONITOR: (u32, u32) = (480, 256);

    #[test]
    fn an_element_in_the_overlap_is_found_once() {
        // At 230..250 in the monitor: 230 in A, 6 in B.
        let a = [det(230, 10, 20, 10)];
        let b = [det(6, 10, 20, 10)];
        let got = join(
            MONITOR,
            &[
                TileDetections {
                    tile: A,
                    detections: &a,
                },
                TileDetections {
                    tile: B,
                    detections: &b,
                },
            ],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bounds, Rect::at(230, 10, 20, 10));
    }

    #[test]
    fn an_element_cut_by_both_tiles_is_joined() {
        // A button from 200 to 300: A sees 200..256, B sees 224..300.
        let a = [det(200, 40, 56, 24)];
        let b = [det(0, 40, 76, 24)];
        let got = join(
            MONITOR,
            &[
                TileDetections {
                    tile: A,
                    detections: &a,
                },
                TileDetections {
                    tile: B,
                    detections: &b,
                },
            ],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bounds, Rect::at(200, 40, 100, 24));
        assert_eq!(got[0].click_point, Point::at(250, 52));
    }

    #[test]
    fn neighbours_in_one_row_that_are_not_cut_stay_apart() {
        // Two buttons that only touch, each whole in tile B.
        let b = [det(10, 40, 30, 24), det(40, 40, 30, 24)];
        let got = join(
            MONITOR,
            &[TileDetections {
                tile: B,
                detections: &b,
            }],
        );
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn a_piece_above_another_row_is_not_joined() {
        // Cut by A's edge, but in another row than B's element.
        let a = [det(240, 40, 16, 12)];
        let b = [det(10, 52, 40, 12)];
        let got = join(
            MONITOR,
            &[
                TileDetections {
                    tile: A,
                    detections: &a,
                },
                TileDetections {
                    tile: B,
                    detections: &b,
                },
            ],
        );
        assert_eq!(got.len(), 2);
    }

    // A tile under A, for seams across y.
    const C: Rect<Logical> = Rect::at(0, 224, 256, 256);
    const TALL: (u32, u32) = (256, 480);

    fn with_confidence(mut d: Detection<Tile>, c: f32) -> Detection<Tile> {
        d.confidence = c;
        d
    }

    #[test]
    fn a_sliver_does_not_join_a_row_that_another_tile_saw_whole() {
        // Two buttons from y 210 to 240: A sees them whole, C only their
        // bottom 16 px, as one wide piece across both (the canvas page's
        // filled row at 150%, D-052).
        let a = [det(20, 210, 80, 30), det(110, 210, 80, 30)];
        let c = [det(20, 0, 170, 16)];
        let got = join(
            TALL,
            &[
                TileDetections {
                    tile: A,
                    detections: &a,
                },
                TileDetections {
                    tile: C,
                    detections: &c,
                },
            ],
        );
        let bounds: Vec<Rect<Logical>> = got.iter().map(|d| d.bounds).collect();
        assert_eq!(
            bounds,
            vec![Rect::at(20, 210, 80, 30), Rect::at(110, 210, 80, 30)]
        );
    }

    #[test]
    fn a_sliver_stays_when_the_tile_that_saw_it_whole_found_nothing() {
        let c = [det(20, 0, 170, 16)];
        let got = join(
            TALL,
            &[
                TileDetections {
                    tile: A,
                    detections: &[],
                },
                TileDetections {
                    tile: C,
                    detections: &c,
                },
            ],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bounds, Rect::at(20, 224, 170, 16));
    }

    #[test]
    fn pieces_that_each_lie_in_the_other_tile_are_still_joined() {
        // A sees 230..256, cut at its bottom; C sees 224..244, cut at its
        // top. Each lies whole in the other's tile.
        let a = [det(20, 230, 80, 26)];
        let c = [det(20, 0, 80, 20)];
        let got = join(
            TALL,
            &[
                TileDetections {
                    tile: A,
                    detections: &a,
                },
                TileDetections {
                    tile: C,
                    detections: &c,
                },
            ],
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].bounds, Rect::at(20, 224, 80, 32));
    }

    #[test]
    fn a_piece_that_only_touches_a_cut_edge_is_not_joined() {
        // A word in A ends at x 224, where B begins; B's piece is cut there
        // but A saw past it and found nothing more (the canvas page's last
        // segment at 150%, D-052). Joined, the word would take the larger
        // piece's confidence. The word is in C too, so it may pair.
        let a = [with_confidence(det(200, 230, 24, 12), 0.6)];
        let b = [with_confidence(det(0, 220, 37, 30), 0.4)];
        let got = join(
            (480, 480),
            &[
                TileDetections {
                    tile: A,
                    detections: &a,
                },
                TileDetections {
                    tile: B,
                    detections: &b,
                },
                TileDetections {
                    tile: C,
                    detections: &[],
                },
            ],
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].bounds, Rect::at(224, 220, 37, 30));
        assert_eq!(got[1].bounds, Rect::at(200, 230, 24, 12));
        assert!((got[1].confidence - 0.6).abs() < f32::EPSILON);
    }

    #[test]
    fn boxes_over_every_seam_of_a_grid_come_back_whole() {
        // The columns start at 0, 224, 448, 672 and 688, the rows at 0, 224,
        // 448 and 456. The last of each is shifted back so far that it
        // overlaps the two before it, and its edge cuts boxes.
        let size = (944, 712);
        let grid = crate::TileGrid::new(size, 256, 32).unwrap();
        let most = grid.tiles().map(|t| grid.tiles_overlapping(&t).count());
        assert_eq!(most.max(), Some(16), "15 others, and itself");
        let boxes: Vec<Rect<Logical>> = (0..=712 - 20)
            .step_by(30)
            .flat_map(|y| (0..=944 - 40).step_by(60).map(move |x| (x, y)))
            .map(|(x, y)| Rect::at(x, y, 40, 20))
            .collect();
        let found: Vec<(Rect<Logical>, Vec<Detection<Tile>>)> = grid
            .tiles()
            .map(|t| {
                let seen = boxes.iter().filter_map(|b| b.intersection(&t));
                let seen = seen.map(|b| det(b.x - t.x, b.y - t.y, b.w, b.h));
                (t, seen.collect())
            })
            .collect();
        let tiles: Vec<TileDetections<'_>> = found
            .iter()
            .map(|(tile, detections)| TileDetections {
                tile: *tile,
                detections,
            })
            .collect();
        let got: Vec<Rect<Logical>> = join(size, &tiles).iter().map(|d| d.bounds).collect();
        assert_eq!(got, boxes);
    }

    #[test]
    fn the_monitor_edge_is_not_a_cut() {
        let a = [det(0, 0, 30, 10)];
        let got = join(
            (256, 256),
            &[TileDetections {
                tile: A,
                detections: &a,
            }],
        );
        assert_eq!(got[0].bounds, Rect::at(0, 0, 30, 10));
    }
}
