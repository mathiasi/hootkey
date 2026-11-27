// SPDX-License-Identifier: GPL-3.0-or-later
//! Where clicks land: enigo 0.6.1, and plain CGEvents, on 20 points of every
//! display, as Spike A did on Windows.

use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::Duration;

use enigo::{Button, Coordinate, Direction, Enigo, Mouse, Settings};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGEvent, CGEventTapLocation, CGEventType,
    CGGetActiveDisplayList, CGMouseButton,
};

use crate::ui::{self, Clicks};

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
                if let Some(&(cx, cy)) = got.first() {
                    let off = (cx - x).abs().max((cy - y).abs());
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
