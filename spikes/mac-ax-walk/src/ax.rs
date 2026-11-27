// SPDX-License-Identifier: GPL-3.0-or-later
//! Safe wrappers over the AXUIElement calls the spike makes. Every call that
//! sends a message to another app counts itself in [`calls`].

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::Duration;

use hootkey_a11y::geom::ScreenRect;
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrustedWithOptions, AXUIElement, AXValue,
    AXValueType, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize,
};

thread_local! {
    static CALLS: Cell<u64> = const { Cell::new(0) };
}

/// Messages sent to other apps by this thread since it started.
pub fn calls() -> u64 {
    CALLS.get()
}

fn count_call() {
    CALLS.set(CALLS.get() + 1);
}

pub fn trusted(prompt: bool) -> bool {
    // SAFETY: the key is a constant CFString, and the value a CFBoolean, as
    // the call documents.
    unsafe {
        let options = CFDictionary::<CFString, CFBoolean>::from_slices(
            &[kAXTrustedCheckOptionPrompt],
            &[CFBoolean::new(prompt)],
        );
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()))
    }
}

/// How long one message may take. Set on the system-wide element, it holds
/// for every element in this process.
pub fn set_timeout(timeout: Duration) {
    // SAFETY: creates the system-wide element, which takes no arguments.
    unsafe {
        AXUIElement::new_system_wide().set_messaging_timeout(timeout.as_secs_f32());
    }
}

pub type Element = CFRetained<AXUIElement>;

pub fn application(pid: i32) -> Element {
    // SAFETY: any pid is allowed; calls on it fail if there is no such app.
    unsafe { AXUIElement::new_application(pid) }
}

/// The process that answers for `e`. Web content may live in another one.
pub fn pid(e: &AXUIElement) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: `pid` outlives the call.
    let status = unsafe { e.pid(NonNull::from(&mut pid)) };
    (status == AXError::Success).then_some(pid)
}

/// The window server's number for an accessibility window. Private.
pub fn window_id(e: &AXUIElement) -> Option<u32> {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn _AXUIElementGetWindow(element: &AXUIElement, id: *mut u32) -> AXError;
    }
    count_call();
    let mut id = 0;
    // SAFETY: undocumented; this is the signature that window managers use.
    // `id` outlives the call.
    let status = unsafe { _AXUIElementGetWindow(e, &raw mut id) };
    (status == AXError::Success && id != 0).then_some(id)
}

pub fn attribute(e: &AXUIElement, name: &CFString) -> Result<CFRetained<CFType>, AXError> {
    count_call();
    let mut value: *const CFType = ptr::null();
    // SAFETY: `value` outlives the call.
    let status = unsafe { e.copy_attribute_value(name, NonNull::from(&mut value)) };
    owned(status, value)
}

pub fn set_bool(e: &AXUIElement, name: &CFString, on: bool) -> AXError {
    count_call();
    // SAFETY: a CFBoolean is what both attributes set here take.
    unsafe { e.set_attribute_value(name, CFBoolean::new(on)) }
}

/// Several attributes in one message. A missing one comes back as an
/// `AXValue` holding an error, which none of the `as_` functions accept.
pub fn attributes(
    e: &AXUIElement,
    names: &CFArray<CFString>,
) -> Result<CFRetained<CFArray<CFType>>, AXError> {
    count_call();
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

pub fn parameterized(
    e: &AXUIElement,
    name: &CFString,
    parameter: &CFType,
) -> Result<CFRetained<CFType>, AXError> {
    count_call();
    let mut value: *const CFType = ptr::null();
    // SAFETY: `value` outlives the call. An app answers an unexpected
    // parameter type with an error.
    let status =
        unsafe { e.copy_parameterized_attribute_value(name, parameter, NonNull::from(&mut value)) };
    owned(status, value)
}

/// The names of what can be done to `e`, such as `AXPress`.
pub fn actions(e: &AXUIElement) -> Vec<String> {
    count_call();
    let mut names: *const CFArray = ptr::null();
    // SAFETY: `names` outlives the call.
    let status = unsafe { e.copy_action_names(NonNull::from(&mut names)) };
    let Ok(names) = owned(status, names) else {
        return Vec::new();
    };
    each(&names).iter().filter_map(|v| as_string(v)).collect()
}

/// The element at a point on the screen, whichever app it belongs to.
pub fn at_position(x: f32, y: f32) -> Option<Element> {
    count_call();
    let mut element: *const AXUIElement = ptr::null();
    // SAFETY: the system-wide element is what asks about any app, and
    // `element` outlives the call.
    let status = unsafe {
        AXUIElement::new_system_wide().copy_element_at_position(x, y, NonNull::from(&mut element))
    };
    owned(status, element).ok()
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

pub fn as_elements(v: &CFType) -> Vec<Element> {
    let Some(array) = v.downcast_ref::<CFArray>() else {
        return Vec::new();
    };
    each(array)
        .into_iter()
        .filter_map(|e| e.downcast::<AXUIElement>().ok())
        .collect()
}

pub fn as_point(v: &CFType) -> Option<CGPoint> {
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

pub fn as_size(v: &CFType) -> Option<CGSize> {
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

pub fn rect(p: CGPoint, s: CGSize) -> ScreenRect {
    let edge = |v: f64| v.round().clamp(-1e6, 1e6) as i32;
    ScreenRect::new(
        edge(p.x),
        edge(p.y),
        edge(p.x + s.width),
        edge(p.y + s.height),
    )
}

/// Parameters for `AXUIElementsForSearchPredicate` (private): everything of
/// these kinds in a web area, at most `limit`.
pub fn search_parameters(kinds: &[&'static str], limit: i32) -> CFRetained<CFType> {
    let kinds: Vec<_> = kinds.iter().map(|k| CFString::from_static_str(k)).collect();
    let kinds = CFArray::from_retained_objects(&kinds);
    let limit = CFNumber::new_i32(limit);
    let direction = CFString::from_static_str("AXDirectionNext");
    let name = CFString::from_static_str;
    let keys = [
        name("AXSearchKey"),
        name("AXDirection"),
        name("AXResultsLimit"),
        name("AXImmediateDescendantsOnly"),
        name("AXVisibleOnly"),
    ];
    let keys: Vec<&CFString> = keys.iter().map(|k| &**k).collect();
    let values: [&CFType; 5] = [
        kinds.as_opaque(),
        &direction,
        &limit,
        CFBoolean::new(false),
        CFBoolean::new(true),
    ];
    let dictionary = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    // SAFETY: a dictionary is a CF object, and every CF object is a CFType.
    unsafe { CFRetained::cast_unchecked(dictionary) }
}
