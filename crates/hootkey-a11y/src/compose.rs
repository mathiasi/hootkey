// SPDX-License-Identifier: GPL-3.0-or-later
//! The hotkey-time read: per-window snapshots, composed into one snapshot
//! per monitor in z-order, with what other windows cover cut away. Vision's
//! background loop composes them too, for the gaps alone.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use hootkey_core::{
    Element, Monitor, MonitorId, Point, Rect, Source, StackedWindow, Timestamp, WindowStack,
};

use crate::A11ySnapshot;
use crate::clickable::Item;
use crate::gaps::{GapCells, cell_px};
use crate::geom::{ScreenRect, largest, to_local_point, uncovered};
use crate::visibility::{enough_left, visible_pieces};

/// A top-level window as it is now. Lists of these are topmost first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowNow<K> {
    pub key: K,
    pub rect: ScreenRect,
    /// The desktop itself, behind every app: the wallpaper and its icons.
    /// It is never a gap, so vision puts no hints on the wallpaper (D-078).
    pub desktop: bool,
}

/// Whether a top-level window of this class on Windows is the desktop:
/// `Progman`, or the `WorkerW` that some versions move the icons to.
pub fn is_desktop_class(class: &str) -> bool {
    matches!(class, "Progman" | "WorkerW")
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

/// A monitor in global units: physical pixels on Windows, points on the
/// Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorArea {
    pub id: MonitorId,
    pub rect: ScreenRect,
    /// The side of a gap cell in its pixels ([`crate::gaps`]).
    pub cell_px: u32,
    /// Its physical pixels per global unit: 1 on Windows, the display's
    /// scale on the Mac (1 or 2).
    pub px_per_unit: u32,
}

impl MonitorArea {
    /// The monitor's area in global space, whose units are
    /// [`Monitor::px_per_global`] of its pixels. Macs have no fractional
    /// scales, so that is rounded to a whole number.
    pub fn from_monitor(m: &Monitor) -> Self {
        let k = if m.px_per_global.is_finite() && m.px_per_global >= 1.0 {
            m.px_per_global.round()
        } else {
            1.0
        };
        let left = m.origin.x.round() as i32;
        let top = m.origin.y.round() as i32;
        let w = (f64::from(m.size_px.0) / k).round() as i32;
        let h = (f64::from(m.size_px.1) / k).round() as i32;
        Self {
            id: m.id,
            rect: ScreenRect::new(left, top, left.saturating_add(w), top.saturating_add(h)),
            cell_px: cell_px(m.scale),
            px_per_unit: k as u32,
        }
    }

    /// Its size in its pixels.
    fn size(&self) -> (u32, u32) {
        let k = i64::from(self.px_per_unit.max(1));
        let w = u32::try_from(self.rect.width() * k).unwrap_or(u32::MAX);
        let h = u32::try_from(self.rect.height() * k).unwrap_or(u32::MAX);
        (w, h)
    }

    /// `r`, in global units, as a rectangle in this monitor's pixels.
    fn local(&self, r: &ScreenRect) -> Rect {
        let k = i64::from(self.px_per_unit.max(1));
        let scaled = |v: i32, origin: i32| (i64::from(v) - i64::from(origin)) * k;
        let (left, top) = (scaled(r.left, self.rect.left), scaled(r.top, self.rect.top));
        Rect::new(
            clamp_i32(left),
            clamp_i32(top),
            u32::try_from(r.width() * k).unwrap_or(u32::MAX),
            u32::try_from(r.height() * k).unwrap_or(u32::MAX),
        )
    }

    /// A global point as this monitor's pixel.
    fn local_point(&self, x: i32, y: i32) -> Point {
        let k = i32::try_from(self.px_per_unit.max(1)).unwrap_or(1);
        let p = to_local_point(x, y, (self.rect.left, self.rect.top));
        Point::new(p.x.saturating_mul(k), p.y.saturating_mul(k))
    }

    /// Those of `windows`, topmost first, that are on this monitor: each by
    /// the system's number for it, with its frame in global units.
    pub fn stack(&self, windows: impl IntoIterator<Item = (i64, ScreenRect)>) -> WindowStack {
        WindowStack::new(
            windows
                .into_iter()
                .filter(|(_, frame)| frame.overlaps(&self.rect))
                .map(|(id, frame)| StackedWindow {
                    id,
                    frame: self.local(&frame),
                })
                .collect(),
        )
    }
}

fn clamp_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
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
/// point is the centre of the largest visible part on one monitor, and the
/// element goes to that monitor, in its pixels. `on_window(key,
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
/// no walk is all gap. The desktop has none, walked or not.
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
            .map(|m| (m.id, A11ySnapshot::empty(now, generation)))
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
            if !w.desktop {
                for p in &pieces {
                    cells[j].shown(&m.local(p));
                }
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
                        let local = m.local(&on);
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
            // On each monitor for itself: the centre of a piece that hangs
            // off the screen can be off it too.
            let on_monitors = monitors.iter().enumerate().filter_map(|(j, m)| {
                let on = bounds
                    .intersect(&m.rect)
                    .filter(|on| enough_left(&bounds, on))?;
                Some((j, largest(&uncovered(on, &above))?))
            });
            let Some((j, piece)) =
                on_monitors.reduce(|best, p| if p.1.area() > best.1.area() { p } else { best })
            else {
                continue;
            };
            let (x, y) = piece.center();
            if !on_window(w.key, x, y) {
                out.occluded += 1;
                continue;
            }
            out.monitors[j].1.elements.push(Element {
                monitor: monitors[j].id,
                bounds: monitors[j].local(&piece),
                click_point: monitors[j].local_point(x, y),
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
    use hootkey_core::{GlobalPoint, Role};

    use super::*;

    const PANEL: MonitorArea = MonitorArea {
        id: MonitorId(1),
        rect: ScreenRect::new(0, 0, 2560, 1600),
        cell_px: 12,
        px_per_unit: 1,
    };
    const LEFT: MonitorArea = MonitorArea {
        id: MonitorId(6),
        rect: ScreenRect::new(-2560, 0, 0, 1440),
        cell_px: 8,
        px_per_unit: 1,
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
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(0, 0, 1000, 1000),
                desktop: false,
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
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(0, 0, 1000, 1000),
                desktop: false,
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
            desktop: false,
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
    fn an_element_hanging_off_the_screen_is_clicked_in_the_part_on_it() {
        const FULL_HD: MonitorArea = MonitorArea {
            id: MonitorId(1),
            rect: ScreenRect::new(0, 0, 1920, 1080),
            cell_px: 8,
            px_per_unit: 1,
        };
        // A row 980 px wide with 410 of them on the monitor: its centre
        // isn't.
        let windows = [WindowNow {
            key: 1,
            rect: r(1500, 100, 2500, 900),
            desktop: false,
        }];
        let row = r(1510, 200, 2490, 240);
        let snapshots = HashMap::from([(1, snap(windows[0].rect, vec![button(row)], 1))]);
        let c = compose_all(&windows, &snapshots, &[FULL_HD]);
        let e = elements(&c, FULL_HD.id);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].bounds, Rect::new(1510, 200, 410, 40));
        assert_eq!(e[0].click_point, Point::new(1715, 220));
    }

    #[test]
    fn rows_with_a_pixel_or_two_on_the_screen_get_no_hints() {
        // Pushed off the panel's right edge, with 5 px of the window left and
        // 3 of the first row.
        let windows = [WindowNow {
            key: 1,
            rect: r(2555, 100, 3555, 900),
            desktop: false,
        }];
        let items = vec![
            button(r(2557, 200, 3500, 240)),
            button(r(2556, 300, 3500, 340)),
        ];
        let snapshots = HashMap::from([(1, snap(windows[0].rect, items, 2))]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        let e = elements(&c, PANEL.id);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].bounds, Rect::new(2556, 300, 4, 40));
    }

    #[test]
    fn a_covered_element_hanging_off_the_screen_is_clicked_in_its_largest_part_on_it() {
        // Window 1 cuts the row into 40 px left of it and 1,960 px right of
        // it, most of them past the panel's edge: 60 are on it.
        let windows = [
            WindowNow {
                key: 1,
                rect: r(2040, 0, 2500, 1000),
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(2000, 0, 4500, 1000),
                desktop: false,
            },
        ];
        let row = r(2000, 200, 4460, 240);
        let snapshots = HashMap::from([(2, snap(windows[1].rect, vec![button(row)], 1))]);
        let c = compose_all(&windows, &snapshots, &[LEFT, PANEL]);
        let e = elements(&c, PANEL.id);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].bounds, Rect::new(2500, 200, 60, 40));
        assert_eq!(e[0].click_point, Point::new(2530, 220));
        assert!(elements(&c, LEFT.id).is_empty());
    }

    #[test]
    fn an_element_across_two_monitors_is_clicked_in_its_larger_part() {
        // 700 px on the left monitor, 300 on the panel.
        let windows = [WindowNow {
            key: 1,
            rect: r(-1000, 100, 1000, 900),
            desktop: false,
        }];
        let items = vec![button(r(-700, 200, 300, 240))];
        let snapshots = HashMap::from([(1, snap(windows[0].rect, items, 1))]);
        let c = compose_all(&windows, &snapshots, &[PANEL, LEFT]);
        let left = elements(&c, LEFT.id);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].bounds, Rect::new(1860, 200, 700, 40));
        assert_eq!(left[0].click_point, Point::new(2210, 220));
        assert!(elements(&c, PANEL.id).is_empty());
    }

    #[test]
    fn a_window_that_moved_takes_its_elements_along() {
        let walked = r(0, 0, 800, 600);
        let windows = [WindowNow {
            key: 1,
            rect: walked.offset(300, 50),
            desktop: false,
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
            desktop: false,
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
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(0, 0, 2560, 1600),
                desktop: false,
            },
            // Hidden under 2: doesn't matter.
            WindowNow {
                key: 3,
                rect: r(10, 10, 300, 300),
                desktop: false,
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
            desktop: false,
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
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(400, 0, 1000, 500),
                desktop: false,
            },
        ];
        let snapshots = HashMap::from([
            (1, snap(windows[0].rect, vec![], 30)),
            (2, snap(windows[1].rect, vec![], 20)),
        ]);
        let c = compose_all(&windows, &snapshots, &[PANEL, LEFT]);
        let panel = c.get(PANEL.id).cloned().unwrap();
        assert_eq!(panel.taken_at, Timestamp(20_000_000));
        assert_eq!(panel.generation, 7);
        let left = c.get(LEFT.id).cloned().unwrap();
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
    fn a_monitors_stack_has_the_windows_on_it_in_its_own_pixels() {
        let across = r(-1000, 100, 1000, 900);
        let windows = [(7, r(10, 10, 60, 40)), (8, across), (9, PANEL.rect)];
        let left = LEFT.stack(windows);
        assert_eq!(
            left,
            WindowStack::new(vec![StackedWindow {
                id: 8,
                frame: Rect::new(1560, 100, 2000, 800),
            }])
        );
        let top = |x, y| PANEL.stack(windows).top(Point::new(x, y)).map(|w| w.id);
        assert_eq!(top(20, 20), Some(7));
        assert_eq!(top(500, 500), Some(8));
        assert_eq!(top(2000, 500), Some(9));
    }

    /// The Dell beside this Mac's built-in display: global space is points,
    /// and each display has 2 pixels per point.
    fn mac_monitors() -> [MonitorArea; 2] {
        let monitor = |id, px: (u32, u32), at: (f64, f64)| Monitor {
            id: MonitorId(id),
            name: String::new(),
            size_px: px,
            scale: 2.0,
            origin: GlobalPoint::new(at.0, at.1),
            px_per_global: 2.0,
            primary: id == 1,
        };
        [
            MonitorArea::from_monitor(&monitor(1, (6016, 3384), (0.0, 0.0))),
            MonitorArea::from_monitor(&monitor(2, (3360, 2100), (3008.0, 642.0))),
        ]
    }

    #[test]
    fn monitor_area_from_a_mac_display_is_in_points() {
        let [dell, built_in] = mac_monitors();
        assert_eq!(dell.rect, r(0, 0, 3008, 1692));
        assert_eq!(built_in.rect, r(3008, 642, 4688, 1692));
        assert_eq!(built_in.px_per_unit, 2);
        assert_eq!(built_in.cell_px, 16);
        assert_eq!(built_in.size(), (3360, 2100));
    }

    #[test]
    fn mac_elements_and_gaps_are_in_each_displays_pixels() {
        let [dell, built_in] = mac_monitors();
        // At (96, 64) points on the built-in display: whole 16 px cells.
        let windows = [WindowNow {
            key: 1,
            rect: r(3104, 706, 3904, 1306),
            desktop: false,
        }];
        let snapshots = HashMap::from([(
            1,
            snap(windows[0].rect, vec![button(r(3208, 802, 3308, 832))], 1),
        )]);
        let c = compose_all(&windows, &snapshots, &[dell, built_in]);
        let e = elements(&c, built_in.id);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].bounds, Rect::new(400, 320, 200, 60));
        assert_eq!(e[0].click_point, Point::new(500, 350));
        let s = c.get(built_in.id).cloned().unwrap();
        assert_eq!(s.known, vec![Rect::new(400, 320, 200, 60)]);
        // The button touches 13 × 4 cells.
        assert_eq!(gap_area(&c, built_in.id), 1600 * 1200 - 208 * 64);
        assert_eq!(gap_area(&c, dell.id), 0);
    }

    #[test]
    fn known_areas_are_cut_by_the_windows_above_and_go_to_every_monitor_they_are_on() {
        let windows = [
            WindowNow {
                key: 1,
                rect: r(0, 0, 300, 300),
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(-1000, 0, 1000, 1000),
                desktop: false,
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
            desktop: false,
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
                desktop: false,
            },
            WindowNow {
                key: 2,
                rect: r(1200, 0, 2400, 1600),
                desktop: false,
            },
        ];
        let mut failed = (*snap(windows[1].rect, vec![button(r(1200, 0, 2400, 1600))], 1)).clone();
        failed.complete = false;
        let snapshots = HashMap::from([(2, Arc::new(failed))]);
        let c = compose_all(&windows, &snapshots, &[PANEL]);
        let panel = c.get(PANEL.id).cloned().unwrap();
        assert!(!panel.complete);
        assert_eq!(panel.known, vec![Rect::new(1200, 0, 1200, 1600)]);
        assert_eq!(gap_area(&c, PANEL.id), 1200 * 1600);
        assert!(in_gap(&c, PANEL.id, Point::new(600, 800)));
        assert!(!in_gap(&c, PANEL.id, Point::new(1800, 800)));
    }

    /// The desktop over the whole panel, behind every window.
    const DESKTOP: WindowNow<u32> = WindowNow {
        key: 9,
        rect: PANEL.rect,
        desktop: true,
    };

    #[test]
    fn the_desktop_is_no_gap_walked_never_walked_or_after_a_failed_walk() {
        let icon = r(12, 12, 108, 132);
        let walked = snap(DESKTOP.rect, vec![button(icon)], 1);
        let mut failed = (*walked).clone();
        failed.complete = false;
        let cases = [
            ("walked", Some(walked), 1, true),
            ("never walked", None, 0, false),
            ("failed", Some(Arc::new(failed)), 1, false),
        ];
        for (name, walk, icons, complete) in cases {
            let snapshots = walk.map(|s| (DESKTOP.key, s)).into_iter().collect();
            let c = compose_all(&[DESKTOP], &snapshots, &[PANEL]);
            assert_eq!(gap_area(&c, PANEL.id), 0, "{name}");
            let points: Vec<Point> = elements(&c, PANEL.id)
                .iter()
                .map(|e| e.click_point)
                .collect();
            assert_eq!(points, vec![Point::new(60, 72); icons], "{name}");
            let panel = c.get(PANEL.id).cloned().unwrap();
            assert_eq!(panel.known.len(), icons, "{name}");
            assert_eq!(panel.complete, complete, "{name}");
        }
    }

    #[test]
    fn a_window_above_the_desktop_keeps_its_gaps() {
        // On whole 12 px cells, with one button; and one never walked.
        let walked = WindowNow {
            key: 1,
            rect: r(120, 120, 1320, 1080),
            desktop: false,
        };
        let unwalked = WindowNow {
            key: 2,
            rect: r(1440, 120, 2040, 720),
            desktop: false,
        };
        let items = vec![button(r(240, 240, 360, 300))];
        let snapshots = HashMap::from([
            (walked.key, snap(walked.rect, items, 1)),
            (DESKTOP.key, snap(DESKTOP.rect, vec![], 1)),
        ]);
        let c = compose_all(&[walked, unwalked, DESKTOP], &snapshots, &[PANEL]);
        let (first, second) = (1200 * 960 - 120 * 60, 600 * 600);
        assert_eq!(gap_area(&c, PANEL.id), first + second);
        assert!(in_gap(&c, PANEL.id, Point::new(600, 600)));
        assert!(in_gap(&c, PANEL.id, Point::new(1700, 400)));
        assert!(!in_gap(&c, PANEL.id, Point::new(60, 60)), "the wallpaper");
    }

    #[test]
    fn the_desktops_classes_are_progman_and_workerw() {
        assert!(is_desktop_class("Progman") && is_desktop_class("WorkerW"));
        for class in ["CabinetWClass", "Shell_TrayWnd", "Chrome_WidgetWin_1", ""] {
            assert!(!is_desktop_class(class), "{class}");
        }
    }
}
