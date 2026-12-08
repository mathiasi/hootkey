// SPDX-License-Identifier: GPL-3.0-or-later
//! M3 step 4: hootkey-overlay's own `MacOverlay`, timed as `run` times the
//! spike's layers: the same random hints and intervals, the same observer,
//! and the same log lines, with "crate" as the kind.

use std::cell::RefCell;
use std::thread::sleep;
use std::time::Duration;

use hootkey_core::{DEFAULT_ALPHABET, Label, Point, Rect};
use hootkey_overlay::mac::{MacOverlay, monitors};
use hootkey_overlay::{Hint, LabelFont, OverlayRenderer, Style, label_texts};

use crate::clock;
use crate::hints::{self, ALPHABET, Random, layout};
use crate::observer::{Observer, Record};
use crate::run::{Log, row};
use crate::stage::{self, Display};

thread_local! {
    static OVERLAY: RefCell<Option<MacOverlay>> = const { RefCell::new(None) };
}

/// A look by name: `default`, the crate's own, which is D-057's soft label;
/// `today`, the labels before D-056 and D-057 (the system's bold font, 3 px
/// corners, a 1 px amber edge); `keyline`, today's with D-056's keyline;
/// `keyline-shadow`, that with the canvas's shadow, `0 1px 3px` at 40%;
/// `shadow`, today's with that shadow; `soft`, D-057's; `soft-system`,
/// D-057's in the system's font.
pub fn style(name: &str) -> Option<Style> {
    let soft = Style::default();
    let today = Style {
        font: LabelFont::System,
        font_size: 13.0,
        pad_x: 4.0,
        pad_y: 1.0,
        radius: 3.0,
        border_width: 1.0,
        border: [0.55, 0.42, 0.0, 1.0],
        keyline_width: 0.0,
        ..soft
    };
    let keyline = Style {
        keyline_width: 1.0,
        ..today
    };
    let shadow = [0.0, 0.0, 0.0, 0.4];
    match name {
        "default" | "soft" => Some(soft),
        "today" => Some(today),
        "keyline" => Some(keyline),
        "keyline-shadow" => Some(Style { shadow, ..keyline }),
        "shadow" => Some(Style { shadow, ..today }),
        "soft-system" => Some(Style {
            font: LabelFont::System,
            ..soft
        }),
        _ => None,
    }
}

/// The colour code the observer sees for show number `show` on a display.
fn expected_code(show: u64) -> u8 {
    let [r, g, b] = hootkey_overlay::mac::marker_rgb(show).map(|c| (c * 255.0) as u8);
    hints::code(r, g, b)
}

/// The spike's hints for one display, as the crate's: anchors in pixels.
fn crate_hints(d: &Display, n: usize, seed: u64) -> Vec<Hint> {
    layout(n, d.w, d.h, seed)
        .into_iter()
        .filter_map(|h| {
            let keys: Vec<_> = h.keys[..h.len]
                .iter()
                .map(|&k| DEFAULT_ALPHABET[k])
                .collect();
            let label = Label::new(&keys)?;
            let mut glyphs = ['?'; Label::MAX_LEN];
            for (g, &k) in glyphs.iter_mut().zip(&h.keys[..h.len]) {
                *g = ALPHABET[k];
            }
            let (x, y) = ((h.x * d.scale) as i32, (h.y * d.scale) as i32);
            Some(Hint {
                label,
                glyphs,
                anchor: Point::new(x, y),
                target: Rect::new(x, y, (h.width() * d.scale) as u32, (20.0 * d.scale) as u32),
            })
        })
        .collect()
}

struct Trigger {
    t0: u64,
    /// Per display: when its show had been handed over, and its show number.
    shown: Vec<Option<(u64, u64)>>,
    front: i32,
    front_after: i32,
}

/// When the expected colour was first on screen, and whether another
/// colour came before it.
fn seen(record: &Record, t0: u64, code: u8, next: u64) -> (Option<u64>, bool) {
    let mut stale = false;
    for c in record.changes.iter().filter(|c| c.at > t0 && c.at < next) {
        if c.code == code {
            return (Some(c.at), stale);
        }
        stale |= c.code != 0;
    }
    (None, stale)
}

fn ms(from: u64, to: u64) -> f64 {
    (to as f64 - from as f64) / 1e6
}

/// `hints` per display on every display, or on `only`, `triggers` times.
pub fn run(
    hints: usize,
    triggers: usize,
    only: Option<usize>,
    style_name: &str,
    log: &mut Log,
) -> Result<(), String> {
    let look = style(style_name).ok_or(format!("no style {style_name}"))?;
    let displays = stage::displays()?;
    let prepared_ms = stage::on_main(move |mtm| {
        let started = clock::now();
        let mut overlay = MacOverlay::new(mtm, look, None);
        overlay.set_marker(true);
        overlay.set_capacity(hints);
        overlay.set_warm_up(label_texts(&ALPHABET, 3));
        let monitors = monitors(mtm);
        let result = overlay
            .prepare(&monitors)
            .map(|()| ms(started, clock::now()));
        OVERLAY.with_borrow_mut(|o| *o = Some(overlay));
        result.map_err(|e| e.to_string())
    })??;
    let ids: Vec<_> = stage::on_main(|mtm| monitors(mtm).iter().map(|m| m.id).collect::<Vec<_>>())?;
    if ids.len() != displays.len() {
        return Err("the displays changed".into());
    }
    let markers: Vec<(f64, f64)> = displays
        .iter()
        .map(|_| {
            (
                hootkey_overlay::mac::MARKER.0,
                hootkey_overlay::mac::MARKER.1,
            )
        })
        .collect();
    let observer = Observer::start(&displays, &markers)?;
    sleep(Duration::from_secs(1));
    let shown_on: Vec<bool> = (0..displays.len())
        .map(|d| only.is_none_or(|o| o == d))
        .collect();

    let mut random = Random::new(7);
    let mut done = Vec::new();
    for i in 0..triggers as u64 {
        let per: Vec<Vec<Hint>> = displays.iter().map(|d| crate_hints(d, hints, i)).collect();
        let ids = ids.clone();
        let on = shown_on.clone();
        let t0 = clock::now();
        let (shown, front) = stage::on_main(move |_| {
            OVERLAY.with_borrow_mut(|o| {
                let mut shown = vec![None; per.len()];
                if let Some(overlay) = o.as_mut() {
                    for (d, hints) in per.iter().enumerate() {
                        if on[d] && overlay.show(ids[d], hints).is_ok() {
                            shown[d] = Some(clock::now());
                        }
                    }
                }
                (shown, stage::front())
            })
        })?;
        sleep(Duration::from_millis(150));
        let front_after = stage::on_main(|_| {
            OVERLAY.with_borrow_mut(|o| {
                if let Some(overlay) = o.as_mut() {
                    overlay.hide_all();
                }
            });
            stage::front()
        })?;
        let shown = shown
            .into_iter()
            .map(|at| at.map(|at| (at, i + 1)))
            .collect();
        done.push(Trigger {
            t0,
            shown,
            front,
            front_after,
        });
        sleep(Duration::from_millis(300 + random.below(300)));
    }
    sleep(Duration::from_millis(500));
    let end = clock::now();
    stage::on_main(|_| OVERLAY.with_borrow_mut(|o| *o = None))?;

    let focus = done.iter().filter(|t| t.front != t.front_after).count();
    println!(
        "\ncrate {style_name}, {hints} hints, {triggers} triggers, on {}; prepared in {prepared_ms:.0} ms; \
         front app changed in {focus}",
        only.map_or("every display".to_string(), |d| format!("display {d} only"))
    );
    for (d, display) in displays.iter().enumerate() {
        if !shown_on[d] {
            continue;
        }
        let record = observer.records[d]
            .lock()
            .map_err(|_| "the observer panicked")?;
        let (mut t1s, mut t2s) = (vec![], vec![]);
        let (mut missed, mut stale) = (0, 0);
        let mut first = None;
        for (i, t) in done.iter().enumerate() {
            let Some((at, show)) = t.shown[d] else {
                continue;
            };
            let next = done.get(i + 1).map_or(end, |n| n.t0);
            let (t2, was_stale) = seen(&record, t.t0, expected_code(show), next);
            let t1 = ms(t.t0, at);
            let t2 = t2.map(|at| ms(t.t0, at));
            log.line(&format!(
                "\"kind\":\"crate-{style_name}\",\"mode\":\"always\",\"prepared_ms\":{prepared_ms:.1},\"hot\":false,\"unsynced\":false,\"hints\":{hints},\
                 \"display\":{d},\"trigger\":{i},\"main_ms\":null,\"t1_ms\":{t1:.3},\"t2_ms\":{},\
                 \"presented_ms\":null,\"stale\":{was_stale},\"focus\":{},\"only\":{}",
                t2.map_or("null".into(), |v| format!("{v:.3}")),
                t.front != t.front_after,
                only.map_or("null".into(), |o| o.to_string())
            ));
            if i == 0 {
                first = t2;
                continue;
            }
            t1s.push(t1);
            missed += usize::from(t2.is_none());
            stale += usize::from(was_stale);
            t2s.extend(t2);
        }
        println!(
            "  {} ({}x{} at {}, {} Hz), ms p50 / p95 / max",
            display.name, display.w, display.h, display.scale, display.hz
        );
        println!("    t1          {}", row(&t1s));
        println!(
            "    t2          {}  (first {}; {missed} missed, {stale} stale first, {} frames seen)",
            row(&t2s),
            first.map_or("-".into(), |v| format!("{v:.1}")),
            record.frames
        );
    }
    Ok(())
}

/// M3 step 4's full-screen check: the crate's empty panels on every display
/// for `seconds`, as Hootkey keeps them between invokes, then gone.
pub fn idle(seconds: u64) -> Result<(), String> {
    stage::on_main(|mtm| {
        let mut overlay = MacOverlay::new(mtm, Style::default(), None);
        let monitors = monitors(mtm);
        let result = overlay.prepare(&monitors).map_err(|e| e.to_string());
        OVERLAY.with_borrow_mut(|o| *o = Some(overlay));
        result
    })??;
    println!("empty panels up for {seconds} s");
    sleep(Duration::from_secs(seconds));
    stage::on_main(|_| OVERLAY.with_borrow_mut(|o| *o = None))?;
    println!("panels gone");
    Ok(())
}
