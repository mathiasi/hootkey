// SPDX-License-Identifier: GPL-3.0-or-later
//! The per-window query: one `BuildUpdatedCache` over the window's subtree
//! for the elements that are not off-screen, caching only what deciding
//! "clickable" needs, and no live element references (element mode "none").
//! A walk is the control elements among them, as from the flat
//! `FindAllBuildCache` of the M1 plan and Spike C. The tree also says what
//! holds each one, which a tiny target needs ([`clickable::grow_tiny`]),
//! and Chromium answers it in under two thirds of the time
//! (docs/plans/M3.md, step 6).

#![allow(
    unsafe_code,
    reason = "COM, and the UI Automation client with its timeouts"
)]

use std::marker::PhantomData;
use std::time::Duration;

use uiautomation::core::{UIAutomation, UICacheRequest, UIElement};
use uiautomation::types::{ElementMode, Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, UIA_E_TIMEOUT,
};
use windows::core::Interface;

use super::desk;
use crate::clickable::{self, Kind, Place, RawElement, control_type};
use crate::geom::ScreenRect;

const PATTERNS: [UIProperty; 4] = [
    UIProperty::IsInvokePatternAvailable,
    UIProperty::IsTogglePatternAvailable,
    UIProperty::IsSelectionItemPatternAvailable,
    UIProperty::IsExpandCollapsePatternAvailable,
];

#[derive(Debug)]
pub enum WalkError {
    /// UIA's transaction or connection timeout: the app is slow or hung.
    Timeout,
    Failed(String),
}

/// COM on this thread, as MTA, until dropped: after everything that uses it.
#[derive(Debug)]
pub struct Com {
    /// It belongs to the thread that made it.
    _not_send: PhantomData<*const ()>,
}

impl Com {
    pub fn start() -> Result<Self, String> {
        // SAFETY: joining the MTA on this thread, left again in `drop`.
        let joined = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if joined.is_err() {
            return Err(format!("CoInitializeEx: {joined:?}"));
        }
        Ok(Self {
            _not_send: PhantomData,
        })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: balances the CoInitializeEx that made this value, on the
        // same thread.
        unsafe { CoUninitialize() };
    }
}

/// The client. `UIAutomation::new()` creates the original `CUIAutomation`,
/// which has no `IUIAutomation2` and so no timeouts; `CUIAutomation8` has.
fn client(connection: Duration, transaction: Duration) -> windows::core::Result<IUIAutomation> {
    // SAFETY: creating an in-process object; without COM it just fails.
    let client: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }?;
    let timeouts: IUIAutomation2 = client.cast()?;
    // SAFETY: a setter on a live client.
    unsafe { timeouts.SetConnectionTimeout(ms(connection)) }?;
    // SAFETY: as above.
    unsafe { timeouts.SetTransactionTimeout(ms(transaction)) }?;
    Ok(client)
}

pub struct Query {
    ua: UIAutomation,
    cache: UICacheRequest,
}

fn ms(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl Query {
    /// COM must be initialised on this thread (MTA). The timeouts bound how
    /// long one hung app can stall a walk; UIA's default is 20 s.
    pub fn new(connection: Duration, transaction: Duration) -> Result<Self, String> {
        let ua = UIAutomation::from(client(connection, transaction).map_err(s)?);
        let cache = ua.create_cache_request().map_err(s)?;
        for p in [
            UIProperty::BoundingRectangle,
            UIProperty::ControlType,
            UIProperty::IsEnabled,
            UIProperty::IsControlElement,
            UIProperty::IsOffscreen,
            UIProperty::IsScrollPatternAvailable,
        ]
        .into_iter()
        .chain(PATTERNS)
        {
            cache.add_property(p).map_err(s)?;
        }
        cache.set_element_mode(ElementMode::None).map_err(s)?;
        cache.set_tree_scope(TreeScope::Subtree).map_err(s)?;
        // Not only control elements: the box around a page's hidden
        // checkbox isn't one in Chrome.
        let onscreen = ua
            .create_property_condition(UIProperty::IsOffscreen, Variant::from(false), None)
            .map_err(s)?;
        cache.set_tree_filter(onscreen).map_err(s)?;
        Ok(Self { ua, cache })
    }

    /// Every on-screen control element of the window, as plain data, in
    /// tree order: each before those inside it. A tiny clickable one has
    /// the box around it instead, where it can ([`clickable::grow_tiny`]).
    /// `window` is its frame, as `known` gets it.
    pub fn walk(&self, hwnd: HWND, window: ScreenRect) -> Result<Vec<RawElement>, WalkError> {
        Ok(self
            .walk_typed(hwnd, window)?
            .into_iter()
            .map(|(e, _)| e)
            .collect())
    }

    /// The same, each with its control type ID, for tools that record it.
    pub fn walk_typed(
        &self,
        hwnd: HWND,
        window: ScreenRect,
    ) -> Result<Vec<(RawElement, i32)>, WalkError> {
        let fail = |e: uiautomation::Error| {
            if e.code() == UIA_E_TIMEOUT as i32 {
                WalkError::Timeout
            } else {
                WalkError::Failed(e.to_string())
            }
        };
        let root = self
            .ua
            .element_from_handle(Handle::from(hwnd))
            .map_err(fail)?;
        let root = root.build_updated_cache(&self.cache).map_err(fail)?;
        let found = flatten(root, read, cached_children).map_err(fail)?;
        Ok(settle(&found, window, desk::scale(hwnd)))
    }
}

/// One element of the window's tree.
struct Read {
    raw: RawElement,
    control_type: i32,
    /// A control element on screen, so one of the walk's. The others only
    /// hold those.
    walked: bool,
    /// A page, or something with the scroll pattern, which Chromium also
    /// gives a box that hides what doesn't fit. UI Automation gives what is
    /// inside one its whole frame, also the part that is out of sight.
    cuts: bool,
    /// The nearest element above it with an area, by index.
    parent: Option<usize>,
}

impl Read {
    /// `raw` as the app gives it. What isn't in the walk is no control that
    /// a tiny one has to mind, and no tiny one to grow.
    fn new(raw: RawElement, control_type: i32, walked: bool, parent: Option<usize>) -> Self {
        let raw = if walked {
            raw
        } else {
            RawElement {
                kind: Kind::Other,
                has_action: false,
                ..raw
            }
        };
        Self {
            raw,
            control_type,
            walked,
            cuts: control_type == control_type::DOCUMENT,
            parent,
        }
    }
}

/// The tree from `root` down, each element before those inside it. One that
/// can't be read is left out, but not those inside it.
fn flatten<E>(
    root: E,
    read: impl Fn(&E, Option<usize>) -> Option<Read>,
    children: impl Fn(&E) -> uiautomation::Result<Vec<E>>,
) -> uiautomation::Result<Vec<Read>> {
    let mut found: Vec<Read> = Vec::new();
    let mut stack = vec![(root, None)];
    while let Some((el, parent)) = stack.pop() {
        let mut holder = parent;
        if let Some(read) = read(&el, parent) {
            if !read.raw.bounds.is_empty() {
                holder = Some(found.len());
            }
            found.push(read);
        }
        stack.extend(
            children(&el)?
                .into_iter()
                .rev()
                .map(|child| (child, holder)),
        );
    }
    Ok(found)
}

/// The walk: the elements that belong to it, the tiny ones among them
/// grown to what holds them, in `window` on a display at `scale`.
fn settle(found: &[Read], window: ScreenRect, scale: f64) -> Vec<(RawElement, i32)> {
    let mut raw: Vec<RawElement> = found.iter().map(|r| r.raw).collect();
    let places: Vec<Place> = found
        .iter()
        .map(|r| Place {
            parent: r.parent,
            tiny: clickable::is_tiny(&r.raw.bounds, scale),
            cuts: r.cuts,
        })
        .collect();
    clickable::grow_tiny(&mut raw, &places, window);
    raw.into_iter()
        .zip(found)
        .filter(|(_, r)| r.walked)
        .map(|(raw, r)| (raw, r.control_type))
        .collect()
}

/// An element without children has a null array for them, which the
/// bindings give as an error without a code.
fn cached_children(el: &UIElement) -> uiautomation::Result<Vec<UIElement>> {
    match el.get_cached_children() {
        Err(e) if e.code() == 0 => Ok(Vec::new()),
        children => children,
    }
}

fn cached_bool(el: &UIElement, p: UIProperty) -> bool {
    el.get_cached_property_value(p)
        .ok()
        .and_then(|v| TryInto::<bool>::try_into(v).ok())
        .unwrap_or(false)
}

/// Reads from the cache alone, so without a call into the app.
fn read(el: &UIElement, parent: Option<usize>) -> Option<Read> {
    let r = el.get_cached_bounding_rectangle().ok()?;
    let control_type = el.get_cached_control_type().ok()? as i32;
    // The root comes whether or not it passes the filter.
    let walked =
        cached_bool(el, UIProperty::IsControlElement) && !cached_bool(el, UIProperty::IsOffscreen);
    let raw = RawElement {
        bounds: ScreenRect::new(r.get_left(), r.get_top(), r.get_right(), r.get_bottom()),
        kind: control_type::kind(control_type),
        enabled: cached_bool(el, UIProperty::IsEnabled),
        // Whether an interactive element has an action of its own decides
        // the double hints (D-040).
        has_action: PATTERNS.iter().any(|&p| cached_bool(el, p)),
    };
    let mut read = Read::new(raw, control_type, walked, parent);
    read.cuts |= cached_bool(el, UIProperty::IsScrollPatternAvailable);
    Some(read)
}

#[cfg(test)]
mod tests {
    use hootkey_core::Role;

    use super::*;

    const WINDOW: ScreenRect = ScreenRect::new(0, 0, 2500, 2250);

    fn el(
        control_type: i32,
        (left, top, w, h): (i32, i32, i32, i32),
        parent: Option<usize>,
    ) -> Read {
        let raw = RawElement {
            bounds: ScreenRect::new(left, top, left + w, top + h),
            kind: control_type::kind(control_type),
            enabled: true,
            has_action: false,
        };
        Read::new(raw, control_type, true, parent)
    }

    fn acts(mut read: Read) -> Read {
        read.raw.has_action = true;
        read
    }

    /// The same, but no control element.
    fn only_holds(read: Read) -> Read {
        Read::new(read.raw, read.control_type, false, read.parent)
    }

    /// What Chrome 159 gave at 100% for a row that takes clicks, with a
    /// hidden checkbox, the label that draws its box, and a link
    /// (docs/plans/M3.md, step 6).
    fn row() -> Vec<Read> {
        use control_type::{CHECK_BOX, GROUP, HYPERLINK};
        vec![
            acts(el(GROUP, (41, 167, 938, 62), None)),
            only_holds(el(GROUP, (41, 186, 22, 23), Some(0))),
            acts(el(CHECK_BOX, (40, 185, 1, 2), Some(1))),
            only_holds(el(GROUP, (41, 186, 20, 23), Some(1))),
            acts(el(HYPERLINK, (75, 189, 69, 17), Some(0))),
        ]
    }

    #[test]
    fn a_hidden_checkbox_takes_the_box_that_is_no_control_element() {
        let walk = settle(&row(), WINDOW, 1.0);
        let types: Vec<i32> = walk.iter().map(|(_, t)| *t).collect();
        assert_eq!(
            types,
            [
                control_type::GROUP,
                control_type::CHECK_BOX,
                control_type::HYPERLINK
            ]
        );
        assert_eq!(walk[1].0.bounds, ScreenRect::new(41, 186, 63, 209));

        let raw: Vec<RawElement> = walk.iter().map(|(e, _)| *e).collect();
        let items = clickable::clickable(&raw, ScreenRect::new(0, 0, 1000, 900));
        let roles: Vec<Role> = items.iter().map(|i| i.role).collect();
        assert_eq!(roles, [Role::Other, Role::CheckBox, Role::Link]);
    }

    #[test]
    fn a_hidden_checkbox_on_a_250_percent_display_takes_its_box_too() {
        use control_type::{CHECK_BOX, GROUP, PANE};
        let found = [
            el(PANE, (0, 0, 2500, 2250), None),
            only_holds(el(GROUP, (84, 470, 55, 56), Some(0))),
            acts(el(CHECK_BOX, (81, 467, 3, 4), Some(1))),
        ];
        let at = |scale| settle(&found, WINDOW, scale)[1].0.bounds;
        assert_eq!(at(2.5), ScreenRect::new(84, 470, 139, 526));
        // Four pixels at 100% are four of the page's.
        assert_eq!(at(1.0), ScreenRect::new(81, 467, 84, 471));
    }

    #[test]
    fn a_list_scrolled_partly_off_its_page_lends_no_box() {
        use control_type::{CHECK_BOX, DOCUMENT, GROUP};
        // As Chrome gives a list of eight with all but the last scrolled
        // away: whole, from above the page.
        let found = [
            el(DOCUMENT, (21, 97, 978, 802), None),
            only_holds(el(GROUP, (500, -73, 150, 200), Some(0))),
            acts(el(CHECK_BOX, (499, 101, 1, 1), Some(1))),
        ];
        let walk = settle(&found, WINDOW, 1.0);
        assert_eq!(walk[1].0.bounds, found[2].raw.bounds);
    }

    #[test]
    fn a_button_that_is_no_control_element_is_no_rival() {
        let mut found = row();
        // Beside the checkbox, in its box, with an action.
        found[3] = only_holds(acts(el(control_type::BUTTON, (41, 186, 20, 23), Some(1))));
        let walk = settle(&found, WINDOW, 1.0);
        assert_eq!(walk.len(), 3);
        assert_eq!(walk[1].0.bounds, ScreenRect::new(41, 186, 63, 209));
    }

    /// A node of a tree to flatten: its left edge, which tells it from the
    /// others; its width; and what is inside it.
    struct Node(i32, i32, Vec<Node>);

    #[test]
    fn a_tree_comes_flat_in_its_order_and_each_knows_its_holder() {
        const UNREADABLE: i32 = -1;
        let tree = Node(
            0,
            100,
            vec![
                Node(10, 20, vec![Node(11, 5, vec![]), Node(12, 5, vec![])]),
                // Without an area, so what is inside it is held by the root.
                Node(30, 0, vec![Node(31, 5, vec![])]),
                Node(40, UNREADABLE, vec![Node(41, 5, vec![])]),
                Node(50, 20, vec![]),
            ],
        );
        let read = |n: &&Node, parent| {
            (n.1 != UNREADABLE).then(|| el(control_type::PANE, (n.0, 0, n.1, 10), parent))
        };
        let found = flatten(&tree, read, |n| Ok(n.2.iter().collect())).unwrap();
        let got: Vec<(i32, Option<i32>)> = found
            .iter()
            .map(|r| {
                let holder = r.parent.map(|p| found[p].raw.bounds.left);
                (r.raw.bounds.left, holder)
            })
            .collect();
        let want = [
            (0, None),
            (10, Some(0)),
            (11, Some(10)),
            (12, Some(10)),
            (30, Some(0)),
            (31, Some(0)),
            (41, Some(0)),
            (50, Some(0)),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn a_tree_whose_children_cannot_be_read_is_an_error() {
        let fails = |_: &()| Err(uiautomation::Error::new(-1, "gone"));
        assert!(flatten((), |(), _| None, fails).is_err());
    }

    #[test]
    fn an_element_without_an_area_stays_without_one() {
        let mut found = row();
        found[2].raw.bounds = ScreenRect::new(41, 186, 41, 186);
        assert_eq!(
            settle(&found, WINDOW, 1.0)[1].0.bounds,
            ScreenRect::new(41, 186, 41, 186)
        );
    }

    #[test]
    fn hidden_inputs_that_share_a_box_keep_their_own() {
        use control_type::{GROUP, RADIO_BUTTON};
        let found = [
            only_holds(el(GROUP, (41, 664, 200, 31), None)),
            acts(el(RADIO_BUTTON, (60, 673, 1, 2), Some(0))),
            acts(el(RADIO_BUTTON, (140, 673, 1, 2), Some(0))),
        ];
        let bounds: Vec<ScreenRect> = settle(&found, WINDOW, 1.0)
            .iter()
            .map(|(e, _)| e.bounds)
            .collect();
        assert_eq!(bounds, [found[1].raw.bounds, found[2].raw.bounds]);
    }
}
