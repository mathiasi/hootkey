// SPDX-License-Identifier: GPL-3.0-or-later
//! The hotkey-time read: per-window snapshots, composed into one snapshot
//! per monitor in z-order, with what other windows cover cut away. Vision's
//! background loop composes them too, for the gaps alone.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use hootkey_core::{Element, Monitor, MonitorId, Source, Timestamp};

use crate::A11ySnapshot;
use crate::clickable::Item;
use crate::gaps::{GapCells, cell_px};
use crate::geom::{ScreenRect, largest, to_local_point, uncovered};
use crate::visibility::visible_pieces;

/// A top-level window as it is now. Lists of these are topmost first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowNow<K> {
    pub key: K,
    pub rect: ScreenRect,
}

/// The newest walk of one window.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowSnapshot {
    /// The window's rectangle when it was walked.
    pub rect: ScreenRect,
    pub items: Vec<Item>,
    /// What the walk accounts for ([`crate::known`]), clipped to `rect`.
    pub known: Vec<ScreenRect>,
    /// When that walk started.
    pub taken_at: Timestamp,
    /// False when the newest walk failed, so `items` and `known` come from
    /// an older one.
    pub complete: bool,
}

/// A monitor in global pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorArea {
    pub id: MonitorId,
    pub rect: ScreenRect,
    /// The side of a gap cell in its pixels ([`crate::gaps`]).
    pub cell_px: u32,
}

impl MonitorArea {
    /// For platforms whose global space is physical pixels (Windows, X11).
    pub fn from_monitor(m: &Monitor) -> Self {
        let left = m.origin.x.round() as i32;
        let top = m.origin.y.round() as i32;
        let w = i32::try_from(m.size_px.0).unwrap_or(i32::MAX);
        let h = i32::try_from(m.size_px.1).unwrap_or(i32::MAX);
        Self {
            id: m.id,
            rect: ScreenRect::new(left, top, left.saturating_add(w), top.saturating_add(h)),
            cell_px: cell_px(m.scale),
        }
    }

    fn origin(&self) -> (i32, i32) {
        (self.rect.left, self.rect.top)
    }

    fn size(&self) -> (u32, u32) {
        let w = u32::try_from(self.rect.width()).unwrap_or(u32::MAX);
        let h = u32::try_from(self.rect.height()).unwrap_or(u32::MAX);
        (w, h)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Composition {
    /// One snapshot per monitor, in the order the monitors were given.
    pub monitors: Vec<(MonitorId, A11ySnapshot)>,
    /// Visible windows that have no walk yet.
    pub unwalked: usize,
    /// Elements whose click point turned out to be on another window.
    pub occluded: usize,
}

impl Composition {
    pub fn get(&self, monitor: MonitorId) -> Option<&A11ySnapshot> {
        self.monitors
            .iter()
            .find(|(id, _)| *id == monitor)
            .map(|(_, s)| s)
    }
}

/// Composes the per-monitor snapshots.
///
/// For each window, topmost first, that shows on some monitor: its elements,
/// moved along if the window only moved since its walk, are clipped to the
/// window, and the parts that windows above it cover are cut away. The click
/// point is the centre of the largest visible part, and the element goes to
/// the monitor under that point, in that monitor's pixels. `on_window(key,
/// x, y)` then checks that the point really is on that window (on Windows,
/// `WindowFromPoint`), which catches what rectangles can't: windows that
/// aren't rectangular, and ones that opened since `windows` was listed.
///
/// A monitor's snapshot is incomplete when a window showing on it has no
/// walk yet, a failed newest walk, or has changed size since its walk. Its
/// `taken_at` is the oldest walk among those windows, or `now` if none.
///
/// Each window's known areas are cut the same way, and go to every monitor
/// they are on. Its visible area, less those, is its gaps; a window with
/// no walk is all gap.
pub fn compose<K: Copy + Eq + Hash>(
    windows: &[WindowNow<K>],
    snapshots: &HashMap<K, Arc<WindowSnapshot>>,
    monitors: &[MonitorArea],
    generation: u64,
    now: Timestamp,
    mut on_window: impl FnMut(K, i32, i32) -> bool,
) -> Composition {
    let mut out = Composition {
        monitors: monitors
            .iter()
            .map(|m| {
                let snapshot = A11ySnapshot {
                    taken_at: now,
                    generation,
                    complete: true,
                    ..A11ySnapshot::default()
                };
                (m.id, snapshot)
            })
            .collect(),
        ..Composition::default()
    };
    let mut cells: Vec<GapCells> = monitors
        .iter()
        .map(|m| GapCells::new(m.size(), m.cell_px))
        .collect();
    let rects: Vec<ScreenRect> = windows.iter().map(|w| w.rect).collect();

    for (i, w) in windows.iter().enumerate() {
        let mut shows_on: Vec<usize> = Vec::new();
        for (j, m) in monitors.iter().enumerate() {
            let pieces = visible_pieces(&rects, i, &m.rect);
            for p in &pieces {
                cells[j].shown(&p.to_local(m.origin()));
            }
            if !pieces.is_empty() {
                shows_on.push(j);
            }
        }
        if shows_on.is_empty() {
            continue;
        }
        let Some(snap) = snapshots.get(&w.key) else {
            out.unwalked += 1;
            for &j in &shows_on {
                out.monitors[j].1.complete = false;
            }
            continue;
        };
        let same_size = snap.rect.same_size(&w.rect);
        for &j in &shows_on {
            let s = &mut out.monitors[j].1;
            s.complete &= snap.complete && same_size;
            s.taken_at = s.taken_at.min(snap.taken_at);
        }

        // A window that only moved keeps its layout, so its elements move
        // with it until the next walk lands.
        let (dx, dy) = if same_size {
            (w.rect.left - snap.rect.left, w.rect.top - snap.rect.top)
        } else {
            (0, 0)
        };
        let above: Vec<ScreenRect> = rects[..i]
            .iter()
            .filter(|r| r.overlaps(&w.rect))
            .copied()
            .collect();
        for known in &snap.known {
            let Some(bounds) = known.offset(dx, dy).intersect(&w.rect) else {
                continue;
            };
            for piece in uncovered(bounds, &above) {
                for &j in &shows_on {
                    let m = &monitors[j];
                    if let Some(on) = piece.intersect(&m.rect) {
                        let local = on.to_local(m.origin());
                        cells[j].known(&local);
                        out.monitors[j].1.known.push(local);
                    }
                }
            }
        }
        for item in &snap.items {
            let Some(bounds) = item.bounds.offset(dx, dy).intersect(&w.rect) else {
                continue;
            };
            let Some(piece) = largest(&uncovered(bounds, &above)) else {
                continue;
            };
            let (x, y) = piece.center();
            let Some(j) = monitors.iter().position(|m| m.rect.contains(x, y)) else {
                continue;
            };
            let Some(on_monitor) = piece.intersect(&monitors[j].rect) else {
                continue;
            };
            if !on_window(w.key, x, y) {
                out.occluded += 1;
                continue;
            }
            let origin = (monitors[j].rect.left, monitors[j].rect.top);
            out.monitors[j].1.elements.push(Element {
                monitor: monitors[j].id,
                bounds: on_monitor.to_local(origin),
                click_point: to_local_point(x, y, origin),
                source: Source::Accessibility,
                confidence: 1.0,
                role: item.role,
            });
        }
    }
    for ((_, s), c) in out.monitors.iter_mut().zip(&cells) {
        s.gaps = c.rects();
    }
    out
}

#[cfg(test)]
mod tests {
    use hootkey_core::{GlobalPoint, Point, Rect, Role};

    use super::*;

    const PANEL: MonitorArea = MonitorArea {
        id: MonitorId(1),
        rect: ScreenRect::new(0, 0, 2560, 1600),
        cell_px: 12,
    };
    const LEFT: MonitorArea = MonitorArea {
        id: MonitorId(6),
        rect: ScreenRect::new(-2560, 0, 0, 1440),
        cell_px: 8,
    };

    fn r(l: i32, t: i32, rt: i32, b: i32) -> ScreenRect {
        ScreenRect::new(l, t, rt, b)
    }

    fn button(bounds: ScreenRect) -> Item {
        Item {
            bounds,
            role: Role::Button,
            own_action: true,
        }
    }

    fn snap(rect: ScreenRect, items: Vec<Item>, taken_ms: u64) -> Arc<WindowSnapshot> {
        let known = items.iter().map(|i| i.bounds).collect();
        Arc::new(WindowSnapshot {
            rect,
            items,
            known,
            taken_at: Timestamp(taken_ms * 1_000_000),
            complete: true,
        })
    }

    fn gap_area(c: &Composition, id: MonitorId) -> u64 {
        c.get(id)
            .map_or(0, |s| s.gaps.iter().map(Rect::area).sum::<u64>())
    }

    fn in_gap(c: &Composition, id: MonitorId, p: Point) -> bool {
        c.get(id)
            .is_some_and(|s| s.gaps.iter().any(|g| g.contains(p)))
    }

    fn compose_all(
        windows: &[WindowNow<u32>],
        snapshots: &HashMap<u32, Arc<WindowSnapshot>>,
        monitors: &[MonitorArea],
    ) -> Composition {
        compose(
            windows,
            snapshots,
            monitors,
            7,
            Timestamp(10_000_000_000),
            |_, _, _| true,
        )
    }

    fn elements(c: &Composition, id: MonitorId) -> Vec<Element> {
        c.get(id).map(|s| s.elements.clone()).unwrap_or_default()
    }

    #[test]
    fn covered_elements_are_dropped_and_the_rest_kept_in_z_order() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(0, 0, 500, 500),
            },
            WindowNow {
                key: 2,
                rect: r(0, 0, 1000, 1000),
            },
        ];
        let snapshots = HashMap::from([
            (1, snap(windows[0].rect, vec![button(r(10, 10, 50, 30))], 1)),
            (
                2,
                snap(
                    windows[1].rect,
                    vec![button(r(100, 100, 140, 120)), button(r(600, 600, 640, 620))],
                    2,
                ),
            ),
        ]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        let points: Vec<Point> = elements(&c, PANEL.id)
            .iter()
            .map(|e| e.click_point)
            .collect();
        assert_eq!(points, vec![Point::new(30, 20), Point::new(620, 610)]);
    }

    #[test]
    fn a_half_covered_element_is_clicked_in_its_visible_part() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(0, 0, 120, 1000),
            },
            WindowNow {
                key: 2,
                rect: r(0, 0, 1000, 1000),
            },
        ];
        let snapshots = HashMap::from([(
            2,
            snap(windows[1].rect, vec![button(r(100, 100, 200, 120))], 2),
        )]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        let e = elements(&c, PANEL.id);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].bounds, Rect::new(120, 100, 80, 20));
        assert_eq!(e[0].click_point, Point::new(160, 110));
    }

    #[test]
    fn elements_go_to_the_monitor_under_their_click_point_in_its_pixels() {
        // A window across the left monitor and the panel.
        let windows = [WindowNow {
            key: 1,
            rect: r(-1000, 100, 1000, 900),
        }];
        let items = vec![
            button(r(-900, 200, -800, 240)),
            button(r(100, 200, 200, 240)),
        ];
        let snapshots = HashMap::from([(1, snap(windows[0].rect, items, 1))]);
        let c = compose_all(&windows, &snapshots, &[LEFT, PANEL]);
        let left = elements(&c, LEFT.id);
        let panel = elements(&c, PANEL.id);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].monitor, LEFT.id);
        assert_eq!(left[0].click_point, Point::new(1710, 220));
        assert_eq!(panel[0].click_point, Point::new(150, 220));
    }

    #[test]
    fn a_window_that_moved_takes_its_elements_along() {
        let walked = r(0, 0, 800, 600);
        let windows = [WindowNow {
            key: 1,
            rect: walked.offset(300, 50),
        }];
        let snapshots = HashMap::from([(1, snap(walked, vec![button(r(10, 10, 30, 30))], 1))]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        assert_eq!(elements(&c, PANEL.id)[0].click_point, Point::new(320, 70));
        assert!(c.get(PANEL.id).is_some_and(|s| s.complete));
    }

    #[test]
    fn a_resized_window_keeps_its_elements_but_is_incomplete() {
        let windows = [WindowNow {
            key: 1,
            rect: r(0, 0, 400, 600),
        }];
        let items = vec![button(r(10, 10, 30, 30)), button(r(500, 10, 530, 30))];
        let snapshots = HashMap::from([(1, snap(r(0, 0, 800, 600), items, 1))]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        assert_eq!(elements(&c, PANEL.id).len(), 1, "the other is now outside");
        assert!(c.get(PANEL.id).is_some_and(|s| !s.complete));
    }

    #[test]
    fn a_visible_window_without_a_walk_makes_its_monitor_incomplete() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(-500, 0, -100, 400),
            },
            WindowNow {
                key: 2,
                rect: r(0, 0, 2560, 1600),
            },
            // Hidden under 2: doesn't matter.
            WindowNow {
                key: 3,
                rect: r(10, 10, 300, 300),
            },
        ];
        let snapshots = HashMap::from([(2, snap(windows[1].rect, vec![], 1))]);
        let c = compose_all(&windows, &snapshots, &[LEFT, PANEL]);
        assert_eq!(c.unwalked, 1);
        assert!(c.get(LEFT.id).is_some_and(|s| !s.complete));
        assert!(c.get(PANEL.id).is_some_and(|s| s.complete));
    }

    #[test]
    fn elements_on_another_window_are_dropped_as_occluded() {
        let windows = [WindowNow {
            key: 1,
            rect: r(0, 0, 800, 600),
        }];
        let items = vec![button(r(10, 10, 30, 30)), button(r(100, 10, 130, 30))];
        let snapshots = HashMap::from([(1, snap(windows[0].rect, items, 1))]);
        // A popup the window list doesn't know about covers x < 50.
        let c = compose(
            &windows,
            &snapshots,
            &[PANEL],
            1,
            Timestamp::default(),
            |_, x, _| x >= 50,
        );
        assert_eq!(c.occluded, 1);
        assert_eq!(elements(&c, PANEL.id)[0].click_point, Point::new(115, 20));
    }

    #[test]
    fn taken_at_is_the_oldest_walk_shown_and_generation_is_passed_on() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(0, 0, 500, 500),
            },
            WindowNow {
                key: 2,
                rect: r(400, 0, 1000, 500),
            },
        ];
        let snapshots = HashMap::from([
            (1, snap(windows[0].rect, vec![], 30)),
            (2, snap(windows[1].rect, vec![], 20)),
        ]);
        let c = compose_all(&windows, &snapshots, &[PANEL, LEFT]);
        let panel = c.get(PANEL.id).cloned().unwrap_or_default();
        assert_eq!(panel.taken_at, Timestamp(20_000_000));
        assert_eq!(panel.generation, 7);
        let left = c.get(LEFT.id).cloned().unwrap_or_default();
        assert_eq!(left.taken_at, Timestamp(10_000_000_000), "nothing there");
    }

    #[test]
    fn monitor_area_from_a_windows_monitor() {
        let m = Monitor {
            id: MonitorId(6),
            name: r"\\.\DISPLAY6".into(),
            size_px: (2560, 1440),
            scale: 1.0,
            origin: GlobalPoint::new(-2560.0, 0.0),
            px_per_global: 1.0,
            primary: false,
        };
        assert_eq!(MonitorArea::from_monitor(&m), LEFT);
    }

    #[test]
    fn known_areas_are_cut_by_the_windows_above_and_go_to_every_monitor_they_are_on() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(0, 0, 300, 300),
            },
            WindowNow {
                key: 2,
                rect: r(-1000, 0, 1000, 1000),
            },
        ];
        let mut text = (*snap(windows[1].rect, vec![], 1)).clone();
        // A text across both monitors, half under window 1.
        text.known = vec![r(-100, 200, 600, 260)];
        let snapshots = HashMap::from([(1, snap(windows[0].rect, vec![], 1)), (2, Arc::new(text))]);
        let c = compose_all(&windows, &snapshots, &[LEFT, PANEL]);
        assert_eq!(
            c.get(LEFT.id).map(|s| s.known.clone()),
            Some(vec![Rect::new(2460, 200, 100, 60)])
        );
        assert_eq!(
            c.get(PANEL.id).map(|s| s.known.clone()),
            Some(vec![Rect::new(300, 200, 300, 60)])
        );
    }

    #[test]
    fn gaps_are_the_visible_windows_less_what_is_known() {
        let windows = [WindowNow {
            key: 1,
            rect: r(0, 0, 2560, 1600),
        }];
        let snapshots = HashMap::from([(
            1,
            snap(windows[0].rect, vec![button(r(120, 120, 240, 240))], 1),
        )]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        assert_eq!(gap_area(&c, PANEL.id), 2560 * 1600 - 120 * 120);
        assert!(!in_gap(&c, PANEL.id, Point::new(180, 180)));
        assert!(in_gap(&c, PANEL.id, Point::new(260, 180)));
        // Nothing listed on the left monitor: no window, no gap.
        assert_eq!(gap_area(&c, LEFT.id), 0);
    }

    #[test]
    fn a_window_never_walked_is_all_gap_and_a_failed_walk_keeps_its_known() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(0, 0, 1200, 1600),
            },
            WindowNow {
                key: 2,
                rect: r(1200, 0, 2400, 1600),
            },
        ];
        let mut failed = (*snap(windows[1].rect, vec![button(r(1200, 0, 2400, 1600))], 1)).clone();
        failed.complete = false;
        let snapshots = HashMap::from([(2, Arc::new(failed))]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        let panel = c.get(PANEL.id).cloned().unwrap_or_default();
        assert!(!panel.complete);
        assert_eq!(panel.known, vec![Rect::new(1200, 0, 1200, 1600)]);
        assert_eq!(gap_area(&c, PANEL.id), 1200 * 1600);
        assert!(in_gap(&c, PANEL.id, Point::new(600, 800)));
        assert!(!in_gap(&c, PANEL.id, Point::new(1800, 800)));
    }
}
