// SPDX-License-Identifier: GPL-3.0-or-later
//! The candidate rules for which elements count as `known` (docs/PLAN.md,
//! "Gaps"). Each decides from what one walk already caches: bounds, control
//! type, enabled and the patterns. None needs another UI Automation call.
//!
//! "Inside" is by bounds: the walk is one flat `FindAll`, without parents.

use hootkey_a11y::clickable::{RawElement, control_type as ct, interactive_role};
use hootkey_a11y::geom::ScreenRect;
use hootkey_core::Role;

/// UIA's `Document` control type, which `hootkey-a11y` doesn't name.
pub const DOCUMENT: i32 = 50030;
pub const IMAGE: i32 = 50006;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// Not a candidate: what M1 gives hints for, any size. The floor.
    Clickable,
    /// A, the plan's starting rule: under a quarter of the window, and
    /// either clickable or with no smaller element inside it.
    Leaf,
    /// B: every element under a quarter of the window, containers too.
    Any,
    /// C: A, plus text of any size: Text and Edit elements whatever is
    /// inside them (VS Code's editor is one Text with its input field and
    /// find box inside), and Document leaves. A Document with elements
    /// inside is a page, which may hold a canvas, so it doesn't count.
    Text,
}

pub const N: usize = 4;
pub const RULES: [Rule; N] = [Rule::Clickable, Rule::Leaf, Rule::Any, Rule::Text];

impl Rule {
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn key(self) -> &'static str {
        match self {
            Rule::Clickable => "clickable",
            Rule::Leaf => "a-leaf",
            Rule::Any => "b-any",
            Rule::Text => "c-text",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Rule::Clickable => "clickable only",
            Rule::Leaf => "A",
            Rule::Any => "B",
            Rule::Text => "C",
        }
    }
}

/// One element of a walk, clipped to its window, with what the rules ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub bounds: ScreenRect,
    pub control_type: i32,
    /// What M1 hints: `hootkey_a11y::clickable`'s filter, before its dedupe
    /// (which doesn't change what is covered).
    pub clickable: bool,
    /// No other element with a smaller area lies inside it.
    pub leaf: bool,
    /// Under a quarter of the window's area.
    pub small: bool,
}

pub fn is_clickable(e: &RawElement) -> bool {
    e.enabled && (interactive_role(e.control_type).is_some() || e.has_pattern)
}

/// Text of any size, under rule C.
fn is_text(e: &Prepared) -> bool {
    match e.control_type {
        ct::TEXT | ct::EDIT => true,
        DOCUMENT => e.leaf,
        _ => false,
    }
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
        .filter_map(|e| {
            let bounds = e.bounds.intersect(&window)?;
            Some(Prepared {
                bounds,
                control_type: e.control_type,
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

pub fn counts(rule: Rule, e: &Prepared) -> bool {
    let a = e.small && (e.leaf || e.clickable);
    match rule {
        Rule::Clickable => e.clickable,
        Rule::Leaf => a,
        Rule::Any => e.small,
        Rule::Text => a || is_text(e),
    }
}

/// The known rectangles of one window under each rule.
pub fn known(prepared: &[Prepared]) -> [Vec<ScreenRect>; N] {
    RULES.map(|rule| {
        prepared
            .iter()
            .filter(|e| counts(rule, e))
            .map(|e| e.bounds)
            .collect()
    })
}

/// COCO categories: M1's roles for clickable elements, then what the
/// others are.
pub const CATEGORIES: [&str; 15] = [
    "button",
    "link",
    "menu_item",
    "tab",
    "check_box",
    "radio_button",
    "combo_box",
    "edit",
    "list_item",
    "tree_item",
    "other_clickable",
    "text",
    "image",
    "other_leaf",
    "container",
];

/// The category's id, counting from 1 as COCO does.
pub fn category(e: &Prepared) -> u32 {
    let i = if e.clickable {
        match interactive_role(e.control_type).unwrap_or(Role::Other) {
            Role::Button => 0,
            Role::Link => 1,
            Role::MenuItem => 2,
            Role::Tab => 3,
            Role::CheckBox => 4,
            Role::RadioButton => 5,
            Role::ComboBox => 6,
            Role::Edit => 7,
            Role::ListItem => 8,
            Role::TreeItem => 9,
            Role::Other => 10,
        }
    } else if e.control_type == ct::TEXT {
        11
    } else if e.control_type == IMAGE {
        12
    } else if e.leaf {
        13
    } else {
        14
    };
    i + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: ScreenRect = ScreenRect::new(0, 0, 1000, 800);
    const PANE: i32 = ct::PANE;

    fn el(control_type: i32, l: i32, t: i32, r: i32, b: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(l, t, r, b),
            control_type,
            enabled: true,
            has_pattern: false,
        }
    }

    fn rules_of(raw: &[RawElement]) -> Vec<[bool; N]> {
        prepare(raw, WINDOW)
            .iter()
            .map(|e| RULES.map(|r| counts(r, e)))
            .collect()
    }

    #[test]
    fn a_small_text_counts_under_every_rule_but_clickable() {
        let got = rules_of(&[el(ct::TEXT, 10, 10, 100, 30)]);
        assert_eq!(got, vec![[false, true, true, true]]);
    }

    #[test]
    fn a_container_counts_only_under_b() {
        // A toolbar with a button inside.
        let raw = [el(PANE, 0, 0, 500, 40), el(ct::BUTTON, 10, 5, 40, 35)];
        let got = rules_of(&raw);
        assert_eq!(got[0], [false, false, true, false]);
        assert_eq!(got[1], [true, true, true, true]);
    }

    #[test]
    fn a_clickable_container_counts_under_a() {
        // A list item with its text inside.
        let raw = [
            el(ct::LIST_ITEM, 0, 0, 300, 30),
            el(ct::TEXT, 30, 5, 200, 25),
        ];
        assert_eq!(rules_of(&raw)[0], [true, true, true, true]);
    }

    #[test]
    fn a_large_leaf_canvas_is_a_gap_under_every_candidate() {
        let got = rules_of(&[el(PANE, 0, 0, 1000, 700)]);
        assert_eq!(got, vec![[false, false, false, false]]);
    }

    #[test]
    fn a_large_editor_is_known_only_under_c_and_as_clickable() {
        let editor = [
            el(DOCUMENT, 0, 50, 1000, 800),
            el(ct::EDIT, 0, 50, 1000, 800),
        ];
        let got = rules_of(&editor);
        assert_eq!(got[0], [false, false, false, true]);
        assert_eq!(got[1], [true, false, false, true]);
    }

    #[test]
    fn a_large_text_with_elements_inside_counts_under_c() {
        // VS Code's editor: one Text, with its input field inside.
        let editor = [
            el(ct::TEXT, 0, 50, 1000, 800),
            el(ct::EDIT, 100, 100, 101, 120),
        ];
        assert_eq!(rules_of(&editor)[0], [false, false, false, true]);
    }

    #[test]
    fn a_page_with_a_canvas_in_it_does_not_count_under_c() {
        let page = [
            el(DOCUMENT, 0, 50, 1000, 800),
            el(IMAGE, 100, 100, 900, 700),
        ];
        assert_eq!(rules_of(&page)[0], [false, false, false, false]);
    }

    #[test]
    fn same_bounds_are_both_leaves() {
        let p = prepare(
            &[el(ct::TEXT, 0, 0, 10, 10), el(PANE, 0, 0, 10, 10)],
            WINDOW,
        );
        assert!(p.iter().all(|e| e.leaf));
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
    fn disabled_buttons_are_not_clickable_but_are_known() {
        let raw = [RawElement {
            enabled: false,
            ..el(ct::BUTTON, 0, 0, 10, 10)
        }];
        assert_eq!(rules_of(&raw), vec![[false, true, true, true]]);
    }

    #[test]
    fn categories() {
        let p = prepare(
            &[
                el(ct::HYPERLINK, 0, 0, 10, 10),
                el(ct::TEXT, 20, 0, 30, 10),
                el(PANE, 40, 0, 100, 50),
                el(ct::TEXT, 45, 5, 55, 15),
            ],
            WINDOW,
        );
        let cats: Vec<&str> = p
            .iter()
            .map(|e| CATEGORIES[category(e) as usize - 1])
            .collect();
        assert_eq!(cats, vec!["link", "text", "container", "text"]);
    }
}
