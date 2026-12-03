// SPDX-License-Identifier: GPL-3.0-or-later
//! What accessibility accounts for in one window (docs/PLAN.md, "Gaps"):
//! rule D (D-047), which narrows Spike F's rule C (D-027). An element is
//! known when it is
//! - smaller than a quarter of its window, and clickable, or with no smaller
//!   element inside it and a kind accessibility names: text, an image, a
//!   document or an interactive kind, even disabled. A pane, group or custom
//!   element with no action and nothing inside isn't known: apps that draw
//!   their own controls report their buttons and tabs that way (Bambu
//!   Studio's tab bar, its dialogs' buttons), so vision looks there. Under C
//!   it was known, as rule A has it.
//! - Text or Edit of any size, whatever is inside it (VS Code reports its
//!   whole editor as one Text, with its input field inside), or
//! - a Document of any size with nothing inside. A Document with elements
//!   inside is a page, which may hold a canvas, so it isn't.
//!
//! Under D, an element that starts inside a page is also cut to the page's
//! bounds. A page reports its elements where they would be unscrolled, so
//! a paragraph scrolled partly out of view runs past the page's edge, over
//! whatever is around it: in Bambu Studio's update dialog, over the
//! dialog's own buttons (D-047). The page is the largest Document the
//! element starts in: a page can mark parts of itself as documents (Slack
//! marks each message), and those touch, so cutting to them would cut away
//! what is known.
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

    /// Rule D's part of A: small, and clickable or a leaf of a kind
    /// accessibility names. A leaf of no such kind is a gap.
    pub fn small_named_leaf_or_clickable(&self) -> bool {
        self.small && (self.clickable || (self.leaf && self.kind != Kind::Other))
    }

    /// Text of any size, under rules C and D.
    pub fn is_text(&self) -> bool {
        match self.kind {
            Kind::Text | Kind::Edit => true,
            Kind::Document => self.leaf,
            Kind::Interactive(_) | Kind::Image | Kind::Other => false,
        }
    }

    /// Rule C (D-027), which Hootkey used until D-047. The bench still
    /// reports it.
    pub fn is_known_under_c(&self) -> bool {
        self.small_leaf_or_clickable() || self.is_text()
    }

    /// Rule D, which Hootkey uses (D-047).
    pub fn is_known(&self) -> bool {
        self.small_named_leaf_or_clickable() || self.is_text()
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

/// The window's elements, clipped to it, and each that starts inside a
/// page (a Document) clipped to that page, the largest if pages nest.
/// Those outside the window are dropped.
pub fn prepare(raw: &[RawElement], window: ScreenRect) -> Vec<Prepared> {
    let quarter = window.area() / 4;
    let in_window: Vec<Option<ScreenRect>> =
        raw.iter().map(|e| e.bounds.intersect(&window)).collect();
    let pages: Vec<(usize, ScreenRect)> = raw
        .iter()
        .zip(&in_window)
        .enumerate()
        .filter(|(_, (e, _))| e.kind == Kind::Document)
        .filter_map(|(i, (_, b))| b.map(|b| (i, b)))
        .collect();
    let mut out: Vec<Prepared> = raw
        .iter()
        .zip(in_window)
        .enumerate()
        .filter_map(|(index, (e, in_window))| {
            let mut bounds = in_window?;
            let page = pages
                .iter()
                .filter(|(i, p)| *i != index && p.contains(bounds.left, bounds.top))
                .max_by_key(|(_, p)| p.area());
            if let Some((_, p)) = page {
                bounds = bounds.intersect(p)?;
            }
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

/// The window's known areas under rule D, clipped to it. One inside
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
    fn a_small_pane_with_nothing_inside_and_no_action_is_not_known() {
        // Bambu Studio's tabs and its dialogs' buttons: drawn by the app,
        // reported as plain panes (D-047). Under C they were known.
        let p = prepare(&[el(ct::PANE, 46, 31, 182, 67)], WINDOW);
        assert!(p[0].leaf && p[0].small && !p[0].clickable);
        assert!(!p[0].is_known());
        assert!(p[0].is_known_under_c());
        // The same with an action of its own is clickable, so known.
        let raw = [RawElement {
            has_action: true,
            ..el(ct::PANE, 46, 31, 182, 67)
        }];
        assert_eq!(known_of(&raw), vec![true]);
    }

    #[test]
    fn small_leaves_of_a_named_kind_stay_known() {
        let raw = [
            el(ct::IMAGE, 0, 0, 16, 16),
            el(ct::TEXT, 20, 0, 80, 16),
            el(ct::DOCUMENT, 100, 0, 200, 50),
        ];
        assert_eq!(known_of(&raw), vec![true, true, true]);
    }

    #[test]
    fn what_starts_inside_a_page_is_cut_to_it() {
        // Bambu Studio's update dialog: a page over the top, and a paragraph
        // scrolled partly out of it, over the dialog's own buttons below.
        let raw = [
            el(ct::DOCUMENT, 8, 32, 668, 511),
            el(ct::TEXT, 28, 430, 625, 546),
            el(ct::PANE, 380, 516, 456, 540),
            // A pane around the page, from the same corner: cut to it too.
            el(ct::PANE, 8, 32, 668, 560),
        ];
        let p = prepare(&raw, WINDOW);
        assert_eq!(p[1].bounds, ScreenRect::new(28, 430, 625, 511));
        assert_eq!(p[2].bounds, ScreenRect::new(380, 516, 456, 540));
        assert_eq!(p[3].bounds, ScreenRect::new(8, 32, 668, 511));
        assert!(!known(&raw, WINDOW).iter().any(|k| k.overlaps(&p[2].bounds)));
    }

    #[test]
    fn the_largest_page_wins() {
        let raw = [
            el(ct::DOCUMENT, 0, 0, 1000, 700),
            // A message marked as a document, as Slack does, and the next
            // message, starting on its last row.
            el(ct::DOCUMENT, 100, 100, 900, 154),
            el(ct::LIST_ITEM, 100, 153, 900, 207),
            // A paragraph running past the page.
            el(ct::TEXT, 150, 650, 500, 760),
        ];
        let p = prepare(&raw, WINDOW);
        assert_eq!(p[2].bounds, ScreenRect::new(100, 153, 900, 207));
        assert_eq!(p[3].bounds, ScreenRect::new(150, 650, 500, 700));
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
