// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe wrappers over the `AXUIElement` calls the provider makes, from
//! Spike H's. Every call that sends a message to another app counts itself
//! in [`messages`].

#![allow(unsafe_code, reason = "AXUIElement calls")]

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::Duration;

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrustedWithOptions, AXUIElement, AXValue,
    AXValueType, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGPoint, CGSize,
};

use crate::geom::ScreenRect;

thread_local! {
    static MESSAGES: Cell<u64> = const { Cell::new(0) };
}

/// Messages sent to other apps by this thread since it started.
pub fn messages() -> u64 {
    MESSAGES.get()
}

fn count() {
    MESSAGES.set(MESSAGES.get() + 1);
}

pub type Element = CFRetained<AXUIElement>;

/// An element handed from one thread to another.
pub struct SendElement(pub Element);

// SAFETY: an AXUIElementRef is an immutable Core Foundation object, whose
// retain and release are thread-safe, and the AX calls on it may be made
// from any thread.
unsafe impl Send for SendElement {}

impl std::fmt::Debug for SendElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SendElement")
    }
}

/// Whether this process may use accessibility (System Settings, Privacy &
/// Security, Accessibility).
pub fn is_trusted() -> bool {
    // SAFETY: takes no arguments and only reads.
    unsafe { objc2_application_services::AXIsProcessTrusted() }
}

/// [`is_trusted`], but when this process isn't allowed, macOS lists it
/// under Accessibility, switched off, and may show its own alert.
pub fn ask_for_trust() -> bool {
    // SAFETY: a CFString constant that lives as long as the process.
    let prompt: &CFString = unsafe { kAXTrustedCheckOptionPrompt };
    let options =
        CFDictionary::<CFString, CFBoolean>::from_slices(&[prompt], &[CFBoolean::new(true)]);
    // SAFETY: the options hold what the call reads: the prompt key, with a
    // CFBoolean.
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
}

/// How long one message may take. Set on the system-wide element, it holds
/// for every element in this process; macOS's default is 6 s.
pub fn set_timeout(timeout: Duration) {
    // SAFETY: creates the system-wide element, which takes no arguments.
    let all = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: a plain setter on a live element.
    unsafe { all.set_messaging_timeout(timeout.as_secs_f32()) };
}

pub fn application(pid: i32) -> Element {
    // SAFETY: any pid is allowed; calls on it fail if there is no such app.
    unsafe { AXUIElement::new_application(pid) }
}

pub fn system_wide() -> Element {
    // SAFETY: takes no arguments.
    unsafe { AXUIElement::new_system_wide() }
}

/// The process that answers for `e`.
pub fn pid(e: &AXUIElement) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: `pid` outlives the call, which sends no message.
    let status = unsafe { e.pid(NonNull::from(&mut pid)) };
    (status == AXError::Success).then_some(pid)
}

pub fn attribute(e: &AXUIElement, name: &CFString) -> Result<CFRetained<CFType>, AXError> {
    count();
    let mut value: *const CFType = ptr::null();
    // SAFETY: `value` outlives the call.
    let status = unsafe { e.copy_attribute_value(name, NonNull::from(&mut value)) };
    owned(status, value)
}

pub fn set_bool(e: &AXUIElement, name: &CFString, on: bool) -> AXError {
    count();
    // SAFETY: a CFBoolean is what the attributes set here take.
    unsafe { e.set_attribute_value(name, CFBoolean::new(on)) }
}

/// Several attributes in one message. A missing one comes back as an
/// `AXValue` holding an error, which none of the `as_` functions accept.
pub fn attributes(
    e: &AXUIElement,
    names: &CFArray<CFString>,
) -> Result<CFRetained<CFArray<CFType>>, AXError> {
    count();
    let mut values: *const CFArray = ptr::null();
    // SAFETY: `names` holds CFStrings, and `values` outlives the call.
    let status = unsafe {
        e.copy_multiple_attribute_values(
            names.as_opaque(),
            AXCopyMultipleAttributeOptions(0),
            NonNull::from(&mut values),
        )
    };
    let values = owned(status, values)?;
    // SAFETY: an AX array holds CF objects, and every CF object is a CFType.
    Ok(unsafe { CFRetained::cast_unchecked(values) })
}

/// The names of what can be done to `e`, such as `AXPress`.
pub fn actions(e: &AXUIElement) -> Result<Vec<String>, AXError> {
    count();
    let mut names: *const CFArray = ptr::null();
    // SAFETY: `names` outlives the call.
    let status = unsafe { e.copy_action_names(NonNull::from(&mut names)) };
    let names = owned(status, names)?;
    Ok(each(&names).iter().filter_map(|v| as_string(v)).collect())
}

/// The element at a point on the screen: among an app's windows when
/// `within` is the app's element, whatever is in front there when it is
/// the system-wide element.
pub fn at_position(within: &AXUIElement, x: f32, y: f32) -> Result<Element, AXError> {
    count();
    let mut element: *const AXUIElement = ptr::null();
    // SAFETY: `element` outlives the call.
    let status = unsafe { within.copy_element_at_position(x, y, NonNull::from(&mut element)) };
    owned(status, element)
}

/// Takes over a value that an AX "copy" call returned.
fn owned<T: objc2_core_foundation::Type>(
    status: AXError,
    value: *const T,
) -> Result<CFRetained<T>, AXError> {
    if status != AXError::Success {
        return Err(status);
    }
    let value = NonNull::new(value.cast_mut()).ok_or(AXError::NoValue)?;
    // SAFETY: after success, a copy call returns a value the caller owns.
    Ok(unsafe { CFRetained::from_raw(value) })
}

fn each(array: &CFArray) -> Vec<CFRetained<CFType>> {
    // SAFETY: an AX array holds CF objects, and every CF object is a CFType.
    let array = unsafe { &*ptr::from_ref(array).cast::<CFArray<CFType>>() };
    array.to_vec()
}

pub fn as_string(v: &CFType) -> Option<String> {
    v.downcast_ref::<CFString>().map(ToString::to_string)
}

pub fn as_bool(v: &CFType) -> Option<bool> {
    v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool)
}

pub fn as_element(v: CFRetained<CFType>) -> Option<Element> {
    v.downcast::<AXUIElement>().ok()
}

pub fn as_elements(v: &CFType) -> Vec<Element> {
    let Some(array) = v.downcast_ref::<CFArray>() else {
        return Vec::new();
    };
    each(array)
        .into_iter()
        .filter_map(|e| e.downcast::<AXUIElement>().ok())
        .collect()
}

fn as_point(v: &CFType) -> Option<CGPoint> {
    let mut out = CGPoint { x: 0.0, y: 0.0 };
    let v = v.downcast_ref::<AXValue>()?;
    // SAFETY: the pointer is to a CGPoint, which is the type asked for; the
    // call returns false if the value holds another type.
    let ok = unsafe {
        v.value(
            AXValueType::CGPoint,
            NonNull::from(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

fn as_size(v: &CFType) -> Option<CGSize> {
    let mut out = CGSize {
        width: 0.0,
        height: 0.0,
    };
    let v = v.downcast_ref::<AXValue>()?;
    // SAFETY: as in `as_point`, with a CGSize.
    let ok = unsafe {
        v.value(
            AXValueType::CGSize,
            NonNull::from(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

/// An element's bounds from its position and size, in global points with
/// the edges rounded, or `None` without both or without an area.
pub fn bounds(position: Option<&CFType>, size: Option<&CFType>) -> Option<ScreenRect> {
    let p = as_point(position?)?;
    let s = as_size(size?)?;
    if !(s.width > 0.0 && s.height > 0.0) {
        return None;
    }
    let r = rect(p.x, p.y, s.width, s.height);
    (!r.is_empty()).then_some(r)
}

/// A rectangle in points, its edges rounded.
pub fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
    let edge = |v: f64| {
        if v.is_finite() {
            v.round().clamp(-1e6, 1e6) as i32
        } else {
            0
        }
    };
    ScreenRect::new(edge(x), edge(y), edge(x + width), edge(y + height))
}

/// Error codes as numbers, for logs.
pub fn code(e: AXError) -> i32 {
    e.0
}
