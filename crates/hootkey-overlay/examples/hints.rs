// SPDX-License-Identifier: GPL-3.0-or-later
//! A visual check of the overlay: Windows' for M1 step 4, the Mac's for M3
//! step 4.
//!
//!   hints [per monitor] [warm]   (default 200, no warm-up)
//!
//! Puts a grid of hints on every monitor, labelled with the ten default keys
//! as the keyboard layout prints them, and prints how long each show took to
//! reach the compositor (the window server, on the Mac). It shows them,
//! hides them, and shows them again, so a cold and a warm show can be
//! compared. Then it narrows as if one, then two keys of a label had been
//! typed, and hides everything. `warm` first makes every label text's glyphs
//! (1 to 3 keys) at startup. The hints are click-through and never take
//! focus. On the Mac it needs no permission.

#![allow(
    unsafe_code,
    reason = "reading Core Foundation's run loop mode, on the Mac"
)]

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("this example needs Windows or macOS");
}

#[cfg(target_os = "macos")]
fn main() {
    use std::sync::mpsc::channel;
    use std::time::Instant;

    use hootkey_core::labels::assign;
    use hootkey_core::{DEFAULT_ALPHABET, Label, MonitorId, Point, Rect, Timestamp};
    use hootkey_input::KeyboardLayout;
    use hootkey_input::mac::{MacKeyboard, MacLayout};
    use hootkey_overlay::mac::{MacOverlay, monitors};
    use hootkey_overlay::{Hint, OverlayRenderer, Presented, Style, label_texts};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};

    let Some(mtm) = MainThreadMarker::new() else {
        return eprintln!("not on the main thread");
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // Waits while the run loop handles what comes in.
    let wait = |seconds: f64| {
        // SAFETY: a constant of Core Foundation's.
        let mode = unsafe { kCFRunLoopDefaultMode };
        CFRunLoop::run_in_mode(mode, seconds, false);
    };

    let args: Vec<String> = std::env::args().collect();
    let per_monitor: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
    let warm = args.get(2).is_some_and(|a| a == "warm");

    let monitors = monitors(mtm);
    for m in &monitors {
        println!(
            "{} (id {}): {}x{} px at ({}, {}) points, {:.0}%",
            m.name,
            m.id.0,
            m.size_px.0,
            m.size_px.1,
            m.origin.x,
            m.origin.y,
            m.scale * 100.0
        );
    }

    let layout = match MacKeyboard::new().and_then(|k| MacLayout::new(k.last_keyboard())) {
        Ok(l) => l,
        Err(e) => return eprintln!("keyboard layout: {e}"),
    };
    let glyph = |k| {
        layout
            .label(k)
            .and_then(|c: char| c.to_uppercase().next())
            .unwrap_or('?')
    };

    let (tx, rx) = channel::<Presented>();
    let mut overlay = MacOverlay::new(mtm, Style::default(), Some(tx));
    if warm {
        let glyphs: Vec<char> = DEFAULT_ALPHABET.iter().map(|&k| glyph(k)).collect();
        overlay.set_warm_up(label_texts(&glyphs, 3));
    }
    let t = Instant::now();
    if let Err(e) = overlay.prepare(&monitors) {
        return eprintln!("prepare: {e}");
    }
    println!(
        "prepared in {:.0} ms ({})",
        t.elapsed().as_secs_f64() * 1000.0,
        if warm {
            "with the glyphs of 1110 label texts"
        } else {
            "no warm-up"
        }
    );

    let total = per_monitor * monitors.len();
    let Ok(labels) = assign(total, &DEFAULT_ALPHABET) else {
        return eprintln!("too many hints for the alphabet");
    };

    // A grid of element-sized targets per monitor.
    let mut shows: Vec<(MonitorId, Vec<Hint>)> = Vec::new();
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

    let show = |overlay: &mut MacOverlay, round: &str| {
        let started = Timestamp::now();
        for (id, hints) in &shows {
            if let Err(e) = overlay.show(*id, hints) {
                eprintln!("show: {e}");
            }
        }
        for p in rx.try_iter() {
            println!(
                "{round} show, monitor {}: handed to the window server {:.1} ms after the show call",
                p.monitor.0,
                p.at.duration_since(started).as_secs_f64() * 1000.0
            );
        }
    };
    show(&mut overlay, "first");
    wait(3.0);
    overlay.hide_all();
    wait(1.0);
    show(&mut overlay, "second");
    wait(2.0);

    // Narrow towards the last label, which is among the longest.
    let Some(last) = labels.last() else { return };
    for n in 1..last.keys().len() {
        let typed = &last.keys()[..n];
        println!(
            "typed {:?}",
            typed.iter().map(|&k| glyph(k)).collect::<String>()
        );
        let _ = overlay.filter(typed);
        wait(2.0);
    }
    overlay.hide_all();
    wait(0.5);
    println!("hidden");
}

#[cfg(windows)]
fn main() {
    use std::sync::mpsc::channel;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use hootkey_core::labels::assign;
    use hootkey_core::{DEFAULT_ALPHABET, Label, MonitorId, Point, Rect, Timestamp};
    use hootkey_input::KeyboardLayout;
    use hootkey_input::win::WinLayout;
    use hootkey_overlay::win::{Style, WinOverlay, monitors, set_dpi_aware};
    use hootkey_overlay::{Hint, OverlayRenderer, Presented, label_texts};

    set_dpi_aware();
    let args: Vec<String> = std::env::args().collect();
    let per_monitor: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
    let warm = args.get(2).is_some_and(|a| a == "warm");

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

    let layout = WinLayout::foreground();
    let glyph = |k| {
        layout
            .label(k)
            .and_then(|c: char| c.to_uppercase().next())
            .unwrap_or('?')
    };

    let (tx, rx) = channel::<Presented>();
    let mut overlay = WinOverlay::new(Style::default(), Some(tx));
    if warm {
        let glyphs: Vec<char> = DEFAULT_ALPHABET.iter().map(|&k| glyph(k)).collect();
        overlay.set_warm_up(label_texts(&glyphs, 3));
    }
    let t = Instant::now();
    if let Err(e) = overlay.prepare(&monitors) {
        return eprintln!("prepare: {e}");
    }
    println!(
        "prepared in {:.0} ms ({})",
        t.elapsed().as_secs_f64() * 1000.0,
        if warm {
            "with warm-up of 1110 label texts"
        } else {
            "no warm-up"
        }
    );

    let total = per_monitor * monitors.len();
    let Ok(labels) = assign(total, &DEFAULT_ALPHABET) else {
        return eprintln!("too many hints for the alphabet");
    };

    // A grid of element-sized targets per monitor.
    let mut shows: Vec<(MonitorId, Vec<Hint>)> = Vec::new();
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

    let show = |overlay: &mut WinOverlay, round: &str| {
        let started = Timestamp::now();
        for (id, hints) in &shows {
            if let Err(e) = overlay.show(*id, hints) {
                eprintln!("show: {e}");
            }
        }
        for _ in 0..shows.len() {
            if let Ok(p) = rx.recv_timeout(Duration::from_secs(2)) {
                if !p.drawn {
                    println!("{round} show, monitor {}: couldn't be drawn", p.monitor.0);
                    continue;
                }
                println!(
                    "{round} show, monitor {}: handed to the compositor {:.1} ms after the show call",
                    p.monitor.0,
                    p.at.duration_since(started).as_secs_f64() * 1000.0
                );
            }
        }
    };
    show(&mut overlay, "first");
    sleep(Duration::from_secs(3));
    overlay.hide_all();
    sleep(Duration::from_secs(1));
    show(&mut overlay, "second");
    sleep(Duration::from_secs(2));

    // Narrow towards the last label, which is among the longest.
    let Some(last) = labels.last() else { return };
    for n in 1..last.keys().len() {
        let typed = &last.keys()[..n];
        println!(
            "typed {:?}",
            typed.iter().map(|&k| glyph(k)).collect::<String>()
        );
        let _ = overlay.filter(typed);
        sleep(Duration::from_secs(2));
    }
    overlay.hide_all();
    sleep(Duration::from_millis(500));
    println!("hidden");
}
