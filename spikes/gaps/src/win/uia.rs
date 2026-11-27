// SPDX-License-Identifier: GPL-3.0-or-later
//! Hootkey's per-window query, as in `hootkey-a11y`'s `win/uia.rs` (which
//! is private): one `FindAllBuildCache` over the window's subtree for
//! control elements that are not off-screen, caching bounds, control type,
//! enabled and four patterns, with no live element references.

use std::time::Duration;

use hootkey_a11y::clickable::{RawElement, interactive_role};
use hootkey_a11y::geom::ScreenRect;
use uiautomation::core::{UIAutomation, UICacheRequest, UICondition, UIElement};
use uiautomation::types::{ElementMode, Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, UIA_E_TIMEOUT,
};
use windows::core::Interface;

const PATTERNS: [UIProperty; 4] = [
    UIProperty::IsInvokePatternAvailable,
    UIProperty::IsTogglePatternAvailable,
    UIProperty::IsSelectionItemPatternAvailable,
    UIProperty::IsExpandCollapsePatternAvailable,
];

#[derive(Debug)]
pub enum WalkError {
    Timeout,
    Failed,
}

/// Joins the MTA on this thread for the rest of the process.
pub fn com() -> Result<(), String> {
    // SAFETY: joining the MTA; never left, since the process ends after.
    let joined = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if joined.is_err() {
        return Err(format!("CoInitializeEx: {joined:?}"));
    }
    Ok(())
}

fn ms(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// `CUIAutomation8`, which has `IUIAutomation2` and so the timeouts.
fn client(connection: Duration, transaction: Duration) -> windows::core::Result<IUIAutomation> {
    // SAFETY: creating an in-process object; without COM it just fails.
    let client: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }?;
    let timeouts: IUIAutomation2 = client.cast()?;
    // SAFETY: setters on a live client.
    unsafe { timeouts.SetConnectionTimeout(ms(connection)) }?;
    // SAFETY: as above.
    unsafe { timeouts.SetTransactionTimeout(ms(transaction)) }?;
    Ok(client)
}

pub struct Query {
    ua: UIAutomation,
    cache: UICacheRequest,
    condition: UICondition,
}

impl Query {
    pub fn new(connection: Duration, transaction: Duration) -> Result<Self, String> {
        let ua = UIAutomation::from(client(connection, transaction).map_err(s)?);
        let cache = ua.create_cache_request().map_err(s)?;
        for p in [
            UIProperty::BoundingRectangle,
            UIProperty::ControlType,
            UIProperty::IsEnabled,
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
        let condition = ua.create_and_condition(control, onscreen).map_err(s)?;
        Ok(Self {
            ua,
            cache,
            condition,
        })
    }

    pub fn walk(&self, hwnd: HWND) -> Result<Vec<RawElement>, WalkError> {
        let fail = |e: uiautomation::Error| {
            if e.code() == UIA_E_TIMEOUT as i32 {
                WalkError::Timeout
            } else {
                WalkError::Failed
            }
        };
        let root = self
            .ua
            .element_from_handle(Handle::from(hwnd))
            .map_err(fail)?;
        let found = root
            .find_all_build_cache(TreeScope::Subtree, &self.condition, &self.cache)
            .map_err(fail)?;
        Ok(found.iter().filter_map(raw).collect())
    }
}

fn cached_bool(el: &UIElement, p: UIProperty) -> bool {
    el.get_cached_property_value(p)
        .ok()
        .and_then(|v| TryInto::<bool>::try_into(v).ok())
        .unwrap_or(false)
}

fn raw(el: &UIElement) -> Option<RawElement> {
    let r = el.get_cached_bounding_rectangle().ok()?;
    let control_type = el.get_cached_control_type().ok()? as i32;
    let has_pattern =
        interactive_role(control_type).is_none() && PATTERNS.iter().any(|&p| cached_bool(el, p));
    Some(RawElement {
        bounds: ScreenRect::new(r.get_left(), r.get_top(), r.get_right(), r.get_bottom()),
        control_type,
        enabled: cached_bool(el, UIProperty::IsEnabled),
        has_pattern,
    })
}
