// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures and samples that no camera took, for the tests.

#![allow(unsafe_code, reason = "CoreVideo's and CoreMedia's calls")]

use std::ptr::{NonNull, null, null_mut};

use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFDictionary, CFRetained};
use objc2_core_media::{
    CMSampleBuffer, CMSampleTimingInfo, CMVideoFormatDescriptionCreateForImageBuffer,
    kCMTimingInfoInvalid,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
};
use objc2_foundation::{NSDictionary, NSString};

use crate::mac::camera::Sample;

const SIZE: (usize, usize) = (640, 480);

/// A 640x480 NV12 picture: each pixel's brightness, and where there is
/// skin, without which Vision finds no face in a drawing.
pub fn picture(
    luma: impl Fn(f64, f64) -> f64,
    skin: impl Fn(f64, f64) -> bool,
) -> CFRetained<CVPixelBuffer> {
    let (w, h) = SIZE;
    let mut out = null_mut();
    let nv12 = u32::from_be_bytes(*b"420v");
    let none = NSDictionary::<NSString, AnyObject>::new();
    // SAFETY: the attributes have their documented types, and CF's and
    // Foundation's strings and dictionaries are bridged. The buffer comes
    // back in our own local, ours to release. It is locked while it is
    // written, within its two planes' rows.
    unsafe {
        // In shared memory, as a camera's are: Vision reads it a little
        // differently then.
        let key = &*(&raw const *kCVPixelBufferIOSurfacePropertiesKey).cast::<NSString>();
        let shared = NSDictionary::from_slices(&[key], &[&**none]);
        let shared = &*(&raw const *shared).cast::<CFDictionary>();
        CVPixelBufferCreate(None, w, h, nv12, Some(shared), NonNull::from(&mut out));
        let buf = CFRetained::from_raw(NonNull::new(out).expect("a picture"));
        let flags = CVPixelBufferLockFlags(0);
        assert_eq!(CVPixelBufferLockBaseAddress(&buf, flags), 0);
        for (plane, rows) in [(0, h), (1, h / 2)] {
            let p = CVPixelBufferGetBaseAddressOfPlane(&buf, plane).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRowOfPlane(&buf, plane);
            for y in 0..rows {
                for x in 0..w {
                    let v = if plane == 0 {
                        luma(x as f64, y as f64) as u8
                    } else if !skin((x - x % 2) as f64, 2.0 * y as f64) {
                        128
                    } else if x % 2 == 0 {
                        110
                    } else {
                        150
                    };
                    *p.add(y * stride + x) = v;
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(&buf, flags);
        buf
    }
}

/// The sample a camera would give of it.
pub fn sample(picture: &CVPixelBuffer) -> Sample {
    let (mut format, mut out) = (null(), null_mut());
    // SAFETY: both come back in our own locals, ours to release, and the
    // timing is a constant.
    unsafe {
        CMVideoFormatDescriptionCreateForImageBuffer(None, picture, NonNull::from(&mut format));
        let format = CFRetained::from_raw(NonNull::new(format.cast_mut()).expect("a format"));
        let mut timing: CMSampleTimingInfo = kCMTimingInfoInvalid;
        CMSampleBuffer::create_ready_with_image_buffer(
            None,
            picture,
            &format,
            NonNull::from(&mut timing),
            NonNull::from(&mut out),
        );
        Sample::of(CFRetained::from_raw(NonNull::new(out).expect("a sample")))
    }
}
