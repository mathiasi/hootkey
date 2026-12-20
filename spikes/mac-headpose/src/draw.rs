// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawn heads, so that Vision can be measured with no one at the camera.

use std::ptr::{NonNull, null_mut};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFDictionary, CFRetained};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
};
use objc2_foundation::{NSDictionary, NSString};

use crate::choose::NV12;

/// The attributes of a buffer that other processes and processors can read.
fn in_shared_memory() -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: a constant; CFString and NSString are toll-free bridged.
    let key = unsafe { &*(&raw const *kCVPixelBufferIOSurfacePropertiesKey).cast::<NSString>() };
    let none = NSDictionary::<NSString, AnyObject>::new();
    let value: &AnyObject = &none;
    NSDictionary::from_slices(&[key], &[value])
}

fn as_cf(d: &NSDictionary<NSString, AnyObject>) -> &CFDictionary {
    // SAFETY: CFDictionary and NSDictionary are toll-free bridged.
    unsafe { &*(&raw const *d).cast::<CFDictionary>() }
}

/// A drawing in NV12 of a head turned by some yaw and pitch, with our signs,
/// or of an empty wall, 640x480 or `smaller` times less. Its features sit on an egg and move as it turns.
pub fn drawing(
    head: Option<(f64, f64)>,
    smaller: usize,
) -> Result<CFRetained<CVPixelBuffer>, String> {
    let (wide, high) = (640 / smaller, 480 / smaller);
    let mut out = null_mut();
    // In shared memory, as the camera's frames are.
    let shared = in_shared_memory();
    // SAFETY: the attributes have their documented types; the buffer is ours
    // on success.
    let buf = unsafe {
        let r = CVPixelBufferCreate(
            None,
            wide,
            high,
            NV12,
            Some(as_cf(&shared)),
            NonNull::from(&mut out),
        );
        NonNull::new(out)
            .filter(|_| r == 0)
            .map(|p| CFRetained::from_raw(p))
            .ok_or_else(|| format!("no pixel buffer ({r})"))?
    };
    // How much of an ellipse covers a pixel, with a soft edge.
    let blob = |x: f64, y: f64, cx: f64, cy: f64, rx: f64, ry: f64, soft: f64| {
        let d = ((x - cx) / rx).hypot((y - cy) / ry);
        ((1.0 + soft - d) / soft).clamp(0.0, 1.0)
    };
    let face = head.is_some();
    let (yaw, pitch) = head.unwrap_or_default();
    let ((sy, cy), (sp, cp)) = (yaw.to_radians().sin_cos(), pitch.to_radians().sin_cos());
    // Where a feature `dx` right of and `dy` below the middle of the face
    // lands, `out` in front of the egg.
    let at = |dx: f64, dy: f64, out: f64| {
        let z = 80.0
            * (1.0 - (dx / 76.0).powi(2) - (dy / 104.0).powi(2))
                .max(0.0)
                .sqrt()
            + out;
        let (x, z) = (dx * cy + z * sy, z * cy - dx * sy);
        (320.0 + x, 232.0 + dy * cp - z * sp)
    };
    let luma = |x: f64, y: f64| {
        let mut v = 95.0 + y / 24.0;
        if !face {
            return v;
        }
        let mut lay = |share: f64, to: f64| v += (to - v) * share;
        // Shoulders, neck, hair, and a head that is darker towards its sides.
        lay(blob(x, y, 320.0, 480.0, 170.0, 90.0, 0.05), 60.0);
        lay(blob(x, y, 320.0, 360.0, 38.0, 60.0, 0.1), 140.0);
        lay(blob(x, y, 320.0, 200.0, 88.0, 112.0, 0.05), 40.0);
        let side = ((x - 320.0) / 75.0).powi(2);
        lay(
            blob(x, y, 320.0, 232.0, 76.0, 104.0, 0.05),
            182.0 - 45.0 * side,
        );
        // A feature's place (right, down, out), its size and its soft edge.
        let mut mark = |share: f64, to: f64, place: [f64; 3], size: [f64; 2], soft: f64| {
            let (mx, my) = at(place[0], place[1], place[2]);
            lay(
                share * blob(x, y, mx, my, size[0] * cy, size[1] * cp, soft),
                to,
            );
        };
        for s in [-1.0, 1.0] {
            mark(0.6, 50.0, [s * 32.0, -44.0, 0.0], [19.0, 4.0], 0.5);
            mark(0.4, 110.0, [s * 32.0, -25.0, 0.0], [20.0, 12.0], 0.6);
            mark(1.0, 215.0, [s * 32.0, -24.0, 0.0], [14.0, 6.0], 0.2);
            mark(1.0, 35.0, [s * 32.0, -24.0, 0.0], [6.0, 6.0], 0.2);
            mark(0.7, 60.0, [s * 8.0, 27.0, 12.0], [5.0, 3.0], 0.6);
            mark(0.25, 110.0, [s * 13.0, 13.0, 8.0], [5.0, 20.0], 0.8);
        }
        mark(0.35, 225.0, [0.0, 0.0, 12.0], [5.0, 26.0], 0.8);
        mark(0.8, 105.0, [0.0, 57.0, 4.0], [26.0, 8.0], 0.4);
        mark(0.8, 50.0, [0.0, 56.0, 4.0], [25.0, 1.5], 0.5);
        mark(0.3, 110.0, [0.0, 77.0, 0.0], [18.0, 4.0], 0.8);
        v
    };
    // SAFETY: locked for writing, unlocked below, and written within its two
    // planes' rows.
    unsafe {
        let flags = CVPixelBufferLockFlags(0);
        if CVPixelBufferLockBaseAddress(&buf, flags) != 0 {
            return Err("the drawing can't be locked".into());
        }
        let plane = |i: usize| {
            (
                CVPixelBufferGetBaseAddressOfPlane(&buf, i).cast::<u8>(),
                CVPixelBufferGetBytesPerRowOfPlane(&buf, i),
            )
        };
        let (y0, stride) = plane(0);
        let (c0, c_stride) = plane(1);
        for y in 0..high {
            for x in 0..wide {
                *y0.add(y * stride + x) = luma((x * smaller) as f64, (y * smaller) as f64) as u8;
            }
        }
        for y in 0..high / 2 {
            for x in 0..wide / 2 {
                let skin = face
                    && blob(
                        2.0 * (x * smaller) as f64,
                        2.0 * (y * smaller) as f64,
                        320.0,
                        232.0,
                        76.0,
                        104.0,
                        0.05,
                    ) > 0.5;
                let (cb, cr) = if skin { (110, 150) } else { (128, 128) };
                *c0.add(y * c_stride + 2 * x) = cb;
                *c0.add(y * c_stride + 2 * x + 1) = cr;
            }
        }
        CVPixelBufferUnlockBaseAddress(&buf, flags);
    }
    Ok(buf)
}
