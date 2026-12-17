// SPDX-License-Identifier: GPL-3.0-or-later
//! Per image, pixel by pixel: which window shows where, and which pixels its
//! accessibility knows under a rule. A gap is a pixel a window shows that it
//! doesn't know; the desktop has none (D-078). Exact for the rectangles the
//! apps report.

use hootkey_a11y::compose::is_desktop_class;
use hootkey_a11y::geom::{ScreenRect, uncovered};
use hootkey_core::merge::Area;
use hootkey_core::{Point, Rect};

use crate::coco::{Annotation, Dataset, Image};
use crate::rules::{DOCUMENT, Rule};

pub const NOBODY: u16 = u16::MAX;

/// The topmost window at each pixel of one monitor.
#[derive(Clone, Debug)]
pub struct Owner {
    pub monitor: ScreenRect,
    pub w: usize,
    pub h: usize,
    pub at: Vec<u16>,
}

/// `r` clipped to the monitor, in the monitor's pixels.
fn local(r: &ScreenRect, monitor: &ScreenRect) -> Option<(usize, usize, usize, usize)> {
    let c = r.intersect(monitor)?;
    Some((
        (c.left - monitor.left) as usize,
        (c.top - monitor.top) as usize,
        (c.right - monitor.left) as usize,
        (c.bottom - monitor.top) as usize,
    ))
}

impl Owner {
    /// `windows` topmost first, in global pixels.
    pub fn new(monitor: ScreenRect, windows: &[ScreenRect]) -> Self {
        let (w, h) = (monitor.width() as usize, monitor.height() as usize);
        let mut at = vec![NOBODY; w * h];
        for (i, win) in windows.iter().enumerate().take(usize::from(NOBODY)) {
            let Some((x0, y0, x1, y1)) = local(win, &monitor) else {
                continue;
            };
            for y in y0..y1 {
                for o in &mut at[y * w + x0..y * w + x1] {
                    if *o == NOBODY {
                        *o = i as u16;
                    }
                }
            }
        }
        Self { monitor, w, h, at }
    }

    pub fn get(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return None;
        }
        let o = self.at[y as usize * self.w + x as usize];
        (o != NOBODY).then_some(usize::from(o))
    }

    /// Pixels of `r` (global) that `window` shows on this monitor.
    pub fn shown(&self, window: usize, r: &ScreenRect) -> u64 {
        let Some((x0, y0, x1, y1)) = local(r, &self.monitor) else {
            return 0;
        };
        (y0..y1)
            .map(|y| {
                self.at[y * self.w + x0..y * self.w + x1]
                    .iter()
                    .filter(|&&o| usize::from(o) == window)
                    .count() as u64
            })
            .sum()
    }
}

/// One image's gaps under one rule.
#[derive(Clone, Debug)]
pub struct Gaps {
    pub owner: Owner,
    /// 1 where the window at the pixel knows it, and on all the desktop
    /// shows, which is never a gap.
    pub known: Vec<u8>,
    /// What the rule counts as known, with covered parts cut away, in the
    /// image's pixels: what Hootkey's `A11ySnapshot::known` would hold.
    pub known_rects: Vec<Rect>,
}

/// Under rule D, an element that starts inside a page (a Document) is cut
/// to the page, the largest if pages nest, as `hootkey_a11y::known::prepare`
/// does (D-047). The corpus keeps each element's own bounds, so the bench
/// cuts them here.
fn cut_to_page(ds: &Dataset, image: &Image, a: &Annotation) -> Option<ScreenRect> {
    let r = a.rect();
    let page = ds
        .annotations
        .iter()
        .filter(|p| {
            p.image_id == image.id
                && p.window == a.window
                && p.id != a.id
                && p.control_type == DOCUMENT
        })
        .map(Annotation::rect)
        .filter(|p| p.contains(r.left, r.top))
        .max_by_key(ScreenRect::area);
    match page {
        Some(p) => r.intersect(&p),
        None => Some(r),
    }
}

impl Gaps {
    pub fn new(ds: &Dataset, image: &Image, rule: &str) -> Self {
        let cut = rule == Rule::Named.key();
        let monitor = image.rect();
        let windows: Vec<ScreenRect> = ds.windows.iter().map(|w| w.rect()).collect();
        let owner = Owner::new(monitor, &windows);
        let desktop: Vec<bool> = ds
            .windows
            .iter()
            .map(|w| is_desktop_class(&w.class))
            .collect();
        let mut known: Vec<u8> = owner
            .at
            .iter()
            .map(|&o| u8::from(desktop.get(usize::from(o)) == Some(&true)))
            .collect();
        let mut known_rects = Vec::new();
        for a in ds
            .annotations
            .iter()
            .filter(|a| a.image_id == image.id && a.is_known(rule))
        {
            if ds.windows.get(a.window).is_none_or(|w| w.blind) {
                continue;
            }
            let rect = if cut {
                let Some(r) = cut_to_page(ds, image, a) else {
                    continue;
                };
                r
            } else {
                a.rect()
            };
            let global = rect.offset(monitor.left, monitor.top);
            for piece in uncovered(global, &windows[..a.window.min(windows.len())]) {
                known_rects.push(piece.to_local((monitor.left, monitor.top)));
            }
            let Some((x0, y0, x1, y1)) = local(&global, &monitor) else {
                continue;
            };
            for y in y0..y1 {
                let row = y * owner.w;
                for x in x0..x1 {
                    if usize::from(owner.at[row + x]) == a.window {
                        known[row + x] = 1;
                    }
                }
            }
        }
        Self {
            owner,
            known,
            known_rects,
        }
    }

    pub fn is_gap(&self, x: i32, y: i32) -> bool {
        self.owner.get(x, y).is_some() && self.known[y as usize * self.owner.w + x as usize] == 0
    }

    pub fn gap_px(&self) -> u64 {
        (0..self.known.len())
            .filter(|&p| self.owner.at[p] != NOBODY && self.known[p] == 0)
            .count() as u64
    }
}

impl Area for Gaps {
    fn contains(&self, p: Point) -> bool {
        self.is_gap(p.x, p.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coco::{Annotation, Window};

    fn window(z: usize, rect: [i32; 4], blind: bool) -> Window {
        Window {
            z,
            exe: "a.exe".into(),
            rect,
            blind,
            ..Window::default()
        }
    }

    fn known(image_id: u32, window: usize, bbox: [i64; 4]) -> Annotation {
        Annotation {
            image_id,
            window,
            bbox,
            known: vec!["c-text".into()],
            shown: 1.0,
            ..Annotation::default()
        }
    }

    fn dataset(windows: Vec<Window>, annotations: Vec<Annotation>) -> (Dataset, Image) {
        // A monitor left of the primary one, at negative x.
        let image = Image {
            id: 1,
            width: 100,
            height: 50,
            monitor_rect: [-100, 0, 0, 50],
            dpi: 96,
            ..Image::default()
        };
        let ds = Dataset {
            images: vec![image.clone()],
            annotations,
            windows,
            ..Dataset::default()
        };
        (ds, image)
    }

    #[test]
    fn known_counts_only_where_its_window_shows() {
        // Window 0 covers the left half; window 1 the whole monitor and
        // knows a box across both halves.
        let (ds, image) = dataset(
            vec![
                window(0, [-100, 0, -50, 50], false),
                window(1, [-100, 0, 0, 50], false),
            ],
            vec![known(1, 1, [30, 10, 40, 10])],
        );
        let g = Gaps::new(&ds, &image, "c-text");
        assert!(g.is_gap(40, 15), "window 0 shows there and knows nothing");
        assert!(!g.is_gap(60, 15));
        assert_eq!(g.known_rects, vec![Rect::new(50, 10, 20, 10)]);
        assert_eq!(g.gap_px(), 100 * 50 - 20 * 10);
    }

    #[test]
    fn under_d_what_starts_inside_a_page_is_cut_to_it() {
        let page = Annotation {
            id: 1,
            control_type: DOCUMENT,
            ..known(1, 0, [0, 0, 100, 20])
        };
        let text = Annotation {
            id: 2,
            known: vec!["c-text".into(), "d-named".into()],
            ..known(1, 0, [10, 10, 50, 30])
        };
        let (ds, image) = dataset(vec![window(0, [-100, 0, 0, 50], false)], vec![page, text]);
        let c = Gaps::new(&ds, &image, "c-text");
        let d = Gaps::new(&ds, &image, "d-named");
        assert!(!c.is_gap(20, 30), "under C the text runs past the page");
        assert!(d.is_gap(20, 30));
        assert!(!d.is_gap(20, 15));
    }

    #[test]
    fn a_blind_window_knows_nothing() {
        let (ds, image) = dataset(
            vec![window(0, [-100, 0, 0, 50], true)],
            vec![known(1, 0, [0, 0, 50, 50])],
        );
        let g = Gaps::new(&ds, &image, "c-text");
        assert!(g.is_gap(10, 10));
        assert!(g.known_rects.is_empty());
    }

    #[test]
    fn the_desktop_is_no_gap_and_a_window_above_it_is() {
        let desktop = Window {
            class: "Progman".into(),
            ..window(1, [-100, 0, 0, 50], false)
        };
        let (ds, image) = dataset(vec![window(0, [-100, 0, -50, 50], false), desktop], vec![]);
        let g = Gaps::new(&ds, &image, "c-text");
        assert!(g.is_gap(20, 25));
        assert!(!g.is_gap(80, 25));
        assert_eq!(g.gap_px(), 50 * 50);
    }

    #[test]
    fn no_window_is_no_gap() {
        let (ds, image) = dataset(vec![window(0, [-100, 0, -90, 10], false)], vec![]);
        let g = Gaps::new(&ds, &image, "c-text");
        assert!(g.is_gap(5, 5));
        assert!(!g.is_gap(50, 30));
        assert!(!g.is_gap(-1, 0));
    }
}
