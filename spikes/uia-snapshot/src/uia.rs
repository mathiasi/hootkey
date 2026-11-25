// SPDX-License-Identifier: GPL-3.0-or-later
//! The M1 plan's per-window query: one `FindAllBuildCache` over the window's
//! subtree for control elements that are not off-screen, caching only what
//! deciding "clickable" needs, with no live element references.

use std::collections::HashSet;
use std::time::Instant;

use uiautomation::core::{UIAutomation, UICacheRequest, UICondition, UIElement};
use uiautomation::types::{ElementMode, Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation, IUIAutomation2};
use windows::core::Interface;

/// A clickable element: its bounds in physical screen pixels and control type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub control_type: i32,
}

impl Item {
    pub fn center(&self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Walk {
    /// Control elements found, clickable or not.
    pub total: usize,
    /// Clickable, enabled, with area inside the window; exact duplicates removed.
    pub clickable: Vec<Item>,
    pub duplicates: usize,
    pub ms_root: f64,
    pub ms_find: f64,
    pub ms_read: f64,
    pub error: Option<String>,
}

impl Walk {
    pub fn ms(&self) -> f64 {
        self.ms_root + self.ms_find + self.ms_read
    }
}

pub struct Query {
    ua: UIAutomation,
    cache: UICacheRequest,
    cond: UICondition,
}

/// Interactive control types (UIA control type IDs).
const INTERACTIVE: &[i32] = &[
    50000, // Button
    50002, // CheckBox
    50003, // ComboBox
    50004, // Edit
    50005, // Hyperlink
    50007, // ListItem
    50011, // MenuItem
    50013, // RadioButton
    50019, // TabItem
    50024, // TreeItem
    50029, // DataItem
    50031, // SplitButton
    50035, // HeaderItem
];

const PATTERNS: [UIProperty; 4] = [
    UIProperty::IsInvokePatternAvailable,
    UIProperty::IsTogglePatternAvailable,
    UIProperty::IsSelectionItemPatternAvailable,
    UIProperty::IsExpandCollapsePatternAvailable,
];

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl Query {
    /// `connection_ms` and `transaction_ms` bound how long a hung app can stall a walk.
    pub fn new(connection_ms: u32, transaction_ms: u32) -> Result<Self, String> {
        // `UIAutomation::new()` creates the original `CUIAutomation`, which has
        // no `IUIAutomation2` and so no timeouts; `CUIAutomation8` has both.
        // SAFETY: COM init for this thread, then creating the in-process client.
        let raw: IUIAutomation = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(s)?
        };
        let ua2: IUIAutomation2 = raw.cast().map_err(s)?;
        // SAFETY: setters on a live UI Automation client.
        unsafe {
            ua2.SetConnectionTimeout(connection_ms).map_err(s)?;
            ua2.SetTransactionTimeout(transaction_ms).map_err(s)?;
        }
        let ua = UIAutomation::from(raw);
        let cache = ua.create_cache_request().map_err(s)?;
        for p in [
            UIProperty::BoundingRectangle,
            UIProperty::ControlType,
            UIProperty::IsEnabled,
            UIProperty::IsKeyboardFocusable,
        ]
        .into_iter()
        .chain(PATTERNS)
        {
            cache.add_property(p).map_err(s)?;
        }
        cache.set_element_mode(ElementMode::None).map_err(s)?;
        let control = ua
            .create_property_condition(UIProperty::IsControlElement, Variant::from(true), None)
            .map_err(s)?;
        let onscreen = ua
            .create_property_condition(UIProperty::IsOffscreen, Variant::from(false), None)
            .map_err(s)?;
        let cond = ua.create_and_condition(control, onscreen).map_err(s)?;
        Ok(Self { ua, cache, cond })
    }

    pub fn walk(&self, hwnd: HWND, window: RECT) -> Walk {
        let mut w = Walk::default();
        let t = Instant::now();
        let root = match self.ua.element_from_handle(Handle::from(hwnd)) {
            Ok(r) => r,
            Err(e) => {
                w.error = Some(format!("element_from_handle: {e}"));
                return w;
            }
        };
        w.ms_root = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let found = match root.find_all_build_cache(TreeScope::Subtree, &self.cond, &self.cache) {
            Ok(f) => f,
            Err(e) => {
                w.ms_find = t.elapsed().as_secs_f64() * 1000.0;
                w.error = Some(format!("find_all_build_cache: {e}"));
                return w;
            }
        };
        w.ms_find = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        w.total = found.len();
        let mut seen = HashSet::new();
        for el in &found {
            if let Some(item) = clickable(el, window) {
                if seen.insert(item) {
                    w.clickable.push(item);
                } else {
                    w.duplicates += 1;
                }
            }
        }
        w.ms_read = t.elapsed().as_secs_f64() * 1000.0;
        w
    }
}

fn cached_bool(el: &UIElement, p: UIProperty) -> bool {
    el.get_cached_property_value(p)
        .ok()
        .and_then(|v| TryInto::<bool>::try_into(v).ok())
        .unwrap_or(false)
}

/// The element as an `Item` if it counts as clickable, clipped to its window.
fn clickable(el: &UIElement, window: RECT) -> Option<Item> {
    let r = el.get_cached_bounding_rectangle().ok()?;
    let control_type = el.get_cached_control_type().ok()? as i32;
    let interactive =
        INTERACTIVE.contains(&control_type) || PATTERNS.iter().any(|&p| cached_bool(el, p));
    if !interactive || !cached_bool(el, UIProperty::IsEnabled) {
        return None;
    }
    let item = Item {
        left: r.get_left().max(window.left),
        top: r.get_top().max(window.top),
        right: r.get_right().min(window.right),
        bottom: r.get_bottom().min(window.bottom),
        control_type,
    };
    (item.right > item.left && item.bottom > item.top).then_some(item)
}
