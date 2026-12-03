// SPDX-License-Identifier: GPL-3.0-or-later
//! The Mac's roles, as the platform-free [`Kind`]s that "clickable" and
//! the known rule (D-027) decide from, and what the walk does with each.
//!
//! The interactive roles are Spike H's (`spikes/mac-ax-walk/src/walk.rs`).
//! An element of another role is clickable if it has one of
//! [`CLICK_ACTIONS`], as an element with a pattern is on Windows (M3 plan,
//! open question 4).

use hootkey_core::Role;

use crate::clickable::Kind;

/// Actions that make an element of any role clickable. Not `AXShowMenu`
/// and `AXScrollToVisible`: Chromium gives them to everything.
pub const CLICK_ACTIONS: [&str; 4] = ["AXConfirm", "AXOpen", "AXPick", "AXPress"];

/// The kind of an element of `role`, with its `subrole` where that tells
/// more: a tab is a radio button whose subrole is `AXTabButton`, and an
/// outline's row is `AXOutlineRow`.
pub fn kind(role: &str, subrole: Option<&str>) -> Kind {
    let interactive = match role {
        "AXButton"
        | "AXColorWell"
        | "AXDisclosureTriangle"
        | "AXDockItem"
        | "AXIncrementor"
        | "AXMenuButton" => Role::Button,
        "AXCell" => Role::ListItem,
        "AXRow" if subrole == Some("AXOutlineRow") => Role::TreeItem,
        "AXRow" => Role::ListItem,
        "AXCheckBox" | "AXSwitch" => Role::CheckBox,
        "AXComboBox" | "AXPopUpButton" => Role::ComboBox,
        "AXLink" => Role::Link,
        "AXMenuBarItem" | "AXMenuItem" => Role::MenuItem,
        "AXRadioButton" if subrole == Some("AXTabButton") => Role::Tab,
        "AXRadioButton" => Role::RadioButton,
        "AXSlider" => Role::Other,
        "AXTextArea" | "AXTextField" => return Kind::Edit,
        "AXStaticText" => return Kind::Text,
        "AXImage" => return Kind::Image,
        "AXWebArea" => return Kind::Document,
        _ => return Kind::Other,
    };
    Kind::Interactive(interactive)
}

/// Roles whose children the walk doesn't ask for: what is inside them is
/// part of them, or a menu that isn't open.
pub fn is_leaf(role: &str) -> bool {
    matches!(
        role,
        "AXBusyIndicator"
            | "AXColorWell"
            | "AXComboBox"
            | "AXDockItem"
            | "AXImage"
            | "AXIncrementor"
            | "AXLevelIndicator"
            | "AXMenuBarItem"
            | "AXMenuButton"
            | "AXMenuItem"
            | "AXPopUpButton"
            | "AXProgressIndicator"
            | "AXRelevanceIndicator"
            | "AXScrollBar"
            | "AXSlider"
            | "AXSplitter"
            | "AXStaticText"
            | "AXTextArea"
            | "AXTextField"
            | "AXValueIndicator"
    )
}

/// Roles that cut off what is outside them: what is scrolled away isn't
/// walked.
pub fn clips(role: &str) -> bool {
    matches!(role, "AXScrollArea" | "AXWebArea" | "AXWindow")
}

/// Roles whose actions are never asked for: text, and what holds, scrolls
/// or frames other elements. Asking costs a message per element.
pub fn never_acts(role: &str) -> bool {
    matches!(
        role,
        "AXApplication"
            | "AXColumn"
            | "AXList"
            | "AXMenu"
            | "AXMenuBar"
            | "AXOutline"
            | "AXScrollArea"
            | "AXScrollBar"
            | "AXSplitGroup"
            | "AXSplitter"
            | "AXStaticText"
            | "AXTabGroup"
            | "AXTable"
            | "AXToolbar"
            | "AXValueIndicator"
            | "AXWebArea"
            | "AXWindow"
    )
}

/// Items whose parts without an action of their own get no hint of their
/// own (D-040): the item's hint is for them.
pub fn holds_parts(kind: Kind) -> bool {
    matches!(
        kind.role(),
        Some(Role::ListItem | Role::TreeItem | Role::Tab)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spike_h_interactive_roles_are_interactive() {
        let roles = [
            "AXButton",
            "AXCell",
            "AXCheckBox",
            "AXColorWell",
            "AXComboBox",
            "AXDisclosureTriangle",
            "AXDockItem",
            "AXIncrementor",
            "AXLink",
            "AXMenuBarItem",
            "AXMenuButton",
            "AXMenuItem",
            "AXPopUpButton",
            "AXRadioButton",
            "AXRow",
            "AXSlider",
            "AXSwitch",
            "AXTextArea",
            "AXTextField",
        ];
        for role in roles {
            assert!(kind(role, None).role().is_some(), "{role}");
        }
        assert_eq!(kind("AXGroup", None).role(), None);
    }

    #[test]
    fn subroles_make_tabs_and_tree_items() {
        assert_eq!(
            kind("AXRadioButton", Some("AXTabButton")),
            Kind::Interactive(Role::Tab)
        );
        assert_eq!(
            kind("AXRow", Some("AXOutlineRow")),
            Kind::Interactive(Role::TreeItem)
        );
        assert_eq!(
            kind("AXRow", Some("AXTableRow")),
            Kind::Interactive(Role::ListItem)
        );
    }

    #[test]
    fn text_fields_are_edits_and_web_areas_documents() {
        assert_eq!(kind("AXTextField", Some("AXSearchField")), Kind::Edit);
        assert_eq!(kind("AXTextArea", None), Kind::Edit);
        assert_eq!(kind("AXStaticText", None), Kind::Text);
        assert_eq!(kind("AXWebArea", None), Kind::Document);
        assert_eq!(kind("AXImage", None), Kind::Image);
    }

    #[test]
    fn rows_cells_and_tabs_hold_parts() {
        assert!(holds_parts(kind("AXRow", None)));
        assert!(holds_parts(kind("AXCell", None)));
        assert!(holds_parts(kind("AXRadioButton", Some("AXTabButton"))));
        assert!(!holds_parts(kind("AXButton", None)));
    }

    #[test]
    fn closed_menus_are_never_walked_into() {
        for role in [
            "AXPopUpButton",
            "AXMenuButton",
            "AXMenuItem",
            "AXMenuBarItem",
        ] {
            assert!(is_leaf(role), "{role}");
        }
        assert!(!is_leaf("AXGroup"));
    }
}
