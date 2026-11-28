// SPDX-License-Identifier: GPL-3.0-or-later
//! Where clicks land: enigo 0.6.1, and plain CGEvents, on 20 points of every
//! display, as Spike A did on Windows.

use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;

use enigo::{Button, Coordinate, Direction, Enigo, Mouse, Settings};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventType, CGGetActiveDisplayList, CGMouseButton,
};

use crate::ui::{self, Click, Clicks};

/// Kept away from the corners, which may be hot corners (Mission Control,
/// Lock Screen, ...).
const INSET: f64 = 8.0;

fn displays() -> Vec<(f64, f64, f64, f64)> {
    let mut ids: [CGDirectDisplayID; 16] = [0; 16];
    let mut count = 0;
    // SAFETY: there is room for the 16 ids asked for.
    unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut count) };
    ids[..count as usize]
        .iter()
        .map(|&id| {
            let b = CGDisplayBounds(id);
            (b.origin.x, b.origin.y, b.size.width, b.size.height)
        })
        .collect()
}

/// 5 × 4 points, from near one corner to near the other.
fn points(d: (f64, f64, f64, f64)) -> Vec<(f64, f64)> {
    let (x, y, w, h) = d;
    let mut out = Vec::new();
    for row in 0..4 {
        for col in 0..5 {
            out.push((
                (x + INSET + (w - 2.0 * INSET - 1.0) * f64::from(col) / 4.0).round(),
                (y + INSET + (h - 2.0 * INSET - 1.0) * f64::from(row) / 3.0).round(),
            ));
        }
    }
    out
}

fn cg_click(x: f64, y: f64) {
    let at = CGPoint { x, y };
    for kind in [
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseUp,
    ] {
        if let Some(e) = CGEvent::new_mouse_event(None, kind, at, CGMouseButton::Left) {
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
        }
        sleep(Duration::from_millis(15));
    }
}

pub fn run() -> Result<(), String> {
    let clicks: Clicks = Arc::new(Mutex::new(Vec::new()));
    let inner = clicks.clone();
    ui::on_main(move |mtm| ui::open_targets(mtm, inner))?;
    sleep(Duration::from_millis(500));
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| e.to_string())?;
    let home = enigo.location().map_err(|e| e.to_string())?;
    for method in ["enigo", "CGEvent"] {
        for (i, d) in displays().into_iter().enumerate() {
            let (mut hits, mut worst, mut extra) = (0, 0.0f64, 0);
            let targets = points(d);
            for &(x, y) in &targets {
                if let Ok(mut c) = clicks.lock() {
                    c.clear();
                }
                if method == "enigo" {
                    enigo
                        .move_mouse(x as i32, y as i32, Coordinate::Abs)
                        .map_err(|e| e.to_string())?;
                    sleep(Duration::from_millis(20));
                    enigo
                        .button(Button::Left, Direction::Click)
                        .map_err(|e| e.to_string())?;
                } else {
                    cg_click(x, y);
                }
                sleep(Duration::from_millis(120));
                let got = clicks.lock().map(|c| c.clone()).unwrap_or_default();
                extra += got.len().saturating_sub(1);
                if let Some(c) = got.first() {
                    let off = (c.x - x).abs().max((c.y - y).abs());
                    worst = worst.max(off);
                    // A 3 × 3 point target around the point.
                    hits += usize::from(off <= 1.0);
                }
            }
            println!(
                "{method}, display {i} ({}x{} at {},{}): {hits} of {} hit, worst {worst:.1} pt off, \
                 {extra} extra clicks",
                d.2,
                d.3,
                d.0,
                d.1,
                targets.len()
            );
        }
    }
    let _ = enigo.move_mouse(home.0, home.1, Coordinate::Abs);
    ui::on_main(ui::close_targets)?;
    Ok(())
}

/// `NSEventModifierFlagControl`.
const CONTROL: usize = 1 << 18;

/// M3 step 3: hootkey-input's `MacInjector` on the 20 points of every
/// display, each point with one action, so that no click can count as part
/// of another's double click: left, right and double click, and move.
/// Then: a click with ⌃ held must arrive without ⌃ (macOS would make a
/// ⌃-click a right click), and a click 200 points from one 0.1 s before
/// must count as a single click.
pub fn crate_run() -> Result<(), String> {
    use hootkey_core::GlobalPoint;
    use hootkey_input::mac::MacInjector;
    use hootkey_input::{InputInjector, MouseButton};

    let clicks: Clicks = Arc::new(Mutex::new(Vec::new()));
    let inner = clicks.clone();
    ui::on_main(move |mtm| ui::open_targets(mtm, inner))?;
    sleep(Duration::from_millis(500));
    let take = || {
        clicks
            .lock()
            .map(|mut c| std::mem::take(&mut *c))
            .unwrap_or_default()
    };
    let mut mouse = MacInjector::new().map_err(|e| e.to_string())?;
    let home = mouse.cursor().map_err(|e| e.to_string())?;
    let go = |mouse: &mut MacInjector, x: f64, y: f64| {
        mouse
            .move_to(GlobalPoint::new(x, y))
            .map_err(|e| e.to_string())
    };
    let near = |c: &Click, x: f64, y: f64| (c.x - x).abs().max((c.y - y).abs()) <= 1.0;
    const ACTIONS: [&str; 4] = ["left click", "right click", "double click", "move"];
    let mut failed = 0;
    for (i, d) in displays().into_iter().enumerate() {
        let mut ok = [0usize; 4];
        let mut tried = [0usize; 4];
        for (n, &(x, y)) in points(d).iter().enumerate() {
            let action = n % 4;
            take();
            go(&mut mouse, x, y)?;
            sleep(Duration::from_millis(20));
            let done = match action {
                0 => mouse.click(MouseButton::Left, 1),
                1 => mouse.click(MouseButton::Right, 1),
                2 => mouse.click(MouseButton::Left, 2),
                _ => Ok(()),
            };
            done.map_err(|e| e.to_string())?;
            sleep(Duration::from_millis(150));
            let got = take();
            let at = mouse.cursor().map_err(|e| e.to_string())?;
            let pass = match action {
                0 => got.len() == 1 && !got[0].right && got[0].count == 1 && near(&got[0], x, y),
                1 => got.len() == 1 && got[0].right && near(&got[0], x, y),
                2 => {
                    got.len() == 2
                        && got.iter().all(|c| !c.right && near(c, x, y))
                        && got[0].count == 1
                        && got[1].count == 2
                }
                _ => got.is_empty() && (at.x - x).abs() <= 1.0 && (at.y - y).abs() <= 1.0,
            };
            tried[action] += 1;
            if pass {
                ok[action] += 1;
            } else {
                failed += 1;
                println!(
                    "  display {i}, {} at {x},{y}: cursor at {},{}; got {got:?}",
                    ACTIONS[action], at.x, at.y
                );
            }
        }
        let summary: Vec<String> = (0..4)
            .map(|a| format!("{} {} of {}", ACTIONS[a], ok[a], tried[a]))
            .collect();
        println!(
            "display {i} ({}x{} at {},{}): {}",
            d.2,
            d.3,
            d.0,
            d.1,
            summary.join(", ")
        );
    }

    // A click with ⌃ held, as when ⌃ picks an action on a label's last key.
    let (cx, cy) = points(displays()[0])[6];
    take();
    go(&mut mouse, cx, cy)?;
    let control = |down| {
        if let Some(e) = CGEvent::new_keyboard_event(None, 0x3B, down) {
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
        }
    };
    control(true);
    sleep(Duration::from_millis(50));
    // That ⌃ is really down, by the system's own state: otherwise a click
    // without ⌃ would prove nothing.
    let held = [
        CGEventSourceStateID::HIDSystemState,
        CGEventSourceStateID::CombinedSessionState,
    ]
    .map(|s| CGEventSource::flags_state(s).contains(CGEventFlags::MaskControl));
    let clicked = mouse.click(MouseButton::Left, 1);
    sleep(Duration::from_millis(50));
    control(false);
    clicked.map_err(|e| e.to_string())?;
    sleep(Duration::from_millis(150));
    let got = take();
    let plain = got.len() == 1 && !got[0].right && got[0].flags & CONTROL == 0;
    failed += usize::from(!plain || !held.contains(&true));
    println!(
        "with ⌃ held (down for the HID system: {}, for the session: {}): {got:?} ({})",
        held[0],
        held[1],
        if plain {
            "a plain left click"
        } else {
            "NOT plain"
        }
    );

    // Two clicks 200 points apart, 0.1 s apart: the second counts as one.
    let (ax, ay) = points(displays()[0])[5];
    let mut pair =
        |what: &str, click: &mut dyn FnMut() -> Result<(), String>| -> Result<bool, String> {
            take();
            go(&mut mouse, ax, ay)?;
            click()?;
            sleep(Duration::from_millis(100));
            go(&mut mouse, ax + 200.0, ay)?;
            click()?;
            sleep(Duration::from_millis(150));
            let got = take();
            let counts: Vec<isize> = got.iter().map(|c| c.count).collect();
            println!("two clicks 200 pt and 0.1 s apart, {what}: click counts {counts:?}");
            Ok(counts == [1, 1])
        };
    let mut fresh = MacInjector::new().map_err(|e| e.to_string())?;
    let ours = pair("through MacInjector", &mut || {
        fresh.click(MouseButton::Left, 1).map_err(|e| e.to_string())
    })?;
    failed += usize::from(!ours);
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| e.to_string())?;
    let _ = pair("through enigo alone, for comparison", &mut || {
        enigo
            .button(Button::Left, Direction::Click)
            .map_err(|e| e.to_string())
    })?;

    let _ = go(&mut mouse, home.x, home.y);
    ui::on_main(ui::close_targets)?;
    println!(
        "{}",
        if failed == 0 {
            "all passed"
        } else {
            "SOME FAILED"
        }
    );
    Ok(())
}
