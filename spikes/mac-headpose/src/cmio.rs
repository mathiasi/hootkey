// SPDX-License-Identifier: GPL-3.0-or-later
//! CoreMediaIO's word on whether a camera runs in any app, this one
//! included: that's how the camera's release is timed. AVFoundation's
//! `inUseByAnotherApplication` leaves this app out.

use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};

use objc2_core_foundation::{CFRetained, CFString};

/// `CMIOObjectPropertyAddress`.
#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

const SYSTEM: u32 = 1;
const GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const DEVICES: u32 = u32::from_be_bytes(*b"dev#");
const UID: u32 = u32::from_be_bytes(*b"uid ");
/// `kCMIODevicePropertyDeviceIsRunningSomewhere`.
const RUNNING: u32 = u32::from_be_bytes(*b"gone");
/// `kCMIODevicePropertyDeviceIsRunning`.
const RUNNING_HERE: u32 = u32::from_be_bytes(*b"goin");

#[link(name = "CoreMediaIO", kind = "framework")]
unsafe extern "C" {
    fn CMIOObjectGetPropertyDataSize(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn CMIOObjectGetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        used: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn CMIOObjectSetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
}

/// The property's global value, in place of `value`'s bytes: how many of them
/// were written.
pub fn get<T>(object: u32, selector: u32, value: &mut [T]) -> Option<usize> {
    get_in(object, selector, GLOBAL, value)
}

/// The same in a scope other than the global one.
pub fn get_in<T>(object: u32, selector: u32, scope: u32, value: &mut [T]) -> Option<usize> {
    let address = Address {
        scope,
        ..address(selector)
    };
    let size = u32::try_from(size_of_val(value)).ok()?;
    let mut used = 0;
    // SAFETY: `value` has room for `size` bytes, and each T used here takes
    // any bytes the property has.
    let status = unsafe {
        CMIOObjectGetPropertyData(
            object,
            &raw const address,
            0,
            null(),
            size,
            &raw mut used,
            value.as_mut_ptr().cast(),
        )
    };
    (status == 0).then_some(used as usize)
}

/// Sets the property's global value. 0 is success.
pub fn set<T>(object: u32, selector: u32, value: &[T]) -> i32 {
    let address = address(selector);
    // SAFETY: reads `value`'s own bytes, of the type the property has.
    unsafe {
        CMIOObjectSetPropertyData(
            object,
            &raw const address,
            0,
            null(),
            size_of_val(value) as u32,
            value.as_ptr().cast(),
        )
    }
}

fn address(selector: u32) -> Address {
    Address {
        selector,
        scope: GLOBAL,
        element: 0,
    }
}

/// The device AVFoundation knows by `uid`.
pub fn device(uid: &str) -> Option<u32> {
    let address = address(DEVICES);
    let mut size = 0;
    // SAFETY: only writes the size.
    let status = unsafe {
        CMIOObjectGetPropertyDataSize(SYSTEM, &raw const address, 0, null(), &raw mut size)
    };
    if status != 0 {
        return None;
    }
    let mut ids = vec![0u32; size as usize / size_of::<u32>()];
    let used = get(SYSTEM, DEVICES, &mut ids)?;
    ids.truncate(used / size_of::<u32>());
    ids.into_iter()
        .find(|&id| name_of(id).is_some_and(|n| n == uid))
}

fn name_of(id: u32) -> Option<String> {
    let mut s = [null_mut::<CFString>()];
    get(id, UID, &mut s)?;
    // SAFETY: the string is ours to release, as the property's header says.
    let s = unsafe { CFRetained::from_raw(NonNull::new(s[0])?) };
    Some(s.to_string())
}

fn flag(id: u32, selector: u32) -> Option<bool> {
    let mut on = [0u32];
    get(id, selector, &mut on)?;
    Some(on[0] != 0)
}

/// Whether any app reads the camera now.
pub fn running(id: u32) -> Option<bool> {
    flag(id, RUNNING)
}

/// Whether the camera runs in this process, as CoreMediaIO's header puts it.
pub fn running_here(id: u32) -> Option<bool> {
    flag(id, RUNNING_HERE)
}
