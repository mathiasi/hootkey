// SPDX-License-Identifier: GPL-3.0-or-later
//! Which accessibility elements get a hint: the M1 plan's "clickable" rule
//! and its dedupe, on plain data so it can be tested anywhere.

use hootkey_core::Role;

use crate::geom::ScreenRect;

/// UI Automation control type IDs (`UIA_*ControlTypeId`).
pub mod control_type {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TREE_ITEM: i32 = 50024;
    pub const GROUP: i32 = 50026;
    pub const DATA_ITEM: i32 = 50029;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const PANE: i32 = 50033;
    pub const HEADER_ITEM: i32 = 50035;
}

/// What one element's cache holds: everything "clickable" needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawElement {
    pub bounds: ScreenRect,
    pub control_type: i32,
    pub enabled: bool,
    /// Invoke, Toggle, SelectionItem or ExpandCollapse is available. A
    /// backend may skip reading the patterns, leaving this false, when the
    /// control type is interactive anyway.
    pub has_pattern: bool,
}

/// A clickable element, clipped to its window, in global screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    pub bounds: ScreenRect,
    pub role: Role,
}

/// The role of an interactive control type, or `None` for the others.
pub fn interactive_role(control_type_id: i32) -> Option<Role> {
    use self::control_type as ct;
    Some(match control_type_id {
        ct::BUTTON | ct::SPLIT_BUTTON => Role::Button,
        ct::CHECK_BOX => Role::CheckBox,
        ct::COMBO_BOX => Role::ComboBox,
        ct::EDIT => Role::Edit,
        ct::HYPERLINK => Role::Link,
        ct::LIST_ITEM | ct::DATA_ITEM => Role::ListItem,
        ct::MENU_ITEM => Role::MenuItem,
        ct::RADIO_BUTTON => Role::RadioButton,
        ct::TAB_ITEM => Role::Tab,
        ct::TREE_ITEM => Role::TreeItem,
        ct::HEADER_ITEM => Role::Other,
        _ => return None,
    })
}

/// Edges closer than this count as the same rectangle when deduping.
pub const SAME_EDGE_PX: i32 = 2;

fn same_place(a: &ScreenRect, b: &ScreenRect) -> bool {
    (a.left - b.left).abs() <= SAME_EDGE_PX
        && (a.top - b.top).abs() <= SAME_EDGE_PX
        && (a.right - b.right).abs() <= SAME_EDGE_PX
        && (a.bottom - b.bottom).abs() <= SAME_EDGE_PX
}

/// The clickable elements of one window walk, in walk order: an
/// interactive control type or one of the patterns, enabled, with an area
/// inside `window`. Elements in the same place (each edge within
/// [`SAME_EDGE_PX`]) get one hint: a container exactly covering its only
/// clickable child is one target. A specific role wins over
/// [`Role::Other`]; otherwise the first, outermost one stays.
pub fn clickable(raw: &[RawElement], window: ScreenRect) -> Vec<Item> {
    let mut items: Vec<Item> = raw
        .iter()
        .filter(|e| e.enabled)
        .filter_map(|e| {
            let role = match interactive_role(e.control_type) {
                Some(role) => role,
                None if e.has_pattern => Role::Other,
                None => return None,
            };
            let bounds = e.bounds.intersect(&window)?;
            Some(Item { bounds, role })
        })
        .collect();

    // Sweep in order of left edge: only items whose left edges are close
    // can be duplicates.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| (items[i].bounds.left, i));
    let mut dropped = vec![false; items.len()];
    for (pos, &i) in order.iter().enumerate() {
        if dropped[i] {
            continue;
        }
        for &j in &order[pos + 1..] {
            if items[j].bounds.left - items[i].bounds.left > SAME_EDGE_PX {
                break;
            }
            if dropped[j] || !same_place(&items[i].bounds, &items[j].bounds) {
                continue;
            }
            let (first, second) = if i < j { (i, j) } else { (j, i) };
            let loser = if items[first].role == Role::Other && items[second].role != Role::Other {
                first
            } else {
                second
            };
            dropped[loser] = true;
            if loser == i {
                break;
            }
        }
    }
    let mut keep = dropped.iter().map(|d| !d);
    items.retain(|_| keep.next().unwrap_or(false));
    items
}

#[cfg(test)]
mod tests {
    use super::control_type as ct;
    use super::*;

    const WINDOW: ScreenRect = ScreenRect::new(0, 0, 1000, 800);

    fn el(control_type: i32, l: i32, t: i32, r: i32, b: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(l, t, r, b),
            control_type,
            enabled: true,
            has_pattern: false,
        }
    }

    #[test]
    fn interactive_control_types_are_clickable() {
        let raw = [
            el(ct::BUTTON, 0, 0, 10, 10),
            el(ct::HYPERLINK, 20, 0, 30, 10),
            el(ct::TEXT, 40, 0, 50, 10),
            el(ct::PANE, 60, 0, 70, 10),
        ];
        let roles: Vec<Role> = clickable(&raw, WINDOW).iter().map(|i| i.role).collect();
        assert_eq!(roles, vec![Role::Button, Role::Link]);
    }

    #[test]
    fn a_pattern_makes_any_control_type_clickable() {
        let raw = [RawElement {
            has_pattern: true,
            ..el(ct::GROUP, 0, 0, 10, 10)
        }];
        assert_eq!(clickable(&raw, WINDOW)[0].role, Role::Other);
    }

    #[test]
    fn disabled_elements_are_dropped() {
        let raw = [RawElement {
            enabled: false,
            ..el(ct::BUTTON, 0, 0, 10, 10)
        }];
        assert!(clickable(&raw, WINDOW).is_empty());
    }

    #[test]
    fn elements_are_clipped_to_their_window() {
        let raw = [
            el(ct::BUTTON, 990, 790, 1010, 810),
            el(ct::BUTTON, 1000, 0, 1010, 10),
            el(ct::BUTTON, 5, 5, 5, 20),
        ];
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].bounds, ScreenRect::new(990, 790, 1000, 800));
    }

    #[test]
    fn a_container_covering_its_child_gets_one_hint() {
        // A list item exactly covering its button, both clickable.
        let raw = [
            el(ct::LIST_ITEM, 10, 10, 110, 30),
            el(ct::BUTTON, 10, 10, 110, 30),
        ];
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].role, Role::ListItem);
    }

    #[test]
    fn a_specific_role_beats_other_in_the_same_place() {
        let raw = [
            RawElement {
                has_pattern: true,
                ..el(ct::GROUP, 10, 10, 110, 30)
            },
            el(ct::HYPERLINK, 11, 11, 109, 29),
        ];
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].role, Role::Link);
    }

    #[test]
    fn nearby_but_different_elements_are_kept() {
        let raw = [
            el(ct::BUTTON, 10, 10, 30, 30),
            el(ct::BUTTON, 33, 10, 53, 30),
            el(ct::BUTTON, 10, 10, 30, 40),
        ];
        assert_eq!(clickable(&raw, WINDOW).len(), 3);
    }

    #[test]
    fn exact_duplicates_collapse_to_one() {
        let raw = [el(ct::BUTTON, 10, 10, 30, 30); 3];
        assert_eq!(clickable(&raw, WINDOW).len(), 1);
    }
}
