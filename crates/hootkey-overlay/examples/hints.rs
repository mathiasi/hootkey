// SPDX-License-Identifier: GPL-3.0-or-later
//! A visual check of the Windows overlay, for M1 step 4.
//!
//!   hints [per monitor]   (default 200)
//!
//! Puts a grid of hints on every monitor, labelled with the ten default keys
//! as the foreground window's keyboard layout prints them. After 4 s it
//! narrows as if the first key of one label had been typed, after 3 s more
//! the second key, then hides everything. It prints how long each show took
//! to reach the compositor. The hints are click-through and never take focus.

#[cfg(not(windows))]
fn main() {
    eprintln!("this example needs Windows");
}

#[cfg(windows)]
fn main() {
    use std::sync::mpsc::channel;
    use std::thread::sleep;
    use std::time::Duration;

    use hootkey_core::labels::assign;
    use hootkey_core::{DEFAULT_ALPHABET, Label, Point, Rect, Timestamp};
    use hootkey_input::KeyboardLayout;
    use hootkey_input::win::WinLayout;
    use hootkey_overlay::OverlayRenderer;
    use hootkey_overlay::win::{Style, WinOverlay, monitors};
    use hootkey_overlay::{Hint, Presented};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };

    // SAFETY: plain call before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let per_monitor: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);

    let monitors = match monitors() {
        Ok(m) => m,
        Err(e) => return eprintln!("monitors: {e}"),
    };
    for m in &monitors {
        println!(
            "{} (id {}): {}x{} at ({}, {}), {:.0}%",
            m.name,
            m.id.0,
            m.size_px.0,
            m.size_px.1,
            m.origin.x,
            m.origin.y,
            m.scale * 100.0
        );
    }

    let (tx, rx) = channel::<Presented>();
    let mut overlay = WinOverlay::new(Style::default(), Some(tx));
    if let Err(e) = overlay.prepare(&monitors) {
        return eprintln!("prepare: {e}");
    }

    let layout = WinLayout::foreground();
    let glyph = |k| {
        layout
            .label(k)
            .and_then(|c: char| c.to_uppercase().next())
            .unwrap_or('?')
    };
    let total = per_monitor * monitors.len();
    let Ok(labels) = assign(total, &DEFAULT_ALPHABET) else {
        return eprintln!("too many hints for the alphabet");
    };

    // A grid of element-sized targets per monitor.
    let mut shows = Vec::new();
    let mut next = labels.iter();
    for m in &monitors {
        let cols = 20usize;
        let rows = per_monitor.div_ceil(cols).max(1);
        let (cw, rh) = (m.size_px.0 / cols as u32, m.size_px.1 / rows as u32);
        let mut hints = Vec::new();
        for i in 0..per_monitor {
            let Some(label) = next.next() else { break };
            let mut glyphs = ['?'; Label::MAX_LEN];
            for (g, &k) in glyphs.iter_mut().zip(label.keys()) {
                *g = glyph(k);
            }
            let (c, r) = ((i % cols) as u32, (i / cols) as u32);
            let target = Rect::new(
                (c * cw + cw / 4) as i32,
                (r * rh + rh / 4) as i32,
                cw / 2,
                rh / 2,
            );
            hints.push(Hint {
                label: *label,
                glyphs,
                anchor: Point::new(target.x, target.y),
                target,
            });
        }
        shows.push((m.id, hints));
    }

    let started = Timestamp::now();
    for (id, hints) in &shows {
        if let Err(e) = overlay.show(*id, hints) {
            eprintln!("show: {e}");
        }
    }
    for _ in 0..shows.len() {
        if let Ok(p) = rx.recv_timeout(Duration::from_secs(2)) {
            println!(
                "monitor {}: handed to the compositor {:.1} ms after the first show call",
                p.monitor.0,
                p.at.duration_since(started).as_secs_f64() * 1000.0
            );
        }
    }

    sleep(Duration::from_secs(4));
    // Narrow towards the last label, which is among the longest.
    let Some(last) = labels.last() else { return };
    for n in 1..last.keys().len() {
        let typed = &last.keys()[..n];
        println!(
            "typed {:?}",
            typed.iter().map(|&k| glyph(k)).collect::<String>()
        );
        let _ = overlay.filter(typed);
        sleep(Duration::from_secs(3));
    }
    overlay.hide_all();
    sleep(Duration::from_millis(500));
    println!("hidden");
}
