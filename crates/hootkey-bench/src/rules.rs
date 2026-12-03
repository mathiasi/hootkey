// SPDX-License-Identifier: GPL-3.0-or-later
//! The rules for which elements count as `known` (docs/PLAN.md, "Gaps"),
//! from Spike F: C was chosen (D-027), then narrowed to D (D-047); the
//! others stay in the corpus's annotations so a run can be compared under
//! each. Each decides from what
//! one walk already caches: bounds, kind, enabled and the actions.
//! None needs another UI Automation call. What they decide from is
//! `hootkey_a11y::known`'s, which Hootkey composes its gaps with.

use hootkey_a11y::clickable::{Kind, control_type as ct};
use hootkey_a11y::geom::ScreenRect;
pub use hootkey_a11y::known::{Prepared, prepare};
use hootkey_core::Role;

pub use ct::{DOCUMENT, IMAGE};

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
    /// D: C, less a small leaf of no kind accessibility names (a pane,
    /// group or custom element) with no action. Apps that draw their own
    /// controls report them that way (D-047).
    Named,
}

pub const N: usize = 5;
pub const RULES: [Rule; N] = [
    Rule::Clickable,
    Rule::Leaf,
    Rule::Any,
    Rule::Text,
    Rule::Named,
];

/// The rule Hootkey uses (D-047).
pub const CHOSEN: Rule = Rule::Named;

impl Rule {
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_key(key: &str) -> Option<Rule> {
        RULES.into_iter().find(|r| r.key() == key)
    }

    pub fn key(self) -> &'static str {
        match self {
            Rule::Clickable => "clickable",
            Rule::Leaf => "a-leaf",
            Rule::Any => "b-any",
            Rule::Text => "c-text",
            Rule::Named => "d-named",
        }
    }
}

pub fn counts(rule: Rule, e: &Prepared) -> bool {
    match rule {
        Rule::Clickable => e.clickable,
        Rule::Leaf => e.small_leaf_or_clickable(),
        Rule::Any => e.small,
        Rule::Text => e.is_known_under_c(),
        Rule::Named => e.is_known(),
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
        match e.kind.role().unwrap_or(Role::Other) {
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
    } else if e.kind == Kind::Text {
        11
    } else if e.kind == Kind::Image {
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
    use hootkey_a11y::clickable::RawElement;

    use super::*;

    const WINDOW: ScreenRect = ScreenRect::new(0, 0, 1000, 800);
    const PANE: i32 = ct::PANE;

    fn el(control_type: i32, l: i32, t: i32, r: i32, b: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(l, t, r, b),
            kind: ct::kind(control_type),
            enabled: true,
            has_action: false,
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
        assert_eq!(got, vec![[false, true, true, true, true]]);
    }

    #[test]
    fn a_container_counts_only_under_b() {
        // A toolbar with a button inside.
        let raw = [el(PANE, 0, 0, 500, 40), el(ct::BUTTON, 10, 5, 40, 35)];
        let got = rules_of(&raw);
        assert_eq!(got[0], [false, false, true, false, false]);
        assert_eq!(got[1], [true, true, true, true, true]);
    }

    #[test]
    fn a_clickable_container_counts_under_a() {
        // A list item with its text inside.
        let raw = [
            el(ct::LIST_ITEM, 0, 0, 300, 30),
            el(ct::TEXT, 30, 5, 200, 25),
        ];
        assert_eq!(rules_of(&raw)[0], [true, true, true, true, true]);
    }

    #[test]
    fn a_large_leaf_canvas_is_a_gap_under_every_candidate() {
        let got = rules_of(&[el(PANE, 0, 0, 1000, 700)]);
        assert_eq!(got, vec![[false, false, false, false, false]]);
    }

    #[test]
    fn a_small_pane_with_nothing_inside_counts_under_a_b_and_c_but_not_d() {
        // A tab Bambu Studio draws itself (D-047).
        let got = rules_of(&[el(PANE, 46, 31, 182, 67)]);
        assert_eq!(got, vec![[false, true, true, true, false]]);
    }

    #[test]
    fn a_large_editor_is_known_only_under_c_and_as_clickable() {
        let editor = [
            el(DOCUMENT, 0, 50, 1000, 800),
            el(ct::EDIT, 0, 50, 1000, 800),
        ];
        let got = rules_of(&editor);
        assert_eq!(got[0], [false, false, false, true, true]);
        assert_eq!(got[1], [true, false, false, true, true]);
    }

    #[test]
    fn a_large_text_with_elements_inside_counts_under_c() {
        // VS Code's editor: one Text, with its input field inside.
        let editor = [
            el(ct::TEXT, 0, 50, 1000, 800),
            el(ct::EDIT, 100, 100, 101, 120),
        ];
        assert_eq!(rules_of(&editor)[0], [false, false, false, true, true]);
    }

    #[test]
    fn a_page_with_a_canvas_in_it_does_not_count_under_c() {
        let page = [
            el(DOCUMENT, 0, 50, 1000, 800),
            el(IMAGE, 100, 100, 900, 700),
        ];
        assert_eq!(rules_of(&page)[0], [false, false, false, false, false]);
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
        assert_eq!(rules_of(&raw), vec![[false, true, true, true, true]]);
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
