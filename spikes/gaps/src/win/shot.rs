// SPDX-License-Identifier: GPL-3.0-or-later
//! A monitor's pixels, through GDI: no Direct3D device. The process is per-
//! monitor DPI aware (v2), so the screen DC is in physical pixels.

use hootkey_a11y::geom::ScreenRect;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ROP_CODE,
    ReleaseDC, SRCCOPY, SelectObject,
};

/// BGRA, top row first.
pub fn capture(r: ScreenRect) -> Result<Vec<u8>, String> {
    let (w, h) = (r.width() as i32, r.height() as i32);
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    // SAFETY: GDI objects made here are released before returning; the
    // buffer is as large as the bitmap header says.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("GetDC failed".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let blt = BitBlt(
            mem,
            0,
            0,
            w,
            h,
            Some(screen),
            r.left,
            r.top,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        );
        SelectObject(mem, old);
        let mut info = BITMAPINFO {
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
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(out.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        blt.map_err(|e| format!("BitBlt: {e}"))?;
        if lines != h {
            return Err(format!("GetDIBits read {lines} of {h} lines"));
        }
    }
    Ok(out)
}
