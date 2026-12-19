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

/// An image this many times smaller than the element whose click it sits
/// in stands for a control of its own ([`icons`]). Reddit's collapse
/// buttons are 210–830 times smaller than their comments; icons in rows
/// that are the target themselves, such as a sidebar's, at most 35 (D-053).
pub const ICON_HOLDER_RATIO: i64 = 100;
/// An image smaller than this on either side is no icon: a spacer or a
/// tracking pixel.
pub const ICON_MIN_SIDE: i32 = 8;

/// Which elements are icons drawn for a click that the page handles on a
/// much larger element around them, by index into `raw` (D-053).
///
/// Reddit draws each comment's collapse button as an image with no action,
/// and handles the click on the whole comment, which Chrome reports as a
/// group with an action. That group's hint is at the comment's centre, and
/// the image is known (D-047), so vision may not hint it either.
///
/// An image counts when it is enabled, has no action, is at least
/// [`ICON_MIN_SIDE`] on both sides, and the smallest element holding it,
/// as large as it or larger, that is a control or clickable, is clickable
/// by an action alone, not by its kind, and at least [`ICON_HOLDER_RATIO`]
/// times its area. An image inside a button or link is that control's and
/// gets nothing, even when the control is disabled: File Explorer's
/// command bar, with nothing selected, holds disabled buttons with their
/// icons in a group with an action.
pub fn icons(raw: &[RawElement]) -> Vec<bool> {
    let mut out = vec![false; raw.len()];
    let holders: Vec<usize> = (0..raw.len())
        .filter(|&i| raw[i].kind.role().is_some() || counts(&raw[i]))
        .collect();
    for (i, e) in raw.iter().enumerate() {
        let b = e.bounds;
        if e.kind != Kind::Image
            || !e.enabled
            || e.has_action
            || b.width() < i64::from(ICON_MIN_SIDE)
            || b.height() < i64::from(ICON_MIN_SIDE)
        {
            continue;
        }
        let holder = holders
            .iter()
            .filter(|&&j| j != i && inside(&b, &raw[j].bounds))
            .min_by_key(|&&j| raw[j].bounds.area());
        out[i] = holder.is_some_and(|&j| {
            raw[j].kind.role().is_none()
                && raw[j].bounds.area() >= b.area().saturating_mul(ICON_HOLDER_RATIO)
        });
    }
    out
}

/// A text smaller than this on either side is no title: a separator, such
/// as the "›" between a page's site and its path.
pub const TITLE_MIN_SIDE: i32 = 8;

/// The box of the link at `raw[i]`'s title, if the link spans more than
/// one row and its title starts the next: its first text in the walk, at
/// least [`TITLE_MIN_SIDE`] on both sides, when that text starts at the
/// link's left edge (within [`SAME_EDGE_PX`]) and its top lies at least
/// half its height below the link's (D-058).
///
/// A Google result is one link over two rows: the site's icon, name and
/// address, and below them the title, which Chrome reports as a text of
/// its own. By the link's box, the hint sat on the icon, a row above the
/// title. A link on one row, its text in it, keeps its box. So does a
/// card whose first text is further in, such as a Reddit post's time
/// beside its community's link: that is no title.
///
/// What is inside the link is what follows it in the walk while it lies
/// inside the link's box: a walk is in document order, each element before
/// those inside it.
fn title(raw: &[RawElement], i: usize) -> Option<ScreenRect> {
    let link = raw[i].bounds;
    let text = raw[i + 1..]
        .iter()
        .take_while(|e| inside(&e.bounds, &link))
        .find(|e| {
            e.kind == Kind::Text
                && e.bounds.width() >= i64::from(TITLE_MIN_SIDE)
                && e.bounds.height() >= i64::from(TITLE_MIN_SIDE)
        })?
        .bounds;
    let below = i64::from(text.top) - i64::from(link.top);
    let at_left = text.left - link.left <= SAME_EDGE_PX;
    (at_left && 2 * below >= text.height()).then_some(text)
}

/// The clickable elements of one window walk, in walk order: an
/// interactive kind or an action of its own, enabled, with an area inside
/// `window`.
/// - An icon for a click handled on a much larger element around it gets a
///   hint too, as [`Role::Other`] without an action of its own ([`icons`],
///   D-053).
/// - Elements in the same place (each edge within [`SAME_EDGE_PX`]) get one
///   hint: a container exactly covering its only clickable child is one
///   target. A specific role wins over [`Role::Other`]; otherwise the
///   first, outermost one stays.
/// - An element inside a list item, tree item or tab, without an action of
///   its own, gets none: the item's hint is for it. One with an action of
///   its own, such as a tab's close button, keeps its hint (D-040).
/// - Then a link over two rows whose second starts with its title is that
///   title: its hint and its click go there ([`title`], D-058). It moves
///   after the two rules above, so it never adds or drops a hint.
pub fn clickable(raw: &[RawElement], window: ScreenRect) -> Vec<Item> {
    let icons = icons(raw);
    let mut titles = Vec::new();
    let items: Vec<Item> = raw
        .iter()
        .zip(&icons)
        .enumerate()
        .filter(|(_, (e, _))| e.enabled)
        .filter_map(|(i, (e, &icon))| {
            let role = match e.kind.role() {
                Some(role) => role,
                None if e.has_action || icon => Role::Other,
                None => return None,
            };
            let bounds = e.bounds.intersect(&window)?;
            titles.push(match role {
                Role::Link => title(raw, i).and_then(|t| t.intersect(&window)),
                _ => None,
            });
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
    items
        .into_iter()
        .zip(titles)
        .zip(dropped)
        .filter(|&(_, gone)| !gone)
        .map(|((item, title), _)| Item {
            bounds: title.unwrap_or(item.bounds),
            ..item
        })
        .collect()
}

/// An element whose own frame is smaller than this on both sides stands
/// in for a control drawn elsewhere. Web pages hide a checkbox's input
/// and draw their own; Chrome gives the hidden one a 1×1 frame at the
/// drawn box's corner, and a click there misses it (M3 step 6). In points
/// on the Mac, and in pixels at 100% on Windows ([`is_tiny`]).
pub const TINY: i32 = 4;
/// How many elements up a tiny element's box may come from.
pub const TINY_CLIMB: usize = 3;

/// Where a walked element sits, beside its [`RawElement`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// The nearest element above it with an area, by index. On Windows
    /// that can be one the walk leaves out, as no control element.
    pub parent: Option<usize>,
    /// Its own frame, before clipping, is tiny ([`is_tiny`]).
    pub tiny: bool,
    /// It cuts off what is inside it: a page, or something that scrolls or
    /// hides what doesn't fit.
    pub cuts: bool,
}

/// Whether an element's own frame is under [`TINY`] on both sides, at
/// `scale` units of the frame to one at 100%: the display's scale on
/// Windows, whose frames are in pixels, and 1 on the Mac. At 250% a hidden
/// 1×1 input is up to 4 pixels a side. One without an area isn't tiny: it
/// isn't drawn at all.
pub fn is_tiny(frame: &ScreenRect, scale: f64) -> bool {
    let limit = f64::from(TINY) * scale;
    !frame.is_empty() && (frame.width() as f64) < limit && (frame.height() as f64) < limit
}

fn counts(e: &RawElement) -> bool {
    e.enabled && (e.kind.role().is_some() || e.has_action)
}

/// A control of its own that a tiny element mustn't take the place of:
/// one with a role and an area, disabled or not, but not a group that only
/// has an action, such as a label.
fn rivals(e: &RawElement) -> bool {
    !e.bounds.is_empty() && e.kind.role().is_some_and(|r| r != Role::Other)
}

/// Whether the element at `i` is somewhere inside the one at `holder`. An
/// element's parent comes before it.
fn is_below(places: &[Place], i: usize, holder: usize) -> bool {
    let mut up = places.get(i).and_then(|p| p.parent);
    while let Some(above) = up.filter(|&above| above > holder) {
        up = places.get(above).and_then(|p| p.parent);
    }
    up == Some(holder)
}

/// Whether `other` is about as small as `tiny`: at most twice its longer side
/// on each side. Of inputs hidden the same way, rounding can leave some under
/// the limit for tiny and others over it.
fn as_small(other: &ScreenRect, tiny: &ScreenRect) -> bool {
    let most = 2 * tiny.width().max(tiny.height());
    other.width() <= most && other.height() <= most
}

/// `r` holds the centre of `tiny`, give or take [`SAME_EDGE_PX`] or the
/// tiny one's own size: a page's hidden input can sit just outside what
/// holds it, by as much as it is large.
fn holds(r: &ScreenRect, tiny: &ScreenRect) -> bool {
    let size = i32::try_from(tiny.width().max(tiny.height())).unwrap_or(i32::MAX);
    let e = SAME_EDGE_PX.max(size);
    let (x, y) = tiny.center();
    ScreenRect::new(
        r.left.saturating_sub(e),
        r.top.saturating_sub(e),
        r.right.saturating_add(e),
        r.bottom.saturating_add(e),
    )
    .contains(x, y)
}

/// Whether the box of the element at `i` is no control's, going by what
/// scrolls: the element cuts off what is inside it, or its box runs past
/// one above it that does. Then others inside it may be out of sight, and
/// so missing from `raw`, and its centre may be off the page.
fn is_cut(raw: &[RawElement], places: &[Place], i: usize) -> bool {
    let mut at = Some(i);
    while let Some((e, place)) = at.and_then(|at| raw.get(at).zip(places.get(at))) {
        if place.cuts && (at == Some(i) || !inside(&raw[i].bounds, &e.bounds)) {
            return true;
        }
        at = place.parent;
    }
    false
}

/// Gives each tiny clickable element the box of the nearest element above
/// it, at most [`TINY_CLIMB`] up, that isn't tiny itself and holds the
/// tiny one's centre. The hint and the click then go to what the page
/// drew: a page that hides a checkbox's input usually draws the box in the
/// label beside it, and the box holding both is the one to click (M3 step
/// 6). A tiny element without such a box keeps its own, and so does one
/// - whose box isn't its alone: another control ([`rivals`]) has its centre
///   there, or is inside the same element and as small ([`as_small`]).
///   Each in a list of hidden inputs can sit just outside the box they
///   share. Elements on the way up and those holding the box don't count
///   as others.
/// - whose box is cut off, or cuts off others ([`is_cut`]).
/// - whose box would be a quarter of `window` or more: that is mostly a
///   page's or a canvas's, not a control's.
/// - that is a text field, a text or a document: those are known at any
///   size ([`crate::known`]). An app drawn on a canvas catches its keys in
///   a hidden text field, and grown to the canvas it would keep vision off
///   all of it.
///
/// `places` matches `raw`, index for index.
pub fn grow_tiny(raw: &mut [RawElement], places: &[Place], window: ScreenRect) {
    let quarter = window.area() / 4;
    let mut grown = Vec::new();
    for (i, (e, place)) in raw.iter().zip(places).enumerate() {
        if !place.tiny || !counts(e) || matches!(e.kind, Kind::Edit | Kind::Text | Kind::Document) {
            continue;
        }
        let mut chain = vec![i];
        let mut up = place.parent;
        for _ in 0..TINY_CLIMB {
            let Some(a) = up.filter(|&a| a < raw.len()) else {
                break;
            };
            chain.push(a);
            up = places.get(a).and_then(|p| p.parent);
            let held = raw[a].bounds;
            if places.get(a).is_some_and(|p| p.tiny) || !holds(&held, &e.bounds) {
                continue;
            }
            let rival = raw.iter().enumerate().any(|(j, o)| {
                let (x, y) = o.bounds.center();
                let small = places.get(j).is_some_and(|p| p.tiny) || as_small(&o.bounds, &e.bounds);
                rivals(o)
                    && !chain.contains(&j)
                    && !inside(&held, &o.bounds)
                    && (held.contains(x, y) || (small && is_below(places, j, a)))
            });
            if !rival && held.area() < quarter && !is_cut(raw, places, a) {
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

    /// A Google result as UI Automation walked it in Chrome on 2026-12-08,
    /// in logical px: the link over its site's row and its title, the
    /// title's text, a separator, a link in the site's row, and the "About
    /// this result" button beside it (D-058).
    fn google_result(title_bottom: i32) -> [RawElement; 6] {
        [
            with_action(el(ct::HYPERLINK, 280, 343, 835, title_bottom)),
            el(ct::TEXT, 280, 381, 835, title_bottom),
            el(ct::TEXT, 515, 365, 520, 380),
            with_action(el(ct::HYPERLINK, 523, 363, 632, 381)),
            with_action(el(ct::GROUP, 639, 361, 674, 381)),
            with_action(el(ct::BUTTON, 639, 361, 674, 381)),
        ]
    }

    #[test]
    fn a_link_over_two_rows_gets_its_hint_on_its_title() {
        let items = clickable(&google_result(414), WINDOW);
        let boxes: Vec<ScreenRect> = items.iter().map(|i| i.bounds).collect();
        assert_eq!(
            boxes,
            vec![
                ScreenRect::new(280, 381, 835, 414),
                ScreenRect::new(523, 363, 632, 381),
                ScreenRect::new(639, 361, 674, 381),
            ]
        );
        assert_eq!(items[2].role, Role::Button);
        // A title over two lines is still below the site's row.
        let items = clickable(&google_result(447), WINDOW);
        assert_eq!(items[0].bounds, ScreenRect::new(280, 381, 835, 447));
    }

    #[test]
    fn a_link_moves_to_its_title_without_adding_a_hint() {
        // A group with an action exactly around the link is the same
        // target, as before: one hint, at the title.
        let mut raw = vec![with_action(el(ct::GROUP, 280, 343, 835, 414))];
        raw.extend(google_result(414));
        let items = clickable(&raw, WINDOW);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].role, Role::Link);
        assert_eq!(items[0].bounds, ScreenRect::new(280, 381, 835, 414));
        // A title cut by the window's edge is cut with it.
        let window = ScreenRect::new(0, 0, 600, 800);
        let items = clickable(&google_result(414), window);
        assert_eq!(items[0].bounds, ScreenRect::new(280, 381, 600, 414));
    }

    #[test]
    fn a_link_on_one_row_keeps_its_box() {
        // Its text inside it, a few px in.
        let raw = [
            el(ct::HYPERLINK, 10, 10, 110, 34),
            el(ct::TEXT, 14, 14, 106, 30),
        ];
        assert_eq!(
            clickable(&raw, WINDOW)[0].bounds,
            ScreenRect::new(10, 10, 110, 34)
        );
    }

    #[test]
    fn a_links_title_is_its_first_text_of_some_size_inside_it() {
        // A separator first, then the title.
        let raw = [
            el(ct::HYPERLINK, 0, 0, 200, 60),
            el(ct::TEXT, 100, 5, 105, 20),
            el(ct::TEXT, 0, 30, 200, 60),
        ];
        assert_eq!(
            clickable(&raw, WINDOW)[0].bounds,
            ScreenRect::new(0, 30, 200, 60)
        );
        // A text after something outside the link isn't the link's.
        let raw = [
            el(ct::HYPERLINK, 0, 0, 200, 60),
            el(ct::BUTTON, 300, 0, 320, 20),
            el(ct::TEXT, 0, 30, 200, 60),
        ];
        assert_eq!(
            clickable(&raw, WINDOW)[0].bounds,
            ScreenRect::new(0, 0, 200, 60)
        );
        // A Reddit post in the corpus: the card's link, its community's
        // link, then the post's time beside it, further in. No title.
        let raw = [
            with_action(el(ct::HYPERLINK, 20, 100, 920, 454)),
            with_action(el(ct::GROUP, 44, 100, 223, 110)),
            with_action(el(ct::HYPERLINK, 44, 100, 223, 148)),
            el(ct::TEXT, 241, 112, 346, 136),
            el(ct::TEXT, 44, 154, 894, 202),
        ];
        assert_eq!(
            clickable(&raw, WINDOW)[0].bounds,
            ScreenRect::new(20, 100, 920, 454)
        );
        // Only a link is its title: a button keeps its box.
        let raw = [el(ct::BUTTON, 0, 0, 200, 60), el(ct::TEXT, 0, 30, 200, 60)];
        assert_eq!(
            clickable(&raw, WINDOW)[0].bounds,
            ScreenRect::new(0, 0, 200, 60)
        );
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

    const PAGE: ScreenRect = ScreenRect::new(0, 0, 2560, 1528);

    #[test]
    fn reddits_collapse_button_gets_a_hint() {
        // Chrome on Windows, 150%, from a `collect` on 2026-12-05: the
        // comment tree and a comment, each a group with an action and a
        // plain group in the same place, and the comment's collapse button,
        // an image with no action at the comment's left edge.
        let raw = [
            with_action(el(ct::GROUP, 669, 629, 1767, 22188)),
            el(ct::GROUP, 669, 629, 1767, 22188),
            with_action(el(ct::GROUP, 669, 653, 1767, 942)),
            el(ct::GROUP, 669, 653, 1767, 942),
            el(ct::IMAGE, 681, 758, 705, 789),
            with_action(el(ct::BUTTON, 727, 754, 817, 793)),
        ];
        assert_eq!(icons(&raw), [false, false, false, false, true, false]);
        let items = clickable(&raw, PAGE);
        let icon = items
            .iter()
            .find(|i| i.bounds == ScreenRect::new(681, 758, 705, 789));
        assert_eq!(
            icon,
            Some(&Item {
                bounds: ScreenRect::new(681, 758, 705, 789),
                role: Role::Other,
                own_action: false,
            })
        );
        assert_eq!(items.len(), 4);
    }

    #[test]
    fn an_icon_in_a_row_that_is_the_target_gets_no_hint() {
        // Reddit's sidebar: a 30×30 icon in its 332×60 row, 22 times its
        // area.
        let raw = [
            with_action(el(ct::GROUP, 40, 280, 372, 340)),
            el(ct::IMAGE, 52, 295, 82, 325),
        ];
        assert_eq!(icons(&raw), [false, false]);
        assert_eq!(clickable(&raw, PAGE).len(), 1);
    }

    #[test]
    fn an_image_inside_a_control_is_that_controls() {
        // A vote button with its arrow, inside a comment with an action;
        // and an image inside a link of its own size.
        let raw = [
            with_action(el(ct::GROUP, 669, 653, 1767, 942)),
            with_action(el(ct::BUTTON, 727, 754, 830, 803)),
            el(ct::IMAGE, 740, 766, 765, 791),
            el(ct::HYPERLINK, 1000, 760, 1030, 790),
            el(ct::IMAGE, 1000, 760, 1030, 790),
        ];
        assert_eq!(icons(&raw), [false; 5]);
        // File Explorer's command bar with nothing selected: Cut's icon in
        // its disabled button, in a tool bar with an action (as a group
        // here: both are of no interactive kind).
        let raw = [
            with_action(el(ct::GROUP, 0, 81, 615, 127)),
            RawElement {
                enabled: false,
                ..el(ct::BUTTON, 94, 81, 134, 127)
            },
            el(ct::IMAGE, 106, 97, 122, 113),
        ];
        assert_eq!(icons(&raw), [false; 3]);
        // A list item holding it: an item, not a group with an action.
        let raw = [
            with_action(el(ct::LIST_ITEM, 0, 0, 1000, 300)),
            el(ct::IMAGE, 10, 10, 34, 34),
        ];
        assert_eq!(icons(&raw), [false, false]);
    }

    #[test]
    fn spacers_and_images_with_actions_are_no_icons() {
        let raw = [
            with_action(el(ct::GROUP, 0, 0, 1000, 300)),
            // A tracking pixel and a thin rule.
            el(ct::IMAGE, 10, 10, 11, 11),
            el(ct::IMAGE, 10, 20, 400, 27),
            // Already clickable by its own action: one hint, as before.
            with_action(el(ct::IMAGE, 10, 40, 34, 64)),
            // Disabled.
            RawElement {
                enabled: false,
                ..el(ct::IMAGE, 10, 80, 34, 104)
            },
        ];
        assert_eq!(icons(&raw), [false; 5]);
        assert_eq!(clickable(&raw, PAGE).len(), 2);
    }

    #[test]
    fn an_icon_inside_an_item_gives_way_to_the_item() {
        // It has no action of its own, so D-040 drops it as the item's part.
        let raw = [
            with_action(el(ct::LIST_ITEM, 0, 0, 1000, 400)),
            with_action(el(ct::GROUP, 0, 0, 1000, 300)),
            el(ct::IMAGE, 10, 10, 34, 34),
        ];
        assert_eq!(icons(&raw), [false, false, true]);
        let roles: Vec<Role> = clickable(&raw, PAGE).iter().map(|i| i.role).collect();
        assert_eq!(roles, [Role::ListItem, Role::Other]);
    }

    fn place(parent: Option<usize>, tiny: bool) -> Place {
        Place {
            parent,
            tiny,
            cuts: false,
        }
    }

    fn cutting(parent: Option<usize>) -> Place {
        Place {
            cuts: true,
            ..place(parent, false)
        }
    }

    #[test]
    fn only_a_small_frame_with_an_area_is_tiny() {
        assert!(is_tiny(&ScreenRect::new(40, 185, 41, 187), 1.0));
        assert!(is_tiny(&ScreenRect::new(0, 0, 3, 3), 1.0));
        assert!(!is_tiny(&ScreenRect::new(0, 0, 4, 3), 1.0));
        assert!(!is_tiny(&ScreenRect::new(0, 0, 3, 4), 1.0));
        assert!(!is_tiny(&ScreenRect::new(5, 5, 5, 5), 1.0));
    }

    #[test]
    fn what_is_tiny_grows_with_the_displays_scale() {
        // Chrome's hidden inputs at 250% and 400%.
        assert!(is_tiny(&ScreenRect::new(0, 0, 3, 4), 2.5));
        assert!(is_tiny(&ScreenRect::new(0, 0, 4, 5), 4.0));
        assert!(!is_tiny(&ScreenRect::new(0, 0, 10, 10), 2.5));
        assert!(!is_tiny(&ScreenRect::new(0, 0, 6, 6), 1.5));
        assert!(!is_tiny(&ScreenRect::new(5, 5, 5, 5), 2.5));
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
        grow_tiny(&mut raw, &places, WINDOW);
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
        grow_tiny(&mut raw, &places, WINDOW);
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
        grow_tiny(
            &mut raw,
            &[place(None, false), place(Some(0), true)],
            WINDOW,
        );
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
        grow_tiny(&mut raw, &places, WINDOW);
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
        grow_tiny(&mut raw, &places, WINDOW);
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
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw[4].bounds, ScreenRect::new(0, 0, 1, 1));
    }

    #[test]
    fn a_hidden_text_field_leaves_the_canvas_around_it_to_vision() {
        for kind in [ct::EDIT, ct::TEXT, ct::DOCUMENT] {
            // Under a quarter of the window, so its size doesn't stop it.
            let mut raw = [
                el(ct::GROUP, 100, 100, 500, 500),
                with_action(el(kind, 100, 100, 101, 101)),
            ];
            let places = [place(None, false), place(Some(0), true)];
            grow_tiny(&mut raw, &places, WINDOW);
            assert_eq!(
                crate::known::known(&raw, WINDOW),
                [ScreenRect::new(100, 100, 101, 101)],
                "{kind}"
            );
        }
    }

    /// Hidden inputs directly in one box, each followed by its label, which
    /// is no control. The input sits a pixel up and left of the label.
    fn inputs_in_one_box(labels: &[ScreenRect]) -> (Vec<RawElement>, Vec<Place>) {
        let mut raw = vec![el(ct::GROUP, 41, 186, 341, 286)];
        let mut places = vec![place(None, false)];
        for l in labels {
            raw.push(el(
                ct::RADIO_BUTTON,
                l.left - 1,
                l.top - 1,
                l.left,
                l.top + 1,
            ));
            places.push(place(Some(0), true));
            raw.push(el(ct::GROUP, l.left, l.top, l.right, l.bottom));
            places.push(place(Some(0), false));
        }
        (raw, places)
    }

    #[test]
    fn hidden_inputs_at_the_edge_of_the_box_they_share_keep_their_own() {
        // A list, and two side by side, of which the first is outside the
        // box and the second in it. None has padding around it.
        let list = [186, 211, 236, 261].map(|top| ScreenRect::new(41, top, 341, top + 25));
        let pair = [
            ScreenRect::new(41, 186, 241, 286),
            ScreenRect::new(241, 186, 341, 286),
        ];
        for labels in [&list[..], &pair[..]] {
            let (mut raw, places) = inputs_in_one_box(labels);
            let before = raw.clone();
            grow_tiny(&mut raw, &places, WINDOW);
            assert_eq!(raw, before);
        }
    }

    #[test]
    fn inputs_in_wrappers_of_their_own_size_share_the_box_too() {
        let (mut raw, mut places) =
            inputs_in_one_box(&[186, 236].map(|top| ScreenRect::new(41, top, 341, top + 50)));
        // Each input in a tiny wrapper, between it and the box.
        for input in [1, 3] {
            let wrapper = RawElement {
                kind: Kind::Other,
                ..raw[input]
            };
            let at = raw.len();
            raw.push(wrapper);
            places.push(place(Some(0), true));
            raw.push(raw[input]);
            places.push(place(Some(at), true));
            raw[input] = wrapper;
        }
        let before = raw.clone();
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
    }

    #[test]
    fn an_input_just_over_the_limit_shares_the_box_too() {
        // A list on a page zoomed to 300%: rounding makes the first input
        // 3×3 and the second 3×4, both left of the box.
        let mut raw = [
            el(ct::GROUP, 120, 300, 420, 434),
            el(ct::CHECK_BOX, 117, 297, 120, 300),
            el(ct::CHECK_BOX, 117, 364, 120, 368),
        ];
        let tiny = |i: usize| is_tiny(&raw[i].bounds, 1.0);
        assert!(tiny(1) && !tiny(2));
        let places = [
            place(None, false),
            place(Some(0), tiny(1)),
            place(Some(0), tiny(2)),
        ];
        let before = raw;
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
    }

    #[test]
    fn links_that_hang_out_of_the_box_do_not_share_it() {
        // An open menu: a hidden checkbox, its label, and links placed
        // below the box that holds all of them.
        let mut raw = [
            el(ct::GROUP, 100, 10, 140, 50),
            el(ct::CHECK_BOX, 99, 9, 100, 10),
            el(ct::HYPERLINK, 100, 60, 300, 90),
        ];
        let places = [
            place(None, false),
            place(Some(0), true),
            place(Some(0), false),
        ];
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw[1].bounds, raw[0].bounds);
    }

    #[test]
    fn a_box_that_is_scrolled_partly_away_is_nobodys() {
        // The last of a list's inputs, the others being off the page and
        // so not here. The page starts at 100, the list above it.
        let list = |top, bottom| {
            [
                el(ct::DOCUMENT, 0, 100, 1000, 800),
                el(ct::GROUP, 41, top, 341, bottom),
                el(ct::GROUP, 41, 105, 341, 130),
                el(ct::CHECK_BOX, 40, 104, 41, 105),
            ]
        };
        let places = [
            cutting(None),
            place(Some(0), false),
            place(Some(1), false),
            place(Some(1), true),
        ];
        let mut raw = list(-70, 130);
        let before = raw;
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
        // The same box on the page.
        let mut raw = list(104, 130);
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw[3].bounds, raw[1].bounds);
        // A panel that scrolls holds the input itself.
        let scrolls = [places[0], cutting(Some(0)), places[2], places[3]];
        let mut raw = list(104, 130);
        let before = raw;
        grow_tiny(&mut raw, &scrolls, WINDOW);
        assert_eq!(raw, before);
    }

    #[test]
    fn an_input_may_sit_its_own_size_outside_its_box() {
        // At 500%, where a page's pixel is five.
        let mut raw = [
            el(ct::GROUP, 100, 100, 210, 210),
            el(ct::CHECK_BOX, 95, 95, 100, 100),
        ];
        let places = [place(None, false), place(Some(0), true)];
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw[1].bounds, raw[0].bounds);
        // But no further.
        raw[1].bounds = ScreenRect::new(92, 95, 97, 100);
        let before = raw;
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
    }

    #[test]
    fn a_disabled_input_still_shares_the_box() {
        let labels = [186, 236].map(|top| ScreenRect::new(61, top, 341, top + 50));
        let (mut raw, places) = inputs_in_one_box(&labels);
        raw[1].enabled = false;
        let before = raw.clone();
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
    }

    #[test]
    fn rows_that_touch_do_not_stop_each_other() {
        // Each input in a box of its own, the second's input a pixel up and
        // left of its box, so beside the first box's last row.
        let mut raw = [
            el(ct::GROUP, 0, 0, 1000, 800),
            el(ct::GROUP, 41, 186, 63, 209),
            el(ct::CHECK_BOX, 40, 185, 41, 187),
            el(ct::GROUP, 41, 209, 63, 232),
            el(ct::CHECK_BOX, 40, 208, 41, 210),
        ];
        let places = [
            place(None, false),
            place(Some(0), false),
            place(Some(1), true),
            place(Some(0), false),
            place(Some(3), true),
        ];
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw[2].bounds, raw[1].bounds);
        assert_eq!(raw[4].bounds, raw[3].bounds);
    }

    #[test]
    fn a_hidden_link_in_a_page_sized_box_leaves_the_page_to_vision() {
        // A page drawn on a canvas, with a hidden link to skip to it.
        let mut raw = [
            el(ct::DOCUMENT, 0, 50, 1000, 800),
            el(ct::GROUP, 0, 50, 1000, 800),
            el(ct::HYPERLINK, 0, 50, 1, 51),
        ];
        let places = [
            place(None, false),
            place(Some(0), false),
            place(Some(1), true),
        ];
        let before = raw;
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
        assert_eq!(
            crate::known::known(&raw, WINDOW),
            [ScreenRect::new(0, 50, 1, 51)]
        );
        // A quarter of the window is too much, and a pixel row less isn't.
        for (height, grows) in [(400, false), (399, true)] {
            let holder = ScreenRect::new(0, 0, 500, height);
            let mut raw = [
                el(ct::GROUP, 0, 0, 500, height),
                el(ct::CHECK_BOX, 0, 0, 1, 1),
            ];
            let places = [place(None, false), place(Some(0), true)];
            grow_tiny(&mut raw, &places, WINDOW);
            assert_eq!(raw[1].bounds == holder, grows, "{height}");
        }
    }

    #[test]
    fn a_control_without_an_area_is_no_rival() {
        let mut raw = [
            el(ct::GROUP, 41, 186, 63, 209),
            el(ct::CHECK_BOX, 40, 185, 41, 187),
            el(ct::HYPERLINK, 50, 190, 50, 190),
        ];
        let places = [
            place(None, false),
            place(Some(0), true),
            place(Some(0), false),
        ];
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw[1].bounds, ScreenRect::new(41, 186, 63, 209));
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
        grow_tiny(&mut raw, &places, WINDOW);
        assert_eq!(raw, before);
    }
}
