// SPDX-License-Identifier: GPL-3.0-or-later
//! Which accessibility elements get a hint: the M1 plan's "clickable" rule
//! and its dedupe, on plain data so it can be tested anywhere.

use hootkey_core::Role;

use crate::geom::ScreenRect;

/// What an element is, as far as hints and the known rule (D-027) care.
/// Each backend maps its own types to it: UI Automation's control types
/// ([`control_type::kind`]), the Mac's roles (`mac::roles`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Gets a hint whatever its actions. An edit field is [`Kind::Edit`],
    /// never `Interactive(Role::Edit)`.
    Interactive(Role),
    Text,
    /// A text field: interactive, and text under the known rule.
    Edit,
    Image,
    /// A web page or other document.
    Document,
    Other,
}

impl Kind {
    /// The role of an interactive kind, or `None` for the others.
    pub fn role(self) -> Option<Role> {
        match self {
            Kind::Interactive(role) => Some(role),
            Kind::Edit => Some(Role::Edit),
            Kind::Text | Kind::Image | Kind::Document | Kind::Other => None,
        }
    }
}

/// UI Automation control type IDs (`UIA_*ControlTypeId`).
pub mod control_type {
    use hootkey_core::Role;

    use super::Kind;

    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TREE_ITEM: i32 = 50024;
    pub const GROUP: i32 = 50026;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const PANE: i32 = 50033;
    pub const HEADER_ITEM: i32 = 50035;

    /// The kind of a control type: M1's interactive ones by their role.
    pub fn kind(control_type_id: i32) -> Kind {
        let role = match control_type_id {
            BUTTON | SPLIT_BUTTON => Role::Button,
            CHECK_BOX => Role::CheckBox,
            COMBO_BOX => Role::ComboBox,
            EDIT => return Kind::Edit,
            HYPERLINK => Role::Link,
            LIST_ITEM | DATA_ITEM => Role::ListItem,
            MENU_ITEM => Role::MenuItem,
            RADIO_BUTTON => Role::RadioButton,
            TAB_ITEM => Role::Tab,
            TREE_ITEM => Role::TreeItem,
            HEADER_ITEM => Role::Other,
            TEXT => return Kind::Text,
            IMAGE => return Kind::Image,
            DOCUMENT => return Kind::Document,
            _ => return Kind::Other,
        };
        Kind::Interactive(role)
    }
}

/// What one element's cache holds: everything "clickable" needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawElement {
    pub bounds: ScreenRect,
    pub kind: Kind,
    pub enabled: bool,
    /// The element has an action of its own, whatever its kind: Invoke,
    /// Toggle, SelectionItem or ExpandCollapse on Windows; `AXPress`,
    /// `AXConfirm`, `AXOpen` or `AXPick` on the Mac.
    pub has_action: bool,
}

/// A clickable element, clipped to its window, in global screen units.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    pub bounds: ScreenRect,
    pub role: Role,
    /// It has an action of its own ([`RawElement::has_action`]), rather
    /// than being clickable by its kind alone.
    pub own_action: bool,
}

/// Edges closer than this count as the same rectangle when deduping.
pub const SAME_EDGE_PX: i32 = 2;

fn same_place(a: &ScreenRect, b: &ScreenRect) -> bool {
    (a.left - b.left).abs() <= SAME_EDGE_PX
        && (a.top - b.top).abs() <= SAME_EDGE_PX
        && (a.right - b.right).abs() <= SAME_EDGE_PX
        && (a.bottom - b.bottom).abs() <= SAME_EDGE_PX
}

/// Roles of things picked from a list, a tree or a tab bar. M1 gave an
/// element inside one of them a second hint over the first: File
/// Explorer's name field inside its item, and something inside each row of
/// VS Code's file list (docs/plans/M1.md, step 8).
fn holds_parts(role: Role) -> bool {
    matches!(role, Role::ListItem | Role::TreeItem | Role::Tab)
}

fn inside(inner: &ScreenRect, outer: &ScreenRect) -> bool {
    inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

/// The clickable elements of one window walk, in walk order: an
/// interactive kind or an action of its own, enabled, with an area inside
/// `window`.
/// - Elements in the same place (each edge within [`SAME_EDGE_PX`]) get one
///   hint: a container exactly covering its only clickable child is one
///   target. A specific role wins over [`Role::Other`]; otherwise the
///   first, outermost one stays.
/// - An element inside a list item, tree item or tab, without an action of
///   its own, gets none: the item's hint is for it. One with an action of
///   its own, such as a tab's close button, keeps its hint (D-040).
pub fn clickable(raw: &[RawElement], window: ScreenRect) -> Vec<Item> {
    let mut items: Vec<Item> = raw
        .iter()
        .filter(|e| e.enabled)
        .filter_map(|e| {
            let role = match e.kind.role() {
                Some(role) => role,
                None if e.has_action => Role::Other,
                None => return None,
            };
            let bounds = e.bounds.intersect(&window)?;
            Some(Item {
                bounds,
                role,
                own_action: e.has_action,
            })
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

    let holders: Vec<usize> = (0..items.len())
        .filter(|&i| !dropped[i] && holds_parts(items[i].role))
        .collect();
    for j in 0..items.len() {
        if dropped[j] || items[j].own_action {
            continue;
        }
        let b = items[j].bounds;
        dropped[j] = holders
            .iter()
            .any(|&i| i != j && items[i].bounds.area() > b.area() && inside(&b, &items[i].bounds));
    }
    let mut keep = dropped.iter().map(|d| !d);
    items.retain(|_| keep.next().unwrap_or(false));
    items
}

/// An element whose own frame is smaller than this on both sides stands
/// in for a control drawn elsewhere. Web pages hide a checkbox's input
/// and draw their own; Chrome gives the hidden one a 1×1 frame at the
/// drawn box's corner, and a click there misses it (M3 step 6).
pub const TINY: i32 = 4;
/// How many elements up a tiny element's box may come from.
pub const TINY_CLIMB: usize = 3;

/// Where a walked element sits, beside its [`RawElement`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// The nearest element above it in the walk with an area, by index.
    pub parent: Option<usize>,
    /// Its own frame, before clipping, is under [`TINY`] on both sides.
    pub tiny: bool,
}

fn counts(e: &RawElement) -> bool {
    e.enabled && (e.kind.role().is_some() || e.has_action)
}

/// A control of its own that a tiny element mustn't take the place of:
/// one with a role, not a group that only has an action, such as a label.
fn rivals(e: &RawElement) -> bool {
    e.enabled && e.kind.role().is_some_and(|r| r != Role::Other)
}

/// `r` holds the point, give or take [`SAME_EDGE_PX`]: a page's hidden
/// input can sit a point outside what holds it.
fn holds(r: &ScreenRect, (x, y): (i32, i32)) -> bool {
    let e = SAME_EDGE_PX;
    ScreenRect::new(r.left - e, r.top - e, r.right + e, r.bottom + e).contains(x, y)
}

/// Gives each tiny clickable element the box of the nearest element above
/// it, at most [`TINY_CLIMB`] up, that isn't tiny itself and holds the
/// tiny one's centre, if that box holds no other control's centre
/// ([`rivals`]). Elements on the way up and those holding the box don't
/// count as others. The hint and the click then go to what the page drew:
/// a page that hides a checkbox's input usually draws the box in the
/// label beside it, and the box holding both is the one to click (M3 step
/// 6). A tiny element without such a box keeps its own. `places` matches
/// `raw`, index for index.
pub fn grow_tiny(raw: &mut [RawElement], places: &[Place]) {
    let mut grown = Vec::new();
    for (i, (e, place)) in raw.iter().zip(places).enumerate() {
        if !place.tiny || !counts(e) {
            continue;
        }
        let centre = e.bounds.center();
        let mut chain = vec![i];
        let mut up = place.parent;
        for _ in 0..TINY_CLIMB {
            let Some(a) = up.filter(|&a| a < raw.len()) else {
                break;
            };
            chain.push(a);
            up = places.get(a).and_then(|p| p.parent);
            let held = raw[a].bounds;
            if places.get(a).is_some_and(|p| p.tiny) || !holds(&held, centre) {
                continue;
            }
            let rival = raw.iter().enumerate().any(|(j, o)| {
                rivals(o)
                    && !chain.contains(&j)
                    && !inside(&held, &o.bounds)
                    && held.contains(o.bounds.center().0, o.bounds.center().1)
            });
            if !rival {
                grown.push((i, held));
            }
            break;
        }
    }
    for (i, bounds) in grown {
        if let Some(e) = raw.get_mut(i) {
            e.bounds = bounds;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::control_type as ct;
    use super::*;

    const WINDOW: ScreenRect = ScreenRect::new(0, 0, 1000, 800);

    fn el(control_type: i32, l: i32, t: i32, r: i32, b: i32) -> RawElement {
        RawElement {
            bounds: ScreenRect::new(l, t, r, b),
            kind: ct::kind(control_type),
            enabled: true,
            has_action: false,
        }
    }

    #[test]
    fn control_types_map_to_kinds() {
        assert_eq!(ct::kind(ct::SPLIT_BUTTON), Kind::Interactive(Role::Button));
        assert_eq!(ct::kind(ct::DATA_ITEM), Kind::Interactive(Role::ListItem));
        assert_eq!(ct::kind(ct::HEADER_ITEM), Kind::Interactive(Role::Other));
        assert_eq!(ct::kind(ct::EDIT), Kind::Edit);
        assert_eq!(ct::kind(ct::TEXT), Kind::Text);
        assert_eq!(ct::kind(ct::IMAGE), Kind::Image);
        assert_eq!(ct::kind(ct::DOCUMENT), Kind::Document);
        assert_eq!(ct::kind(ct::PANE), Kind::Other);
        assert_eq!(Kind::Edit.role(), Some(Role::Edit));
        assert_eq!(Kind::Text.role(), None);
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
    fn an_action_makes_any_kind_clickable() {
        let raw = [RawElement {
            has_action: true,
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
                has_action: true,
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

    fn with_action(e: RawElement) -> RawElement {
        RawElement {
            has_action: true,
            ..e
        }
    }

    #[test]
    fn a_part_of_an_item_without_an_action_of_its_own_gets_no_hint() {
        // File Explorer: an item, with its name as an edit field inside.
        let raw = [
            with_action(el(ct::LIST_ITEM, 10, 10, 110, 130)),
            el(ct::EDIT, 15, 100, 105, 125),
        ];
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].role, Role::ListItem);
        // A tree item's part too.
        let raw = [
            with_action(el(ct::TREE_ITEM, 0, 0, 300, 22)),
            el(ct::BUTTON, 20, 2, 280, 20),
        ];
        assert_eq!(clickable(&raw, WINDOW).len(), 1);
    }

    #[test]
    fn a_part_with_an_action_of_its_own_keeps_its_hint() {
        // A tab and its close button.
        let raw = [
            with_action(el(ct::TAB_ITEM, 0, 0, 200, 32)),
            with_action(el(ct::BUTTON, 170, 6, 190, 26)),
        ];
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 2);
        assert!(items[1].own_action);
    }

    #[test]
    fn only_items_drop_their_parts() {
        // An expander with a pattern, holding a text field: not an item, so
        // the field keeps its hint.
        let raw = [
            with_action(el(ct::GROUP, 0, 0, 600, 200)),
            el(ct::EDIT, 20, 100, 300, 130),
        ];
        assert_eq!(clickable(&raw, WINDOW).len(), 2);
        // Next to an item, not inside it.
        let raw = [
            with_action(el(ct::LIST_ITEM, 0, 0, 100, 20)),
            el(ct::EDIT, 90, 0, 200, 20),
        ];
        assert_eq!(clickable(&raw, WINDOW).len(), 2);
    }

    fn place(parent: Option<usize>, tiny: bool) -> Place {
        Place { parent, tiny }
    }

    #[test]
    fn a_tiny_checkbox_takes_its_labels_box() {
        // A row holding a label holding a hidden 1×1 checkbox at the corner
        // of the box the page drew.
        let mut raw = [
            el(ct::GROUP, 0, 0, 600, 40),
            el(ct::GROUP, 100, 10, 160, 30),
            el(ct::CHECK_BOX, 100, 10, 101, 11),
            el(ct::TEXT, 120, 12, 160, 28),
        ];
        let places = [
            place(None, false),
            place(Some(0), false),
            place(Some(1), true),
            place(Some(1), false),
        ];
        grow_tiny(&mut raw, &places);
        assert_eq!(raw[2].bounds, ScreenRect::new(100, 10, 160, 30));
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].role, Role::CheckBox);
    }

    #[test]
    fn a_hidden_input_beside_its_label_takes_their_box() {
        // dba.dk: a fieldset holding the input, hidden as 1×1 a point left
        // of it, and a label beside it that draws the box and has an
        // action of its own.
        let mut raw = [
            el(ct::GROUP, 1000, 460, 1711, 498),
            el(ct::GROUP, 1446, 476, 1468, 498),
            el(ct::CHECK_BOX, 1445, 476, 1446, 477),
            with_action(el(ct::GROUP, 1446, 477, 1466, 499)),
            el(ct::CHECK_BOX, 1525, 476, 1526, 477),
        ];
        let places = [
            place(None, false),
            place(Some(0), false),
            place(Some(1), true),
            place(Some(1), false),
            place(Some(0), true),
        ];
        grow_tiny(&mut raw, &places);
        assert_eq!(raw[2].bounds, ScreenRect::new(1446, 476, 1468, 498));
        let items = clickable(&raw, ScreenRect::new(0, 0, 3000, 2000));
        let roles: Vec<Role> = items.iter().map(|i| i.role).collect();
        assert_eq!(roles, [Role::CheckBox, Role::CheckBox]);
    }

    #[test]
    fn a_label_with_an_action_gives_way_to_its_checkbox() {
        let mut raw = [
            with_action(el(ct::GROUP, 100, 10, 160, 30)),
            el(ct::CHECK_BOX, 100, 10, 101, 11),
        ];
        grow_tiny(&mut raw, &[place(None, false), place(Some(0), true)]);
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].role, Role::CheckBox);
    }

    #[test]
    fn a_tiny_element_climbs_past_tiny_and_distant_holders() {
        let mut raw = [
            el(ct::GROUP, 0, 0, 50, 50),
            el(ct::GROUP, 200, 200, 210, 210),
            el(ct::GROUP, 1, 1, 3, 3),
            el(ct::RADIO_BUTTON, 1, 1, 2, 2),
        ];
        let places = [
            place(None, false),
            place(Some(0), false),
            place(Some(1), true),
            place(Some(2), true),
        ];
        grow_tiny(&mut raw, &places);
        assert_eq!(raw[3].bounds, ScreenRect::new(0, 0, 50, 50));
    }

    #[test]
    fn a_tiny_element_beside_another_control_keeps_its_box() {
        // Three hidden checkboxes in one row, without labels of their own.
        let mut raw = [
            el(ct::GROUP, 0, 0, 300, 20),
            el(ct::CHECK_BOX, 10, 5, 11, 6),
            el(ct::CHECK_BOX, 110, 5, 111, 6),
            el(ct::CHECK_BOX, 210, 5, 211, 6),
        ];
        let places = [
            place(None, false),
            place(Some(0), true),
            place(Some(0), true),
            place(Some(0), true),
        ];
        let before = raw;
        grow_tiny(&mut raw, &places);
        assert_eq!(raw, before);
    }

    #[test]
    fn a_tiny_element_goes_no_higher_than_the_limit() {
        let mut raw = [
            el(ct::GROUP, 0, 0, 100, 100),
            el(ct::GROUP, 0, 0, 2, 2),
            el(ct::GROUP, 0, 0, 2, 2),
            el(ct::GROUP, 0, 0, 2, 2),
            el(ct::CHECK_BOX, 0, 0, 1, 1),
        ];
        let places = [
            place(None, false),
            place(Some(0), true),
            place(Some(1), true),
            place(Some(2), true),
            place(Some(3), true),
        ];
        grow_tiny(&mut raw, &places);
        assert_eq!(raw[4].bounds, ScreenRect::new(0, 0, 1, 1));
    }

    #[test]
    fn only_tiny_clickable_elements_grow() {
        let mut raw = [
            el(ct::GROUP, 0, 0, 100, 100),
            el(ct::TEXT, 0, 0, 1, 1),
            el(ct::BUTTON, 10, 10, 30, 30),
        ];
        let places = [
            place(None, false),
            place(Some(0), true),
            place(Some(0), false),
        ];
        let before = raw;
        grow_tiny(&mut raw, &places);
        assert_eq!(raw, before);
    }
}
