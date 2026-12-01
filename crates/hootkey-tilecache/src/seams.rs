// SPDX-License-Identifier: GPL-3.0-or-later
//! Seams: tiles overlap, so an element near a tile's edge is found twice,
//! and one wider than the overlap is cut in two. Both are joined here.
//!
//! Two detections of the same kind from different tiles are one element if
//! - they overlap by an IoU of at least a half (found twice), or
//! - one of them reaches a tile edge that isn't the monitor's, they
//!   overlap or touch across that edge, and along it they share at least
//!   half of the shorter one's extent (cut in two).

use hootkey_core::{Point, Rect};
use hootkey_vision::Detection;

/// One tile's detections, in the tile's own pixels.
#[derive(Clone, Copy, Debug)]
pub struct TileDetections<'a> {
    /// The tile, in the monitor's logical pixels.
    pub tile: Rect,
    pub detections: &'a [Detection],
}

#[derive(Clone, Copy, Debug)]
struct Item {
    b: Rect,
    tile: usize,
    /// Reaches a cut left or right edge of its tile.
    cut_x: bool,
    /// Reaches a cut top or bottom edge.
    cut_y: bool,
    /// Lies in another tile too, so it may have a partner.
    shared: bool,
}

fn right(r: &Rect) -> i64 {
    i64::from(r.x) + i64::from(r.w)
}

fn bottom(r: &Rect) -> i64 {
    i64::from(r.y) + i64::from(r.h)
}

fn union(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let (r, bt) = (right(a).max(right(b)), bottom(a).max(bottom(b)));
    Rect::new(
        x,
        y,
        u32::try_from(r - i64::from(x)).unwrap_or(u32::MAX),
        u32::try_from(bt - i64::from(y)).unwrap_or(u32::MAX),
    )
}

fn overlap_1d(a0: i64, a1: i64, b0: i64, b1: i64) -> i64 {
    a1.min(b1) - a0.max(b0)
}

/// Two pieces of one element cut by a seam: overlapping or touching
/// across it, and sharing half the shorter one's extent along it.
fn cut_pair(a: &Item, b: &Item) -> bool {
    let (ra, rb) = (&a.b, &b.b);
    let ox = overlap_1d(i64::from(ra.x), right(ra), i64::from(rb.x), right(rb));
    let oy = overlap_1d(i64::from(ra.y), bottom(ra), i64::from(rb.y), bottom(rb));
    let across_x = (a.cut_x || b.cut_x) && ox >= 0 && oy > 0 && 2 * oy >= i64::from(ra.h.min(rb.h));
    let across_y = (a.cut_y || b.cut_y) && oy >= 0 && ox > 0 && 2 * ox >= i64::from(ra.w.min(rb.w));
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
pub fn join(monitor: (u32, u32), tiles: &[TileDetections<'_>]) -> Vec<Detection> {
    let mut items: Vec<Item> = Vec::new();
    let mut dets: Vec<Detection> = Vec::new();
    let screen = Rect::new(0, 0, monitor.0, monitor.1);
    for (t, td) in tiles.iter().enumerate() {
        let tile = td.tile;
        let cut_l = tile.x > 0;
        let cut_t = tile.y > 0;
        let cut_r = right(&tile) < right(&screen);
        let cut_b = bottom(&tile) < bottom(&screen);
        for d in td.detections {
            let b = Rect::new(
                tile.x + d.bounds.x,
                tile.y + d.bounds.y,
                d.bounds.w,
                d.bounds.h,
            );
            let cut_x = (cut_l && b.x <= tile.x) || (cut_r && right(&b) >= right(&tile));
            let cut_y = (cut_t && b.y <= tile.y) || (cut_b && bottom(&b) >= bottom(&tile));
            let shared = tiles
                .iter()
                .enumerate()
                .any(|(o, other)| o != t && other.tile.intersection(&b).is_some());
            items.push(Item {
                b,
                tile: t,
                cut_x,
                cut_y,
                shared,
            });
            dets.push(Detection {
                bounds: b,
                click_point: Point::new(tile.x + d.click_point.x, tile.y + d.click_point.y),
                ..*d
            });
        }
    }

    // Pairs only among items in more than one tile, by a coarse grid.
    const CELL: i32 = 64;
    let mut cells: std::collections::HashMap<(i32, i32), Vec<usize>> =
        std::collections::HashMap::new();
    for (i, it) in items.iter().enumerate().filter(|(_, it)| it.shared) {
        let (cx0, cy0) = (it.b.x.div_euclid(CELL), it.b.y.div_euclid(CELL));
        let cx1 = ((right(&it.b) - 1) as i32).div_euclid(CELL);
        let cy1 = ((bottom(&it.b) - 1) as i32).div_euclid(CELL);
        for cy in cy0..=cy1 {
            for cx in cx0..=cx1 {
                cells.entry((cx, cy)).or_default().push(i);
            }
        }
    }
    let mut parent: Vec<usize> = (0..items.len()).collect();
    let mut keys: Vec<_> = cells.keys().copied().collect();
    keys.sort_unstable();
    for key in keys {
        let members = &cells[&key];
        for (k, &i) in members.iter().enumerate() {
            for &j in &members[k + 1..] {
                let (a, b) = (&items[i], &items[j]);
                if a.tile == b.tile || dets[i].kind != dets[j].kind {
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

    let mut out: Vec<Detection> = Vec::new();
    let mut members: Vec<u32> = Vec::new();
    let mut largest: Vec<u64> = Vec::new();
    let mut slot: Vec<Option<usize>> = vec![None; items.len()];
    for (i, d) in dets.iter().enumerate() {
        let root = find(&mut parent, i);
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
    out.sort_by_key(|d| (d.bounds.y, d.bounds.x, d.bounds.w, d.bounds.h));
    out
}

#[cfg(test)]
mod tests {
    use hootkey_vision::DetectionKind;

    use super::*;

    fn det(x: i32, y: i32, w: u32, h: u32) -> Detection {
        let bounds = Rect::new(x, y, w, h);
        Detection {
            bounds,
            click_point: bounds.center(),
            confidence: 0.5,
            kind: DetectionKind::Element,
        }
    }

    const A: Rect = Rect::new(0, 0, 256, 256);
    const B: Rect = Rect::new(224, 0, 256, 256);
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
        assert_eq!(got[0].bounds, Rect::new(230, 10, 20, 10));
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
        assert_eq!(got[0].bounds, Rect::new(200, 40, 100, 24));
        assert_eq!(got[0].click_point, Point::new(250, 52));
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
        assert_eq!(got[0].bounds, Rect::new(0, 0, 30, 10));
    }
}
