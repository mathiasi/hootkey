// SPDX-License-Identifier: GPL-3.0-or-later
//! `invokes.jsonl`: one line per invoke with the time of each step, and
//! `hootkey report`, which turns the file into p50, p95 and max per step.
//! The lines hold executable names and counts: never titles or text.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// One invoke, from the hotkey to its click or cancel. Times in ms.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InvokeRecord {
    /// When the hotkey was pressed, in ms since the Unix epoch.
    pub unix_ms: u64,
    /// The foreground app's executable name.
    pub exe: String,
    pub hints: usize,
    /// Every monitor's snapshot was complete.
    pub complete: bool,
    /// How old the oldest window walk in the snapshots was.
    pub snapshot_age_ms: f64,
    /// Hotkey to engine: the hook's channel and the message loop.
    pub queue_ms: f64,
    /// Reading the snapshots: listing the windows, composing, occlusion.
    pub snapshot_ms: f64,
    /// Ranking and labels.
    pub labels_ms: f64,
    /// Handing the hints to the overlays.
    pub show_ms: f64,
    /// Hotkey to the cursor monitor's frame reaching the compositor (t1).
    pub t1_ms: Option<f64>,
    /// Hotkey to the first hint seen on screen (t2): `--measure` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t2_ms: Option<f64>,
    pub list_ms: Option<f64>,
    pub compose_ms: Option<f64>,
    pub occluded: Option<usize>,
    pub unwalked: Option<usize>,
    /// How it ended: click, right_click, double_click, move, cancel or error.
    pub outcome: String,
    /// Keys typed after the hotkey.
    pub keys: u32,
    /// Hotkey to the end.
    pub total_ms: f64,
}

impl InvokeRecord {
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

type Get = fn(&InvokeRecord) -> Option<f64>;

const STEPS: [(&str, Get); 7] = [
    ("hotkey to engine", |r| Some(r.queue_ms)),
    ("snapshots", |r| Some(r.snapshot_ms)),
    ("  listing windows", |r| r.list_ms),
    ("  composing", |r| r.compose_ms),
    ("labels", |r| Some(r.labels_ms)),
    ("show calls", |r| Some(r.show_ms)),
    ("hotkey to compositor (t1)", |r| r.t1_ms),
];

const T2: (&str, Get) = ("hotkey to screen (t2)", |r| r.t2_ms);

/// Nearest rank: the smallest value with at least `p` of them at or below.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = (p * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

struct Row {
    n: usize,
    p50: f64,
    p95: f64,
    max: f64,
}

fn row(records: &[&InvokeRecord], get: Get) -> Option<Row> {
    let mut v: Vec<f64> = records.iter().filter_map(|r| get(r)).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(Row {
        n: v.len(),
        p50: percentile(&v, 0.5),
        p95: percentile(&v, 0.95),
        max: v[v.len() - 1],
    })
}

fn push_row(out: &mut String, name: &str, r: &Row) {
    let _ = writeln!(
        out,
        "  {name:<28} {:>8.1} {:>8.1} {:>8.1} {:>6}",
        r.p50, r.p95, r.max, r.n
    );
}

/// The report for the lines of an `invokes.jsonl`.
pub fn report(text: &str) -> String {
    let mut records = Vec::new();
    let mut skipped = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<InvokeRecord>(line) {
            Ok(r) => records.push(r),
            Err(_) => skipped += 1,
        }
    }
    let shown: Vec<&InvokeRecord> = records.iter().filter(|r| r.hints > 0).collect();

    let mut out = String::new();
    let _ = writeln!(out, "{} invokes with hints", shown.len());
    if skipped > 0 {
        let _ = writeln!(out, "({skipped} lines skipped: not invoke records)");
    }
    if shown.is_empty() {
        return out;
    }

    let header = |out: &mut String, title: &str| {
        let _ = writeln!(
            out,
            "\n{title:<30} {:>8} {:>8} {:>8} {:>6}",
            "p50 ms", "p95 ms", "max ms", "n"
        );
    };
    header(&mut out, "All apps");
    for (name, get) in STEPS.iter().chain(std::iter::once(&T2)) {
        if let Some(r) = row(&shown, *get) {
            push_row(&mut out, name, &r);
        }
    }

    let mut by_app: BTreeMap<&str, Vec<&InvokeRecord>> = BTreeMap::new();
    for r in &shown {
        by_app.entry(r.exe.as_str()).or_default().push(r);
    }
    let measured = shown.iter().any(|r| r.t2_ms.is_some());
    let (first_paint, get) = if measured { T2 } else { STEPS[6] };
    let short = if measured { "t2" } else { "t1" };
    header(&mut out, &format!("Per app, hotkey to {short}"));
    for (exe, rs) in &by_app {
        if let Some(r) = row(rs, get) {
            push_row(&mut out, exe, &r);
        }
    }

    let hints = row(&shown, |r| Some(r.hints as f64));
    let incomplete = shown.iter().filter(|r| !r.complete).count();
    if let Some(h) = hints {
        let _ = writeln!(
            out,
            "\nHints per invoke: p50 {:.0}, max {:.0}. Incomplete snapshots: {incomplete} of {}.",
            h.p50,
            h.max,
            shown.len()
        );
    }
    if let Some(r) = row(&shown, get) {
        let verdict = if r.p95 < 100.0 { "under" } else { "NOT under" };
        let _ = writeln!(
            out,
            "M1's done criterion, p95 from hotkey to first painted hint under 100 ms: \
             {first_paint} p95 is {:.1} ms, {verdict}.",
            r.p95
        );
        if !measured {
            let _ = writeln!(
                out,
                "t1 is when the frame reached the compositor; `hootkey --measure` logs \
                 when it is on screen (t2)."
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(exe: &str, t1: f64, hints: usize) -> InvokeRecord {
        InvokeRecord {
            exe: exe.into(),
            hints,
            complete: true,
            queue_ms: 0.1,
            snapshot_ms: 1.0,
            labels_ms: 0.2,
            show_ms: 0.1,
            t1_ms: Some(t1),
            outcome: "click".into(),
            ..InvokeRecord::default()
        }
    }

    #[test]
    fn records_round_trip_as_json_lines() {
        let r = rec("chrome.exe", 3.0, 150);
        let back: InvokeRecord = serde_json::from_str(&r.to_line()).unwrap();
        assert_eq!(back, r);
        assert!(!r.to_line().contains('\n'));
        assert!(!r.to_line().contains("t2_ms"), "left out until measured");
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let v: Vec<f64> = (1..=20).map(f64::from).collect();
        assert_eq!(percentile(&v, 0.5), 10.0);
        assert_eq!(percentile(&v, 0.95), 19.0);
        assert_eq!(percentile(&[7.0], 0.95), 7.0);
    }

    #[test]
    fn the_report_has_steps_apps_and_the_verdict() {
        let mut lines: Vec<String> = (1..=19)
            .map(|i| rec("chrome.exe", f64::from(i), 100).to_line())
            .collect();
        lines.push(rec("Code.exe", 150.0, 80).to_line());
        lines.push(rec("explorer.exe", 1.0, 0).to_line());
        lines.push("not json".into());
        let text = report(&lines.join("\n"));

        assert!(text.starts_with("20 invokes with hints"), "{text}");
        assert!(text.contains("1 lines skipped"));
        assert!(text.contains("hotkey to compositor (t1)"));
        assert!(text.contains("chrome.exe"));
        assert!(!text.contains("explorer.exe"), "no hints, so not counted");
        // 20 values: 1..=19 and 150, so p95 is 19.
        assert!(text.contains("(t1) p95 is 19.0 ms, under"), "{text}");
    }

    #[test]
    fn an_empty_log_says_so() {
        assert_eq!(report(""), "0 invokes with hints\n");
    }
}
