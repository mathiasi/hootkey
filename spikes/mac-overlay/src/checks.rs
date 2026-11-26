// SPDX-License-Identifier: GPL-3.0-or-later
//! The pass/fail checks that need no hands, the idle cost, the cold show, and
//! a loop to look at.

use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::clock;
use crate::observer::Observer;
use crate::run::{markers, seen, trigger};
use crate::stage::{self, Display, Kind, Mode};

/// Clicks go through, and the menu bar and the Dock can be covered.
pub fn checks() -> Result<(), String> {
    for kind in [Kind::Layers, Kind::Metal] {
        let displays = stage::build(kind, Mode::Always, 300)?;
        sleep(Duration::from_millis(500));
        let marks = markers(&displays);
        let mut hints = displays
            .iter()
            .map(|d| crate::hints::layout(300, d.w, d.h, 1))
            .collect::<Vec<_>>();
        // One hint right in the middle, where the check looks: a panel is
        // only hit where something is drawn.
        for (d, h) in displays.iter().zip(&mut hints) {
            if let Some(first) = h.first_mut() {
                first.x = d.w / 2.0 - 6.0;
                first.y = d.h / 2.0 - 9.0;
            }
        }
        stage::with(move |s, _| s.show(&hints, &marks, 0, 0))?;
        sleep(Duration::from_millis(300));
        let through = stage::with(|s, mtm| s.hits(mtm))?;
        stage::with(|s, _| s.take_mouse(true))?;
        sleep(Duration::from_millis(300));
        let control = stage::with(|s, mtm| s.hits(mtm))?;
        stage::with(|s, _| s.take_mouse(false))?;
        stage::with(|s, _| s.hide())?;
        for (d, (through, control)) in displays.iter().zip(through.into_iter().zip(control)) {
            println!(
                "{} {}: clicks go through: {} (control, panel taking the mouse: {})",
                kind.name(),
                d.name,
                !through,
                if control {
                    "seen as ours"
                } else {
                    "NOT seen, so this proves nothing"
                }
            );
        }
        for (what, at) in [
            ("menu bar", menu_bar as fn(&Display) -> (f64, f64)),
            ("Dock", dock),
        ] {
            let marks: Vec<_> = displays.iter().map(at).collect();
            let observer = Observer::start(&displays, &marks)?;
            sleep(Duration::from_millis(500));
            let mut triggers = Vec::new();
            for i in 0..6 {
                triggers.push(trigger(&displays, &marks, 300, i)?);
                sleep(Duration::from_millis(400));
            }
            for (d, display) in displays.iter().enumerate() {
                let record = observer.records[d]
                    .lock()
                    .map_err(|_| "the observer panicked")?;
                let found = triggers
                    .iter()
                    .filter(|t| seen(&record, t, t.t0 + 400_000_000).0.is_some())
                    .count();
                println!(
                    "{} {}: over the {what}: marker seen in {found} of {} shows",
                    kind.name(),
                    display.name,
                    triggers.len()
                );
            }
        }
    }
    Ok(())
}

/// In the middle of the menu bar.
fn menu_bar(d: &Display) -> (f64, f64) {
    (d.w / 2.0, 6.0)
}

/// At the bottom, in the middle: on the Dock if it is there and shown.
fn dock(d: &Display) -> (f64, f64) {
    (d.w / 2.0, d.h - d.dock_h.max(40.0) / 2.0)
}

struct Cost {
    cpu: f64,
    wakeups: f64,
    server: f64,
    footprint: f64,
}

fn cost(seconds: u64) -> Cost {
    let (before, server) = (clock::usage(), clock::window_server_ms());
    let start = Instant::now();
    sleep(Duration::from_secs(seconds));
    let took = start.elapsed().as_secs_f64();
    let (after, server_after) = (clock::usage(), clock::window_server_ms());
    let server = server.zip(server_after).map_or(f64::NAN, |(a, b)| {
        (b.saturating_sub(a)) as f64 / took / 10.0
    });
    Cost {
        cpu: (after.cpu_ns - before.cpu_ns) as f64 / took / 1e7,
        wakeups: (after.wakeups - before.wakeups) as f64 / took,
        server,
        footprint: after.footprint as f64 / 1e6,
    }
}

fn report(what: &str, c: &Cost) {
    println!(
        "  {what}: {:.2}% of a core, {:.1} wakeups/s, {:.0} MB, WindowServer {:.1}% of a core",
        c.cpu, c.wakeups, c.footprint, c.server
    );
}

/// What it costs to be there, empty, and with hints up.
pub fn idle(kind: Kind) -> Result<(), String> {
    println!("\nidle, {}", kind.name());
    report("before any panel, 30 s", &cost(30));
    let displays = stage::build(kind, Mode::Always, 300)?;
    let marks = markers(&displays);
    let hints = displays
        .iter()
        .map(|d| crate::hints::layout(300, d.w, d.h, 1))
        .collect::<Vec<_>>();
    let again = (hints.clone(), marks.clone());
    stage::with(move |s, _| s.show(&hints, &marks, 0, 0))?;
    sleep(Duration::from_secs(1));
    stage::with(|s, _| s.hide())?;
    sleep(Duration::from_secs(2));
    report("empty, after one show, 60 s", &cost(60));
    stage::with(move |s, _| s.show(&again.0, &again.1, 0, 1))?;
    report("300 hints up, 30 s", &cost(30));
    stage::with(|s, _| s.hide())?;
    // Does the animated square really keep the window server composing?
    let hot = stage::Extra {
        hot: true,
        unsynced: false,
    };
    stage::build_with(kind, Mode::Always, 300, hot)?;
    sleep(Duration::from_secs(2));
    report("empty, with a display kept busy, 30 s", &cost(30));
    Ok(())
}

/// The first show after a long rest, then three warm ones.
pub fn cold(kind: Kind, minutes: u64) -> Result<(), String> {
    let displays = stage::build(kind, Mode::Always, 300)?;
    let marks = markers(&displays);
    trigger(&displays, &marks, 300, 0)?;
    println!("resting for {minutes} minutes");
    sleep(Duration::from_secs(minutes * 60));
    // Capture keeps the display busy, so it starts only now.
    let observer = Observer::start(&displays, &marks)?;
    sleep(Duration::from_millis(300));
    let mut triggers = Vec::new();
    for i in 1..5 {
        triggers.push(trigger(&displays, &marks, 300, i)?);
        sleep(Duration::from_millis(600));
    }
    for (d, display) in displays.iter().enumerate() {
        let record = observer.records[d]
            .lock()
            .map_err(|_| "the observer panicked")?;
        let t2: Vec<String> = triggers
            .iter()
            .map(|t| {
                seen(&record, t, t.t0 + 700_000_000)
                    .0
                    .map_or("missed".into(), |at| {
                        format!("{:.1}", (at - t.t0) as f64 / 1e6)
                    })
            })
            .collect();
        println!("{}: t2 cold then warm, ms: {}", display.name, t2.join(", "));
    }
    Ok(())
}

/// Two seconds up, one second away, to look at: menus, Spaces, Mission
/// Control, full screen, plugging displays.
pub fn show(kind: Kind, mode: Mode, seconds: u64) -> Result<(), String> {
    let mut displays = stage::build(kind, mode, 300)?;
    println!("{} {} for {seconds} s", kind.name(), mode.name());
    let start = Instant::now();
    let mut front = stage::on_main(|_| stage::front())?;
    let mut i = 0;
    while start.elapsed() < Duration::from_secs(seconds) {
        let connected = stage::displays()?;
        let same = connected.len() == displays.len()
            && connected
                .iter()
                .zip(&displays)
                .all(|(a, b)| a.id == b.id && a.w == b.w && a.h == b.h);
        if !same {
            println!(
                "{:.1} s: displays changed to {}",
                start.elapsed().as_secs_f64(),
                connected.len()
            );
            displays = stage::build(kind, mode, 300)?;
        }
        let marks = markers(&displays);
        let hints = displays
            .iter()
            .map(|d| crate::hints::layout(300, d.w, d.h, i))
            .collect::<Vec<_>>();
        stage::with(move |s, _| s.show(&hints, &marks, 0, i))?;
        sleep(Duration::from_secs(2));
        stage::with(|s, _| s.hide())?;
        sleep(Duration::from_secs(1));
        let now = stage::on_main(|_| stage::front())?;
        if now != front {
            println!(
                "{:.1} s: the app in front changed from {} to {}",
                start.elapsed().as_secs_f64(),
                clock::executable(front),
                clock::executable(now)
            );
            front = now;
        }
        i += 1;
    }
    Ok(())
}
