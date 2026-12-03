// SPDX-License-Identifier: GPL-3.0-or-later
//! The per-window query from the M1 plan and Spike C: one
//! `FindAllBuildCache` over the window's subtree for control elements that
//! are not off-screen, caching only what deciding "clickable" needs, and no
//! live element references (element mode "none").

#![allow(
    unsafe_code,
    reason = "COM, and the UI Automation client with its timeouts"
)]

use std::marker::PhantomData;
use std::time::Duration;

use uiautomation::core::{UIAutomation, UICacheRequest, UICondition, UIElement};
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

use crate::clickable::{RawElement, control_type};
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
    condition: UICondition,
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

    /// Every on-screen control element of the window, as plain data.
    pub fn walk(&self, hwnd: HWND) -> Result<Vec<RawElement>, WalkError> {
        Ok(self.walk_typed(hwnd)?.into_iter().map(|(e, _)| e).collect())
    }

    /// The same, each with its control type ID, for tools that record it.
    pub fn walk_typed(&self, hwnd: HWND) -> Result<Vec<(RawElement, i32)>, WalkError> {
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

fn raw(el: &UIElement) -> Option<(RawElement, i32)> {
    let r = el.get_cached_bounding_rectangle().ok()?;
    let control_type = el.get_cached_control_type().ok()? as i32;
    // Read from the cache, so no call into the app: whether an interactive
    // element has an action of its own decides the double hints (D-040).
    let has_action = PATTERNS.iter().any(|&p| cached_bool(el, p));
    let raw = RawElement {
        bounds: ScreenRect::new(r.get_left(), r.get_top(), r.get_right(), r.get_bottom()),
        kind: control_type::kind(control_type),
        enabled: cached_bool(el, UIProperty::IsEnabled),
        has_action,
    };
    Some((raw, control_type))
}
