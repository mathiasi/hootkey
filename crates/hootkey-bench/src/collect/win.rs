// SPDX-License-Identifier: GPL-3.0-or-later
//! Taking a corpus run on Windows: list the windows a hint could be on,
//! walk the visible ones with Hootkey's query, then read each monitor's
//! pixels through GDI (no Direct3D device). Sends no input and changes no
//! window.

#![allow(unsafe_code, reason = "Win32 monitor and GDI calls")]

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::visibility::visible_windows;
use hootkey_a11y::win::inspect::{self, Com, WalkError, Walker};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, ROP_CODE, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::BOOL;

use super::{Monitor, Walked};
use crate::coco::Dataset;
use crate::image::Bgra;

#[derive(Clone, Debug)]
pub struct Options {
    pub label: String,
    pub timeout_ms: u64,
    /// Rounds over every window. Chromium and Electron return a skeleton to
    /// the first query (D-013), so at least two.
    pub walks: usize,
}

fn dpi_aware() {
    // SAFETY: plain call, before any window or UIA object exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Every monitor, left to right.
fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        // SAFETY: lp is the &mut Vec passed below, alive for the call.
        let all = unsafe { &mut *(lp.0 as *mut Vec<HMONITOR>) };
        all.push(m);
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only uses `handles` during the call.
    let _ =
        unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut handles as isize)) };
    let mut out: Vec<Monitor> = handles
        .into_iter()
        .filter_map(|h| {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: cbSize is set; a valid out-pointer.
            if !unsafe { GetMonitorInfoW(h, &mut info) }.as_bool() {
                return None;
            }
            let (mut x, mut y) = (96u32, 96u32);
            // SAFETY: out-pointers valid for the call.
            let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
            let r = info.rcMonitor;
            Some(Monitor {
                rect: ScreenRect::new(r.left, r.top, r.right, r.bottom),
                dpi: x,
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            })
        })
        .collect();
    out.sort_by_key(|m| (m.rect.left, m.rect.top));
    out
}

/// A monitor's pixels, BGRA, top row first. The process is per-monitor DPI
/// aware (v2), so the screen DC is in physical pixels.
fn capture(r: ScreenRect) -> Result<Bgra, String> {
    let (w, h) = (r.width() as i32, r.height() as i32);
    let mut px = vec![0u8; (w as usize) * (h as usize) * 4];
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
            Some(px.as_mut_ptr().cast()),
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
    // GDI leaves alpha at 0.
    for p in px.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    Ok(Bgra {
        w: w as usize,
        h: h as usize,
        px,
    })
}

/// The visible windows, topmost first.
fn visible(monitors: &[Monitor]) -> Vec<inspect::Window> {
    let listed = inspect::windows();
    let rects: Vec<ScreenRect> = listed.iter().map(|w| w.rect).collect();
    let mons: Vec<ScreenRect> = monitors.iter().map(|m| m.rect).collect();
    let shown = visible_windows(&rects, &mons);
    listed
        .into_iter()
        .zip(shown)
        .filter_map(|(w, v)| v.then_some(w))
        .collect()
}

/// One run: the annotations and each monitor's pixels.
pub fn take(opts: &Options) -> Result<(Dataset, Vec<Bgra>), String> {
    dpi_aware();
    let _com = Com::start()?;
    let walker = Walker::new(
        Duration::from_millis(500),
        Duration::from_millis(opts.timeout_ms),
    )?;
    let monitors = monitors();
    let shown = visible(&monitors);
    eprintln!(
        "{} monitors, {} visible windows",
        monitors.len(),
        shown.len()
    );
    let mut walked: Vec<Walked> = shown
        .iter()
        .map(|w| Walked {
            exe: w.exe.clone(),
            class: w.class.clone(),
            rect: w.rect,
            foreground: w.foreground,
            outcome: "ok".into(),
            elements: Vec::new(),
            control_types: Vec::new(),
            roles: Vec::new(),
        })
        .collect();
    for round in 0..opts.walks.max(1) {
        let t = Instant::now();
        for (w, out) in shown.iter().zip(walked.iter_mut()) {
            if w.hung {
                out.outcome = "hung".into();
                continue;
            }
            match walker.walk(w.key) {
                // The newest walk that worked, as Hootkey keeps it.
                Ok(raw) => {
                    (out.elements, out.control_types) = raw.into_iter().unzip();
                    out.outcome = "ok".into();
                }
                Err(WalkError::Timeout) => out.outcome = "timeout".into(),
                Err(WalkError::Failed(_)) => out.outcome = "failed".into(),
            }
        }
        eprintln!(
            "walk round {round}: {:.0} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    let t = Instant::now();
    let shots = monitors
        .iter()
        .map(|m| capture(m.rect))
        .collect::<Result<Vec<_>, _>>()?;
    eprintln!("screenshots: {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    let after = visible(&monitors);
    let same = after.len() == shown.len()
        && after
            .iter()
            .zip(&shown)
            .all(|(a, b)| a.key == b.key && a.rect == b.rect);
    let unix_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let ds = super::dataset(&opts.label, unix_time, !same, &monitors, &walked);
    Ok((ds, shots))
}
