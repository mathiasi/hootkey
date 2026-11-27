// SPDX-License-Identifier: GPL-3.0-or-later
//! Taking a run on Windows: list, walk every visible window, and for
//! `collect` read each monitor's pixels right after.

pub mod desk;
pub mod shot;
pub mod uia;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::visibility::visible_windows;

use crate::model::{El, Outcome, Run, VERSION, WindowWalk, arr, rect};
use uia::{Query, WalkError};

pub struct Options {
    pub label: String,
    pub timeout_ms: u64,
    /// Rounds over every window. Chromium and Electron return a skeleton
    /// to the first query (D-013), so at least two.
    pub walks: usize,
    pub screenshots: bool,
}

/// The visible windows and their rectangles, to see whether anything moved.
fn visible_now(monitors: &[ScreenRect]) -> (Vec<desk::Win>, Vec<desk::Win>) {
    let listed = desk::list();
    let rects: Vec<ScreenRect> = listed.iter().map(|w| w.rect).collect();
    let visible = visible_windows(&rects, monitors);
    let shown = listed
        .iter()
        .zip(&visible)
        .filter(|(_, v)| **v)
        .map(|(w, _)| w.clone())
        .collect();
    (listed, shown)
}

/// The run, and each monitor's BGRA pixels if asked for.
pub fn take(opts: &Options) -> Result<(Run, Vec<Vec<u8>>), String> {
    desk::dpi_aware();
    uia::com()?;
    let query = Query::new(
        Duration::from_millis(500),
        Duration::from_millis(opts.timeout_ms),
    )?;
    let monitors = desk::monitors();
    let mons: Vec<ScreenRect> = monitors.iter().map(|m| rect(m.rect)).collect();
    let (_, shown) = visible_now(&mons);
    eprintln!(
        "{} monitors, {} visible windows",
        monitors.len(),
        shown.len()
    );

    let front = desk::foreground();
    let mut windows: Vec<WindowWalk> = shown
        .iter()
        .map(|w| WindowWalk {
            exe: desk::exe_of(w.h()),
            class: desk::class_of(w.h()),
            rect: arr(&w.rect),
            foreground: Some(w.hwnd) == front,
            outcome: Outcome::Ok,
            walks: Vec::new(),
            elements: Vec::new(),
        })
        .collect();
    let all = Instant::now();
    for round in 0..opts.walks.max(1) {
        let t = Instant::now();
        for (w, out) in shown.iter().zip(windows.iter_mut()) {
            if desk::is_hung(w.h()) {
                out.outcome = Outcome::Hung;
                continue;
            }
            let t = Instant::now();
            let got = query.walk(w.h());
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            match got {
                Ok(raw) => {
                    out.walks.push((ms, raw.len()));
                    out.elements = raw.iter().map(El::from_raw).collect();
                    out.outcome = Outcome::Ok;
                }
                Err(e) => {
                    out.walks.push((ms, 0));
                    out.outcome = match e {
                        WalkError::Timeout => Outcome::Timeout,
                        WalkError::Failed => Outcome::Failed,
                    };
                }
            }
        }
        eprintln!(
            "round {round}: {:.0} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    let walks_ms = all.elapsed().as_secs_f64() * 1000.0;

    let mut shots = Vec::new();
    if opts.screenshots {
        let t = Instant::now();
        for m in &mons {
            shots.push(shot::capture(*m)?);
        }
        eprintln!("screenshots: {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    }
    let (_, after) = visible_now(&mons);
    let unix_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let run = Run {
        version: VERSION,
        label: opts.label.clone(),
        unix_time,
        timeout_ms: opts.timeout_ms,
        monitors,
        windows,
        changed_during: after != shown,
        walks_ms,
    };
    Ok((run, shots))
}
