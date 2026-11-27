// SPDX-License-Identifier: GPL-3.0-or-later
//! What is on the screen, from the window server, and the processes behind
//! it. None of this needs a permission: window titles would.

use std::ffi::c_void;
use std::sync::OnceLock;

use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::visibility::visible_windows;
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGGetActiveDisplayList, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};

#[derive(Clone, Debug)]
pub struct Window {
    /// The window server's number for it.
    pub id: u32,
    pub pid: i32,
    pub app: String,
    /// 0 for normal windows, higher for menus, the Dock, the menu bar, ...
    pub layer: i32,
    pub rect: ScreenRect,
    /// Some of it can be seen. Only normal windows cover each other here:
    /// the system keeps see-through windows as large as the screen above.
    pub visible: bool,
}

fn number(d: &CFDictionary<CFString, CFType>, key: &'static str) -> Option<f64> {
    d.get(&CFString::from_static_str(key))?
        .downcast_ref::<CFNumber>()?
        .as_f64()
}

/// On-screen windows of other processes, topmost first, without the desktop.
pub fn windows() -> Vec<Window> {
    let option =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(option, 0) else {
        return Vec::new();
    };
    // SAFETY: the call documents an array of dictionaries with CFString keys.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(list) };
    let me = std::process::id() as i32;
    let mut windows = Vec::new();
    for d in list.iter() {
        let (Some(id), Some(pid), Some(layer)) = (
            number(&d, "kCGWindowNumber"),
            number(&d, "kCGWindowOwnerPID"),
            number(&d, "kCGWindowLayer"),
        ) else {
            continue;
        };
        let pid = pid as i32;
        if pid == me || number(&d, "kCGWindowAlpha") == Some(0.0) {
            continue;
        }
        let Some(bounds) = d.get(&CFString::from_static_str("kCGWindowBounds")) else {
            continue;
        };
        let Some(bounds) = bounds.downcast_ref::<CFDictionary>() else {
            continue;
        };
        // SAFETY: the bounds are documented as a dictionary that
        // CGRectMakeWithDictionaryRepresentation reads: CFString keys.
        let bounds =
            unsafe { &*std::ptr::from_ref(bounds).cast::<CFDictionary<CFString, CFType>>() };
        let edge = |key| number(bounds, key).unwrap_or(0.0);
        let (x, y) = (edge("X"), edge("Y"));
        windows.push(Window {
            id: id as u32,
            pid,
            app: executable(pid),
            layer: layer as i32,
            rect: ScreenRect::new(
                x.round() as i32,
                y.round() as i32,
                (x + edge("Width")).round() as i32,
                (y + edge("Height")).round() as i32,
            ),
            visible: true,
        });
    }
    let normal: Vec<usize> = (0..windows.len())
        .filter(|&i| windows[i].layer == 0)
        .collect();
    let rects: Vec<ScreenRect> = normal.iter().map(|&i| windows[i].rect).collect();
    for (&i, visible) in normal.iter().zip(visible_windows(&rects, &displays())) {
        windows[i].visible = visible;
    }
    windows
}

pub fn displays() -> Vec<ScreenRect> {
    let mut ids: [CGDirectDisplayID; 16] = [0; 16];
    let mut count = 0;
    // SAFETY: there is room for the 16 ids asked for, and `count` outlives
    // the call.
    unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut count) };
    ids[..count as usize]
        .iter()
        .map(|&id| {
            let b = CGDisplayBounds(id);
            crate::ax::rect(b.origin, b.size)
        })
        .collect()
}

/// The executable's file name, which is all the spike says about an app.
pub fn executable(pid: i32) -> String {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast::<c_void>(),
            buffer.len() as u32,
        )
    };
    let path = String::from_utf8_lossy(&buffer[..len.max(0) as usize]);
    match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => format!("pid {pid}"),
    }
}

/// User and system CPU time `pid` has used, in ms.
pub fn cpu_ms(pid: i32) -> Option<f64> {
    // SAFETY: rusage_info_v2 is plain data, for which zeroes are valid.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the flavour matches the struct, which outlives the call.
    let status =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, (&raw mut info).cast()) };
    // Mach ticks, not nanoseconds, on Apple silicon.
    (status == 0).then(|| (info.ri_user_time + info.ri_system_time) as f64 * ns_per_tick() / 1e6)
}

#[allow(
    deprecated,
    reason = "libc points to the mach2 crate, not worth it for one call"
)]
fn ns_per_tick() -> f64 {
    static RATIO: OnceLock<f64> = OnceLock::new();
    *RATIO.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `info` outlives the call.
        unsafe {
            libc::mach_timebase_info(&raw mut info);
        }
        f64::from(info.numer) / f64::from(info.denom.max(1))
    })
}

/// Every process, ours and the system's.
pub fn processes() -> Vec<i32> {
    let mut pids = vec![0i32; 8192];
    let bytes = (pids.len() * size_of::<i32>()) as i32;
    // SAFETY: the buffer is as long as the length passed.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast::<c_void>(), bytes) };
    pids.truncate(count.max(0) as usize);
    pids
}
