// SPDX-License-Identifier: GPL-3.0-or-later
//! What accessibility accounts for in one window (docs/PLAN.md, "Gaps"):
//! rule C from Spike F (D-027). An element is known when it is
//! - smaller than a quarter of its window, and clickable or with no smaller
//!   element inside it (rule A), or
//! - Text or Edit of any size, whatever is inside it (VS Code reports its
//!   whole editor as one Text, with its input field inside), or
//! - a Document of any size with nothing inside. A Document with elements
//!   inside is a page, which may hold a canvas, so it isn't.
//!
//! Each decides from what one walk already caches: bounds, kind, enabled
//! and the actions. "Inside" is by bounds, since a walk on Windows is one
//! flat `FindAll`, without parents, so none of it costs a UI Automation
//! call. The Mac's walk has parents, but is judged the same way.

use crate::clickable::{Kind, RawElement};
use crate::geom::ScreenRect;

/// One element of a walk, clipped to its window, with what the rules ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prepared {
    /// Its place in the walk given to [`prepare`], for tools that keep
    /// more about each element.
    pub index: usize,
    pub bounds: ScreenRect,
    pub kind: Kind,
    /// What M1 hints: an interactive kind or an action, enabled.
    pub clickable: bool,
    /// No other element with a smaller area lies inside it.
    pub leaf: bool,
    /// Under a quarter of the window's area.
    pub small: bool,
}

impl Prepared {
    /// Rule A: small, and a leaf or clickable.
    pub fn small_leaf_or_clickable(&self) -> bool {
        self.small && (self.leaf || self.clickable)
    }

    /// Text of any size, under rule C.
    pub fn is_text(&self) -> bool {
        match self.kind {
            Kind::Text | Kind::Edit => true,
            Kind::Document => self.leaf,
            Kind::Interactive(_) | Kind::Image | Kind::Other => false,
        }
    }

    /// Rule C, which Hootkey uses (D-027).
    pub fn is_known(&self) -> bool {
        self.small_leaf_or_clickable() || self.is_text()
    }
}

pub fn is_clickable(e: &RawElement) -> bool {
    e.enabled && (e.kind.role().is_some() || e.has_action)
}

fn inside(inner: &ScreenRect, outer: &ScreenRect) -> bool {
    inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

/// The window's elements, clipped to it. Those outside it are dropped.
pub fn prepare(raw: &[RawElement], window: ScreenRect) -> Vec<Prepared> {
    let quarter = window.area() / 4;
    let mut out: Vec<Prepared> = raw
        .iter()
        .enumerate()
        .filter_map(|(index, e)| {
            let bounds = e.bounds.intersect(&window)?;
            Some(Prepared {
                index,
                bounds,
                kind: e.kind,
                clickable: is_clickable(e),
                leaf: true,
                small: bounds.area() < quarter,
            })
        })
        .collect();
    // Smallest first: only smaller elements can be inside one.
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by_key(|&i| out[i].bounds.area());
    let mut leaf = vec![true; out.len()];
    for (pos, &i) in order.iter().enumerate() {
        let (b, a) = (out[i].bounds, out[i].bounds.area());
        leaf[i] = !order[..pos]
            .iter()
            .any(|&j| out[j].bounds.area() < a && inside(&out[j].bounds, &b));
    }
    for (p, l) in out.iter_mut().zip(leaf) {
        p.leaf = l;
    }
    out
}

/// The window's known areas under rule C, clipped to it. One inside
/// another is left out, since it adds nothing to what is known, which
/// keeps the list short for composing.
pub fn known(raw: &[RawElement], window: ScreenRect) -> Vec<ScreenRect> {
    let mut rects: Vec<ScreenRect> = prepare(raw, window)
        .iter()
        .filter(|e| e.is_known())
        .map(|e| e.bounds)
        .collect();
    // Largest first, so a rect needs checking only against those kept.
    rects.sort_by_key(|r| std::cmp::Reverse(r.area()));
    let mut kept: Vec<ScreenRect> = Vec::with_capacity(rects.len());
    for r in rects {
        if !kept.iter().any(|k| inside(&r, k)) {
            kept.push(r);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clickable::control_type as ct;

    const WINDOW: ScreenRect = ScreenRect::new(0, 0, 1000, 800);

    fn el(control_type: i32, l: i32, t: i32, r: i32, b: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(l, t, r, b),
            kind: ct::kind(control_type),
            enabled: true,
            has_action: false,
        }
    }

    fn known_of(raw: &[RawElement]) -> Vec<bool> {
        prepare(raw, WINDOW)
            .iter()
            .map(Prepared::is_known)
            .collect()
    }

    #[test]
    fn a_small_text_is_known() {
        assert_eq!(known_of(&[el(ct::TEXT, 10, 10, 100, 30)]), vec![true]);
    }

    #[test]
    fn a_container_is_not_but_what_is_in_it_is() {
        // A toolbar with a button inside.
        let raw = [el(ct::PANE, 0, 0, 500, 40), el(ct::BUTTON, 10, 5, 40, 35)];
        assert_eq!(known_of(&raw), vec![false, true]);
    }

    #[test]
    fn a_clickable_container_is_known() {
        // A list item with its text inside.
        let raw = [
            el(ct::LIST_ITEM, 0, 0, 300, 30),
            el(ct::TEXT, 30, 5, 200, 25),
        ];
        assert_eq!(known_of(&raw), vec![true, true]);
    }

    #[test]
    fn a_large_leaf_canvas_is_not_known() {
        assert_eq!(known_of(&[el(ct::PANE, 0, 0, 1000, 700)]), vec![false]);
    }

    #[test]
    fn a_large_editor_is_known() {
        let editor = [
            el(ct::DOCUMENT, 0, 50, 1000, 800),
            el(ct::EDIT, 0, 50, 1000, 800),
        ];
        assert_eq!(known_of(&editor), vec![true, true]);
        // VS Code's editor: one Text, with its input field inside.
        let editor = [
            el(ct::TEXT, 0, 50, 1000, 800),
            el(ct::EDIT, 100, 100, 101, 120),
        ];
        assert_eq!(known_of(&editor), vec![true, true]);
    }

    #[test]
    fn a_page_with_a_canvas_in_it_is_not_known() {
        let page = [
            el(ct::DOCUMENT, 0, 50, 1000, 800),
            el(ct::IMAGE, 100, 100, 900, 700),
        ];
        assert_eq!(known_of(&page), vec![false, false]);
    }

    #[test]
    fn disabled_buttons_are_not_clickable_but_are_known() {
        let raw = [RawElement {
            enabled: false,
            ..el(ct::BUTTON, 0, 0, 10, 10)
        }];
        let p = prepare(&raw, WINDOW);
        assert!(!p[0].clickable && p[0].is_known());
    }

    #[test]
    fn elements_are_clipped_and_those_outside_dropped() {
        let p = prepare(
            &[
                el(ct::TEXT, 990, 790, 1010, 810),
                el(ct::TEXT, 1000, 0, 1010, 10),
            ],
            WINDOW,
        );
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].bounds, ScreenRect::new(990, 790, 1000, 800));
    }

    #[test]
    fn known_areas_inside_others_are_left_out() {
        let raw = [
            el(ct::LIST_ITEM, 0, 0, 300, 30),
            el(ct::TEXT, 30, 5, 200, 25),
            el(ct::BUTTON, 290, 0, 330, 30),
            el(ct::PANE, 0, 0, 1000, 700),
        ];
        assert_eq!(
            known(&raw, WINDOW),
            vec![
                ScreenRect::new(0, 0, 300, 30),
                ScreenRect::new(290, 0, 330, 30)
            ]
        );
    }
}
