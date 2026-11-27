// SPDX-License-Identifier: GPL-3.0-or-later
//! Markdown tables: per window and monitor for one run, per app over runs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::analyse::Analysis;
use crate::cover::Cover;
use crate::model::{Outcome, Run, rect};
use crate::rules::{N, RULES};

/// Windows showing less than this many pixels are counted, not listed.
pub const LIST_MIN_PX: u64 = 200 * 200;

fn pct(share: Option<f64>) -> String {
    share.map_or_else(|| "–".into(), |s| format!("{:.1}%", s * 100.0))
}

fn mp(px: u64) -> String {
    format!("{:.2} MP", px as f64 / 1e6)
}

fn outcome(o: Outcome) -> &'static str {
    match o {
        Outcome::Ok => "ok",
        Outcome::Timeout => "timeout",
        Outcome::Failed => "failed",
        Outcome::Hung => "hung",
    }
}

fn rule_headers() -> String {
    RULES.iter().map(|r| format!(" {} |", r.title())).collect()
}

fn rule_rule() -> String {
    " --- |".repeat(N)
}

fn gaps(c: &Cover) -> String {
    (0..N)
        .map(|r| format!(" {} |", pct(c.gap_share(r))))
        .collect()
}

/// The largest connected gap under each candidate, as a share of the
/// visible area.
fn largest(c: &Cover) -> String {
    (1..N)
        .map(|r| {
            let share = (c.visible > 0).then(|| c.largest[r].px as f64 / c.visible as f64);
            format!(" {} |", pct(share))
        })
        .collect()
}

fn candidate_headers() -> String {
    RULES[1..]
        .iter()
        .map(|r| format!(" {} |", r.title()))
        .collect()
}

fn blob(b: &crate::cover::Blob) -> String {
    if b.px == 0 {
        "–".into()
    } else {
        format!("{}×{}, {}", b.w, b.h, mp(b.px))
    }
}

pub fn run_tables(run: &Run, a: &Analysis) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "### Run `{}`: {} windows on {} monitors\n",
        run.label,
        run.windows.len(),
        run.monitors.len()
    );
    let walks = run.windows.iter().map(|w| w.walks.len()).max().unwrap_or(0);
    let _ = writeln!(
        s,
        "Walks: {:.0} ms in all, up to {walks} per window, UIA timeout {} ms. {}\n",
        run.walks_ms,
        run.timeout_ms,
        if run.changed_during {
            "**Windows changed during the walks**, so some numbers may not match the screen."
        } else {
            "No window opened, closed or moved during the walks."
        }
    );
    let _ = writeln!(
        s,
        "Gap: the share of a window's visible area that no element counts as known for, by rule. Largest: its largest connected gap, in whole cells of 8 logical px, as a share of the same area. z = 0 is the topmost.\n"
    );
    let _ = writeln!(
        s,
        "| z | App | Class | Visible | Elements | Clickable | Last walk | Outcome | Gap:{} Largest:{} Largest under A |",
        rule_headers(),
        candidate_headers()
    );
    let _ = writeln!(
        s,
        "| --- | --- | --- | --- | --- | --- | --- | --- |{}{} --- |",
        rule_rule(),
        " --- |".repeat(N - 1)
    );
    let mut unlisted = (0usize, 0u64);
    for (z, (w, r)) in run.windows.iter().zip(&a.windows).enumerate() {
        if r.cover.visible < LIST_MIN_PX {
            unlisted.0 += 1;
            unlisted.1 += r.cover.visible;
            continue;
        }
        let area = rect(w.rect).area().max(1) as f64;
        let last = w.walks.last().map_or(0.0, |x| x.0);
        let _ = writeln!(
            s,
            "| {z} | {}{} | {} | {}, {:.0}% | {} | {} | {last:.0} ms | {} |{}{} {} |",
            w.exe,
            if w.foreground { " (front)" } else { "" },
            w.class,
            mp(r.cover.visible),
            r.cover.visible as f64 * 100.0 / area,
            r.elements,
            r.clickable,
            outcome(w.outcome),
            gaps(&r.cover),
            largest(&r.cover),
            blob(&r.cover.largest[1])
        );
    }
    if unlisted.0 > 0 {
        let _ = writeln!(
            s,
            "\n{} more windows showed less than 200 × 200 px each, {} in all.",
            unlisted.0,
            mp(unlisted.1)
        );
    }

    let _ = writeln!(
        s,
        "\n| Monitor | Size | Scale | On no window |{} Tiles with a gap:{} of |",
        rule_headers(),
        RULES
            .iter()
            .map(|r| format!(" {} |", r.title()))
            .collect::<String>()
    );
    let _ = writeln!(
        s,
        "| --- | --- | --- | --- |{}{} --- |",
        rule_rule(),
        rule_rule()
    );
    for (i, (m, c)) in run.monitors.iter().zip(&a.monitors).enumerate() {
        let r = rect(m.rect);
        let tiles: String = c.gap_tiles.iter().map(|t| format!(" {t} |")).collect();
        let _ = writeln!(
            s,
            "| {i}{} | {}×{} at ({}, {}) | {:.0}% | {} |{}{tiles} {} |",
            if m.primary { ", primary" } else { "" },
            r.width(),
            r.height(),
            r.left,
            r.top,
            m.scale() * 100.0,
            mp(c.nobody),
            gaps(&c.windows),
            c.tiles
        );
    }
    s
}

#[derive(Default)]
struct App {
    windows: usize,
    runs: BTreeSet<String>,
    cover: Cover,
    elements: usize,
    clickable: usize,
    failed: usize,
    walk_ms: Vec<f64>,
}

/// Per app, over every window of every run given.
#[derive(Default)]
pub struct Apps {
    apps: BTreeMap<String, App>,
}

impl Apps {
    pub fn add(&mut self, run: &Run, a: &Analysis) {
        for (w, r) in run.windows.iter().zip(&a.windows) {
            if r.cover.visible == 0 {
                continue;
            }
            let app = self.apps.entry(w.exe.clone()).or_default();
            app.windows += 1;
            app.runs.insert(run.label.clone());
            app.cover.add(&r.cover);
            app.elements += r.elements;
            app.clickable += r.clickable;
            app.failed += usize::from(w.outcome != Outcome::Ok);
            if let Some(last) = w.walks.last() {
                app.walk_ms.push(last.0);
            }
        }
    }

    pub fn table(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "| App | Runs | Windows | Walk failed | Visible | Elements | Clickable | Slowest walk | Gap:{} Largest under A |",
            rule_headers()
        );
        let _ = writeln!(
            s,
            "| --- | --- | --- | --- | --- | --- | --- | --- |{} --- |",
            rule_rule()
        );
        let mut apps: Vec<_> = self.apps.iter().collect();
        apps.sort_by_key(|a| std::cmp::Reverse(a.1.cover.visible));
        for (exe, app) in apps {
            if app.cover.visible < LIST_MIN_PX {
                continue;
            }
            let slowest = app.walk_ms.iter().copied().fold(0.0, f64::max);
            let _ = writeln!(
                s,
                "| {exe} | {} | {} | {} | {} | {} | {} | {slowest:.0} ms |{} {} |",
                app.runs.len(),
                app.windows,
                app.failed,
                mp(app.cover.visible),
                app.elements,
                app.clickable,
                gaps(&app.cover),
                blob(&app.cover.largest[1])
            );
        }
        s
    }
}
