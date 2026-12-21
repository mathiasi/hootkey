// SPDX-License-Identifier: GPL-3.0-or-later
//! The few calls of CoreMediaIO that gaze makes, declared by hand. Every
//! device and stream is a number with properties, which are read and set by
//! their four-character codes.

#![allow(unsafe_code, reason = "CoreMediaIO's C calls")]

use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};

use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFArray, CFRetained, CFString};
use objc2_core_media::{CMFormatDescription, CMSimpleQueue};

use crate::camera::CameraError;

/// `CMIOObjectPropertyAddress`.
#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

const fn code(c: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*c)
}

/// `kCMIOObjectSystemObject`.
const SYSTEM: u32 = 1;
const GLOBAL: u32 = code(b"glob");
const INPUT: u32 = code(b"inpt");
const DEVICES: u32 = code(b"dev#");
const UID: u32 = code(b"uid ");
/// `kCMIODevicePropertyDeviceIsRunningSomewhere`.
const RUNNING: u32 = code(b"gone");
const STREAMS: u32 = code(b"stm#");
const FORMAT: u32 = code(b"pft ");
const FORMATS: u32 = code(b"pfta");
const RATE: u32 = code(b"nfrt");
const RATES: u32 = code(b"nfr#");

/// Called on a thread of CoreMediaIO's when a stream's queue changes.
pub type Altered = unsafe extern "C" fn(stream: u32, token: *mut c_void, refcon: *mut c_void);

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
    fn CMIOStreamCopyBufferQueue(
        stream: u32,
        altered: Option<Altered>,
        refcon: *mut c_void,
        queue: *mut *mut CMSimpleQueue,
    ) -> i32;
    fn CMIODeviceStartStream(device: u32, stream: u32) -> i32;
    fn CMIODeviceStopStream(device: u32, stream: u32) -> i32;
}

/// What a call said, with its code as text if it is one of letters.
pub fn done(status: i32, step: &'static str) -> Result<(), CameraError> {
    if status == 0 {
        return Ok(());
    }
    let bytes = status.to_be_bytes();
    let message = if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        format!("CoreMediaIO's '{}'", String::from_utf8_lossy(&bytes))
    } else {
        format!("CoreMediaIO's {status}")
    };
    Err(CameraError::Failed {
        step,
        code: status.cast_unsigned(),
        message,
    })
}

/// Runs one call. CoreMediaIO may leave objects to the thread's autorelease
/// pool, and the gaze thread has none of its own.
fn call(f: impl FnOnce() -> i32) -> i32 {
    autoreleasepool(|_| f())
}

/// A value that any bytes a property gives make a valid one of.
trait Plain: Copy + Default {}
impl Plain for u32 {}
impl Plain for f64 {}

fn address(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: 0,
    }
}

/// The property's bytes into `size` bytes at `data`: how many were written.
///
/// # Safety
///
/// `data` has room for `size` bytes, and what the property gives is valid
/// there.
unsafe fn read(object: u32, at: &Address, size: usize, data: *mut c_void) -> Option<usize> {
    let mut used = 0;
    let size = u32::try_from(size).ok()?;
    let status = call(|| {
        // SAFETY: as the caller says; the rest are our own locals.
        unsafe { CMIOObjectGetPropertyData(object, at, 0, null(), size, &raw mut used, data) }
    });
    (status == 0).then_some(used as usize)
}

/// Sets a property, and gives the call's status.
///
/// # Safety
///
/// The property is set from a T.
unsafe fn write<T>(object: u32, selector: u32, value: &T) -> i32 {
    let at = address(selector, GLOBAL);
    let size = size_of::<T>() as u32;
    let value = (&raw const *value).cast();
    call(|| {
        // SAFETY: as the caller says; only reads `value`'s own bytes.
        unsafe { CMIOObjectSetPropertyData(object, &raw const at, 0, null(), size, value) }
    })
}

/// A property that is one number.
fn number<T: Plain>(object: u32, selector: u32) -> Option<T> {
    let mut value = T::default();
    let at = address(selector, GLOBAL);
    // SAFETY: room for one T, which takes any bytes.
    let used = unsafe { read(object, &at, size_of::<T>(), (&raw mut value).cast()) }?;
    (used == size_of::<T>()).then_some(value)
}

/// A property that is a list of numbers.
fn numbers<T: Plain>(object: u32, selector: u32, scope: u32) -> Vec<T> {
    let at = address(selector, scope);
    let mut size = 0;
    let status = call(|| {
        // SAFETY: only writes the size.
        unsafe { CMIOObjectGetPropertyDataSize(object, &raw const at, 0, null(), &raw mut size) }
    });
    if status != 0 {
        return Vec::new();
    }
    let mut all = vec![T::default(); size as usize / size_of::<T>()];
    // SAFETY: room for the whole list, whose parts take any bytes.
    let used = unsafe { read(object, &at, size_of_val(&all[..]), all.as_mut_ptr().cast()) };
    all.truncate(used.unwrap_or(0) / size_of::<T>());
    all
}

/// A property that is an object, which the caller then owns, as
/// CoreMediaIO's headers say of each one read here.
///
/// # Safety
///
/// The property's value is a T, or nothing.
unsafe fn object<T: objc2_core_foundation::Type>(of: u32, selector: u32) -> Option<CFRetained<T>> {
    let mut p = null_mut::<T>();
    let at = address(selector, GLOBAL);
    // SAFETY: room for one pointer, to a T as the caller says.
    unsafe {
        read(of, &at, size_of_val(&p), (&raw mut p).cast())?;
        Some(CFRetained::from_raw(NonNull::new(p)?))
    }
}

/// The device that AVFoundation knows by this unique ID.
pub fn device(uid: &str) -> Option<u32> {
    numbers(SYSTEM, DEVICES, GLOBAL).into_iter().find(|&id| {
        // SAFETY: a device's UID is a string.
        unsafe { object::<CFString>(id, UID) }.is_some_and(|s| s.to_string() == uid)
    })
}

/// The device's first stream of frames.
pub fn stream(device: u32) -> Option<u32> {
    numbers(device, STREAMS, INPUT).first().copied()
}

/// Whether any app reads the device now, this one included.
pub fn running(device: u32) -> Option<bool> {
    number::<u32>(device, RUNNING).map(|on| on != 0)
}

/// The format the stream is set to.
pub fn format(stream: u32) -> Option<CFRetained<CMFormatDescription>> {
    // SAFETY: the property's type.
    unsafe { object(stream, FORMAT) }
}

/// The formats the stream offers.
pub fn formats(stream: u32) -> Vec<CFRetained<CMFormatDescription>> {
    // SAFETY: the property is an array of format descriptions.
    let all = unsafe { object::<CFArray<CMFormatDescription>>(stream, FORMATS) };
    all.map(|a| a.iter().collect()).unwrap_or_default()
}

pub fn set_format(stream: u32, f: &CMFormatDescription) -> Result<(), CameraError> {
    // SAFETY: the property is set from a pointer to a format description.
    let status = unsafe { write(stream, FORMAT, &(&raw const *f)) };
    done(status, "setting the camera's size")
}

/// The rate the stream is set to, frames a second.
pub fn rate(stream: u32) -> Option<f64> {
    number(stream, RATE)
}

/// The rates it offers at the format it is set to.
pub fn rates(stream: u32) -> Vec<f64> {
    numbers(stream, RATES, GLOBAL)
}

pub fn set_rate(stream: u32, fps: f64) -> Result<(), CameraError> {
    // SAFETY: the property is set from a 64-bit float.
    let status = unsafe { write(stream, RATE, &fps) };
    done(status, "setting the camera's rate")
}

/// The queue the stream puts its samples in. `altered` is called with
/// `refcon` each time one is there; with None, no more.
///
/// # Safety
///
/// `refcon` is what `altered` expects, and stays valid until the stream has
/// stopped and this was called with None.
pub unsafe fn queue(
    stream: u32,
    altered: Option<Altered>,
    refcon: *mut c_void,
) -> Result<Option<CFRetained<CMSimpleQueue>>, CameraError> {
    let mut q = null_mut();
    let status = call(|| {
        // SAFETY: as the caller says; the queue comes back in our own local.
        unsafe { CMIOStreamCopyBufferQueue(stream, altered, refcon, &raw mut q) }
    });
    done(status, "taking the camera's queue")?;
    // SAFETY: a copy, so ours to release.
    Ok(NonNull::new(q).map(|q| unsafe { CFRetained::from_raw(q) }))
}

pub fn start(device: u32, stream: u32) -> Result<(), CameraError> {
    // SAFETY: two numbers; CoreMediaIO checks them.
    let status = call(|| unsafe { CMIODeviceStartStream(device, stream) });
    done(status, "starting the camera")
}

/// Best effort: a device that is gone says so, and there is nothing to do.
pub fn stop(device: u32, stream: u32) -> Result<(), CameraError> {
    // SAFETY: as in `start`.
    let status = call(|| unsafe { CMIODeviceStopStream(device, stream) });
    done(status, "stopping the camera")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_call_says_its_code() {
        assert_eq!(done(0, "a"), Ok(()));
        let letters = i32::from_be_bytes(*b"nope");
        assert_eq!(
            done(letters, "a step").unwrap_err().to_string(),
            "a step failed with 0x6E6F7065: CoreMediaIO's 'nope'"
        );
        assert_eq!(
            done(-50, "a step").unwrap_err().to_string(),
            "a step failed with 0xFFFFFFCE: CoreMediaIO's -50"
        );
    }

    #[test]
    fn a_device_that_isnt_there_gives_nothing() {
        assert_eq!(device("no such camera"), None);
        // Object 0 is CoreMediaIO's "unknown".
        assert_eq!((stream(0), running(0), rate(0)), (None, None, None));
        assert!(format(0).is_none() && formats(0).is_empty() && rates(0).is_empty());
    }
}
