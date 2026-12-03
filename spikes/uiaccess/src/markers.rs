// SPDX-License-Identifier: GPL-3.0-or-later
//! The marker grid the overlay draws, and whether markers can be seen.
//!
//! Each monitor gets an opaque magenta square of `SIZE` px every `PITCH`
//! px. A marker counts as seen when the screen's pixel at its centre is
//! magenta. Only that yes or no leaves this module: pixels are read into
//! memory, compared and dropped, never saved.

use std::ffi::c_void;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject,
};

pub const PITCH: i32 = 64;
pub const SIZE: i32 = 8;
pub const OFFSET: i32 = 28;
/// Opaque magenta, premultiplied BGRA as a little-endian u32.
pub const MAGENTA: u32 = 0xFF_FF_00_FF;
/// Opaque green, for outlines.
pub const GREEN: u32 = 0xFF_00_FF_00;

/// The centres of the markers of the monitors in `monitors` that lie in
/// `area`, in screen pixels.
pub fn centres_in(monitors: &[RECT], area: &RECT) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for m in monitors {
        let mut y = m.top + OFFSET + SIZE / 2;
        while y < m.bottom {
            if y >= area.top && y < area.bottom {
                let mut x = m.left + OFFSET + SIZE / 2;
                while x < m.right {
                    if x >= area.left && x < area.right {
                        out.push((x, y));
                    }
                    x += PITCH;
                }
            }
            y += PITCH;
        }
    }
    out
}

fn is_magenta(bgra: u32) -> bool {
    let b = bgra & 0xFF;
    let g = (bgra >> 8) & 0xFF;
    let r = (bgra >> 16) & 0xFF;
    r > 230 && b > 230 && g < 30
}

/// How many of `points` show magenta on screen now: (points, magenta).
/// One `BitBlt` of the points' bounding box from the screen.
pub fn seen(points: &[(i32, i32)]) -> Result<(usize, usize), String> {
    if points.is_empty() {
        return Ok((0, 0));
    }
    let left = points.iter().map(|p| p.0).min().unwrap_or(0);
    let top = points.iter().map(|p| p.1).min().unwrap_or(0);
    let right = points.iter().map(|p| p.0).max().unwrap_or(0) + 1;
    let bottom = points.iter().map(|p| p.1).max().unwrap_or(0) + 1;
    let (w, h) = (right - left, bottom - top);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: GDI objects made, used and released in this block; the DIB's
    // memory is read only while the bitmap lives, within its w × h pixels.
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let result = match dib {
            Ok(dib) => {
                let old = SelectObject(mem, HGDIOBJ(dib.0));
                let blt = BitBlt(mem, 0, 0, w, h, Some(screen), left, top, SRCCOPY | CAPTUREBLT);
                let counted = blt.map_err(|e| format!("BitBlt {:#x}", e.code().0)).map(|()| {
                    let px = std::slice::from_raw_parts(bits.cast::<u32>(), (w * h) as usize);
                    let magenta = points
                        .iter()
                        .filter(|&&(x, y)| is_magenta(px[((y - top) * w + (x - left)) as usize]))
                        .count();
                    (points.len(), magenta)
                });
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(dib.0));
                counted
            }
            Err(e) => Err(format!("CreateDIBSection {:#x}", e.code().0)),
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        result
    }
}
