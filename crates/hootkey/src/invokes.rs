// SPDX-License-Identifier: GPL-3.0-or-later
//! `invokes.jsonl`: one line per invoke with the time of each step, and
//! `hootkey report`, which turns the file into p50, p95 and max per step.
//! The lines hold executable names, counts and times: never titles, text or
//! pixels. On Windows, since M4's step 7, also what chose the monitor with
//! the shortest labels, and gaze's numbers: angles, never camera frames.
//! Since D-077, a press with nothing to hint has a line too, and a line
//! names the monitors accessibility had nothing for, and why.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use hootkey_engine::{Choice, UnavailableMonitors};
use serde::{Deserialize, Serialize};

/// One invoke, from the hotkey to its click or cancel. Times in ms.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InvokeRecord {
    /// When the hotkey was pressed, in ms since the Unix epoch.
    pub unix_ms: u64,
    /// The foreground app's executable name.
    pub exe: String,
    /// The monitor that got the shortest labels, which t1 and t2 are for,
    /// by display number. Before M4's step 7, the cursor's, as it is on the
    /// Mac; since, [`ChoiceRecord`] says what chose it.
    pub monitor: Option<u32>,
    pub hints: usize,
    /// Every monitor's snapshot was complete. Since D-077, false too when
    /// accessibility had nothing for one: see `a11y_unavailable`.
    pub complete: bool,
    /// The monitors accessibility had nothing for, and why (D-077). Vision
    /// alone gave hints there. Left out when it had every monitor.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub a11y_unavailable: Vec<UnavailableRecord>,
    /// How old the oldest window walk in the snapshots was.
    pub snapshot_age_ms: f64,
    /// Hotkey to engine: the hook's channel and the message loop.
    pub queue_ms: f64,
    /// Reading the snapshots: listing the windows, composing, occlusion.
    pub snapshot_ms: f64,
    /// After the snapshots, waiting for vision's boxes: up to its budget
    /// from the hotkey. `None` before M2 step 8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_ms: Option<f64>,
    /// Merging vision's boxes, ranking and labels. Before M2 step 8, ranking
    /// and labels.
    pub labels_ms: f64,
    /// Handing the hints to the overlays.
    pub show_ms: f64,
    /// After the show, reading what is on top at each hint's click point,
    /// to check before a click (D-064). `None` before that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark_ms: Option<f64>,
    /// Hotkey to the cursor monitor's frame reaching the compositor (t1).
    pub t1_ms: Option<f64>,
    /// Hotkey to the first hint seen on screen (t2): `--measure` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t2_ms: Option<f64>,
    pub list_ms: Option<f64>,
    pub compose_ms: Option<f64>,
    pub occluded: Option<usize>,
    pub unwalked: Option<usize>,
    /// Hints on vision's boxes, of `hints`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_hints: Option<usize>,
    /// Vision's boxes before the merge, over every monitor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_boxes: Option<usize>,
    /// Boxes vision left out, over every monitor: in tiles that changed
    /// since they were read, and found in a window no longer on top there,
    /// or moved since (D-079). Not in `vision_boxes`. `None` before that.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_dropped: Option<usize>,
    /// Of `vision_dropped`, those that would have been hints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_dropped_hints: Option<usize>,
    /// What vision's refresh of `monitor` did at the hotkey.
    #[serde(flatten)]
    pub refresh: RefreshRecord,
    /// How it ended: click, right_click, double_click, move, cancel, error
    /// or released; since D-064, also `mouse` (the user's mouse took the
    /// hints down), `app` or `space` (another app or Space came to the
    /// front), and `stale` (a label typed, but its window had changed, so
    /// nothing was clicked); since D-077, `nothing` (no hints to show).
    pub outcome: String,
    /// Where the hint acted on came from: `a11y` or `vision`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Keys typed after the hotkey.
    pub keys: u32,
    /// Hotkey to the end.
    pub total_ms: f64,
    /// Where the action went. Hints cover every window, so this is often
    /// not the foreground app.
    #[serde(flatten)]
    pub target: Target,
}

/// A monitor accessibility had nothing for at an invoke (D-077).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UnavailableRecord {
    /// By display number.
    pub display: u32,
    /// `no_window_list` or `unknown_monitor`.
    pub why: String,
}

impl UnavailableRecord {
    /// The engine's list, as the line holds it.
    pub fn of(unavailable: UnavailableMonitors) -> Vec<Self> {
        unavailable
            .iter()
            .map(|(monitor, why)| Self {
                display: monitor.0,
                why: why.name().into(),
            })
            .collect()
    }
}

/// The window an action went to. Read after the action.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Target {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_monitor: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_exe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_class: Option<String>,
    /// What the element acted on is: `button`, `link`, `menu_item` and so
    /// on. The Mac only, so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_role: Option<String>,
    /// The element's visible part, in global points: left, top, width and
    /// height. The Mac only, so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_rect: Option<[f64; 4]>,
    /// Where the action went, in global points. The Mac only, so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_at: Option<[f64; 2]>,
    /// What reached the apps of a click: the Mac's click watch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_seen: Option<ClickSeenRecord>,
}

/// A click's button events as they passed the session, on their way to an
/// app.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClickSeenRecord {
    /// Hootkey's button downs and ups that passed.
    pub downs: u32,
    pub ups: u32,
    /// From the label key to the first down passing, in ms.
    pub after_ms: Option<f64>,
    /// From the first down to the first up after it, in ms.
    pub held_ms: Option<f64>,
    /// How far the first down was from where the action went, in points.
    pub off: Option<f64>,
    /// The app the window server sent the first down to.
    pub to: Option<String>,
    /// Each down's click count: `[1]` for a click, `[1, 2]` for a double.
    pub counts: Vec<i64>,
}

/// Vision's refresh of the cursor's monitor at the hotkey: tiles, and
/// times in ms. Each `None` without one.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RefreshRecord {
    /// In the gaps and not clean: those it meant to read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiles_wanted: Option<u32>,
    /// Why they weren't clean, each by the first reason that held
    /// (D-049): capture had stopped since their last read...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_blind: Option<u32>,
    /// ...changed only in frames our own hints may have been in...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_ours: Option<u32>,
    /// ...changing in most frames...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_hot: Option<u32>,
    /// ...changed less than 150 ms before...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_unsettled: Option<u32>,
    /// ...read in the background lately, and waiting out the time to its
    /// next read...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_waiting: Option<u32>,
    /// ...or due, and the background hadn't got to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted_due: Option<u32>,
    /// Reads that came back, each of the nearest tiles that fit (D-046).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reads: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiles_read: Option<u32>,
    /// In a read that hadn't come back by the time the engine took the
    /// results: late.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiles_reading: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiles_hashed: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiles_searched: Option<u32>,
    /// Not done by the deadline: their last result was used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiles_late: Option<u32>,
    /// Hotkey to the worker starting on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_start_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_ms: Option<f64>,
    /// Hotkey to the worker done, or to the deadline if that came first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_end_ms: Option<f64>,
}

/// What chose the monitor with the shortest labels, and what gaze said at
/// the hotkey (M4's step 7). Windows' lines only, so far: the Mac has no
/// gaze, and its lines and code leave this out. Each `None` without it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChoiceRecord {
    /// What chose [`InvokeRecord::monitor`]: `gaze`, `cursor` or `primary`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_by: Option<String>,
    /// The monitor under the cursor at the hotkey, by display number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_monitor: Option<u32>,
    /// Gaze's newest estimate at the hotkey, whether it chose or not: its
    /// monitor, every monitor likeliest first, its confidence (0.5 to 1),
    /// its age, and the head's filtered yaw and pitch in degrees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_monitor: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_order: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_age_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_yaw: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_pitch: Option<f64>,
    /// Why gaze didn't choose: `off`, `paused`, `starting`,
    /// `uncalibrated`, `no face`, `lost`, `waiting`, `stale`, `unsure` or
    /// `unknown monitor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gaze_unused: Option<String>,
}

/// `v` to `places` decimal places, so the line stays short.
fn rounded(v: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    (v * k).round() / k
}

impl ChoiceRecord {
    /// The engine's choice at the hotkey, for the log.
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "gaze comes to the Mac in M4's Part B")
    )]
    pub fn new(c: &Choice) -> Self {
        let newest = c.gaze.newest;
        Self {
            chosen_by: Some(c.by.name().into()),
            cursor_monitor: c.cursor.map(|m| m.0),
            gaze_monitor: newest.map(|e| e.monitor.0),
            gaze_order: newest.map(|e| e.order.as_slice().iter().map(|m| m.0).collect()),
            gaze_confidence: newest.map(|e| rounded(f64::from(e.confidence), 3)),
            gaze_age_ms: c.gaze.age().map(|d| rounded(d.as_secs_f64() * 1000.0, 1)),
            gaze_yaw: newest.map(|e| rounded(f64::from(e.yaw_deg), 2)),
            gaze_pitch: newest.map(|e| rounded(f64::from(e.pitch_deg), 2)),
            gaze_unused: c.gaze_unused().map(Into::into),
        }
    }
}

#[derive(Serialize)]
struct LineWith<'a> {
    #[serde(flatten)]
    record: &'a InvokeRecord,
    #[serde(flatten)]
    choice: &'a ChoiceRecord,
}

impl InvokeRecord {
    /// The line, as the Mac writes it.
    #[cfg_attr(
        windows,
        allow(dead_code, reason = "Windows' lines say what chose: `to_line_with`")
    )]
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The line with what chose its monitor, as Windows writes it.
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "gaze comes to the Mac in M4's Part B")
    )]
    pub fn to_line_with(&self, choice: &ChoiceRecord) -> String {
        serde_json::to_string(&LineWith {
            record: self,
            choice,
        })
        .unwrap_or_default()
    }
}

type Get = fn(&InvokeRecord) -> Option<f64>;

const STEPS: [(&str, Get); 13] = [
    ("hotkey to engine", |r| Some(r.queue_ms)),
    ("snapshots", |r| Some(r.snapshot_ms)),
    ("  listing windows", |r| r.list_ms),
    ("  composing", |r| r.compose_ms),
    ("waiting for vision", |r| r.vision_ms),
    ("  hotkey to its start", |r| r.refresh.refresh_start_ms),
    ("  reading", |r| r.refresh.read_ms),
    ("  hashing", |r| r.refresh.hash_ms),
    ("  searching", |r| r.refresh.search_ms),
    ("  hotkey to its end", |r| r.refresh.refresh_end_ms),
    ("merge and labels", |r| Some(r.labels_ms)),
    ("show calls", |r| Some(r.show_ms)),
    ("windows under the hints", |r| r.mark_ms),
];

const T1: (&str, Get) = ("hotkey to compositor (t1)", |r| r.t1_ms);
const T2: (&str, Get) = ("hotkey to screen (t2)", |r| r.t2_ms);

/// Tiles per invoke at the hotkey, and vision's part of the hints.
const VISION: [(&str, Get); 17] = [
    ("tiles wanted", |r| r.refresh.tiles_wanted.map(f64::from)),
    ("  as capture had stopped", |r| {
        r.refresh.wanted_blind.map(f64::from)
    }),
    ("  changed under our hints", |r| {
        r.refresh.wanted_ours.map(f64::from)
    }),
    ("  hot", |r| r.refresh.wanted_hot.map(f64::from)),
    ("  just changed", |r| {
        r.refresh.wanted_unsettled.map(f64::from)
    }),
    ("  waiting to be read again", |r| {
        r.refresh.wanted_waiting.map(f64::from)
    }),
    ("  due", |r| r.refresh.wanted_due.map(f64::from)),
    ("  reads", |r| r.refresh.reads.map(f64::from)),
    ("  read", |r| r.refresh.tiles_read.map(f64::from)),
    ("  in a read not back", |r| {
        r.refresh.tiles_reading.map(f64::from)
    }),
    ("  hashed", |r| r.refresh.tiles_hashed.map(f64::from)),
    ("  searched", |r| r.refresh.tiles_searched.map(f64::from)),
    ("  late", |r| r.refresh.tiles_late.map(f64::from)),
    ("vision boxes", |r| r.vision_boxes.map(|n| n as f64)),
    ("vision hints", |r| r.vision_hints.map(|n| n as f64)),
    ("boxes of windows gone", |r| {
        r.vision_dropped.map(|n| n as f64)
    }),
    ("  hints but for that", |r| {
        r.vision_dropped_hints.map(|n| n as f64)
    }),
];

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
    row_of(records.iter().filter_map(|r| get(r)).collect())
}

fn row_of(mut v: Vec<f64>) -> Option<Row> {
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

/// How often boxes were left out because their window was gone, and how many
/// hints that took away (D-079), over every invoke that counted them. Those
/// with no hints to show count too: there it may have taken them all.
fn push_dropped(out: &mut String, records: &[(InvokeRecord, ChoiceRecord)]) {
    let counted: Vec<usize> = records
        .iter()
        .filter_map(|(r, _)| r.vision_dropped_hints)
        .collect();
    if counted.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "Invokes that left out hints on windows gone: {} of {}, {} hints in all.",
        counted.iter().filter(|&&n| n > 0).count(),
        counted.len(),
        counted.iter().sum::<usize>()
    );
}

/// The share of actions on vision's hints, per app acted on. Only actions
/// logged since step 8, which say where their hint came from.
fn push_sources(out: &mut String, shown: &[&InvokeRecord]) {
    // (actions, on vision's hints)
    let mut apps: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for r in shown {
        let Some(source) = r.source.as_deref() else {
            continue;
        };
        let exe = r.target.target_exe.as_deref().unwrap_or("?");
        let a = apps.entry(exe).or_default();
        a.0 += 1;
        a.1 += usize::from(source == "vision");
    }
    if apps.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\n{:<30} {:>8} {:>8} {:>8}",
        "Actions on vision hints", "actions", "vision", "share"
    );
    let (all, on_vision) = apps.values().fold((0, 0), |(a, v), &(x, y)| (a + x, v + y));
    let mut row = |name: &str, (n, v): (usize, usize)| {
        let share = 100.0 * v as f64 / n as f64;
        let _ = writeln!(out, "  {name:<28} {n:>8} {v:>8} {share:>7.0}%");
    };
    row("all apps", (all, on_vision));
    for (exe, counts) in &apps {
        row(exe, *counts);
    }
}

/// What chose the monitor with the shortest labels, why gaze didn't, and
/// the share of actions on that monitor against the cursor's (M4's step
/// 7). Only invokes logged since, which say what chose.
fn push_choices(out: &mut String, lines: &[(&InvokeRecord, &ChoiceRecord)]) {
    if lines.is_empty() {
        return;
    }
    const CHOOSERS: [(&str, &str); 3] = [
        ("gaze", "gaze"),
        ("cursor", "the cursor"),
        ("primary", "the primary"),
    ];
    let share = |k: usize, n: usize| 100.0 * k as f64 / n as f64;
    let _ = writeln!(
        out,
        "\n{:<30} {:>8} {:>8}",
        "Shortest labels chosen by", "invokes", "share"
    );
    for (name, words) in CHOOSERS {
        let k = lines
            .iter()
            .filter(|(_, c)| c.chosen_by.as_deref() == Some(name))
            .count();
        if k > 0 {
            let s = share(k, lines.len());
            let _ = writeln!(out, "  {words:<28} {k:>8} {s:>7.0}%");
        }
    }
    let mut why: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, c) in lines {
        if let Some(w) = c.gaze_unused.as_deref() {
            *why.entry(w).or_default() += 1;
        }
    }
    if !why.is_empty() {
        let mut most: Vec<(&str, usize)> = why.into_iter().collect();
        most.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let words: Vec<String> = most.iter().map(|(w, n)| format!("{w} {n}")).collect();
        let _ = writeln!(out, "  Gaze didn't choose: {}.", words.join(", "));
    }
    let gazed: Vec<&ChoiceRecord> = lines
        .iter()
        .map(|(_, c)| *c)
        .filter(|c| c.gaze_monitor.is_some())
        .collect();
    let age = row_of(gazed.iter().filter_map(|c| c.gaze_age_ms).collect());
    let confidence = row_of(gazed.iter().filter_map(|c| c.gaze_confidence).collect());
    if age.is_some() || confidence.is_some() {
        let _ = writeln!(
            out,
            "\n{:<30} {:>8} {:>8} {:>8} {:>6}",
            "Gaze's estimate at the hotkey", "p50", "p95", "max", "n"
        );
        if let Some(r) = age {
            push_row(out, "age, ms", &r);
        }
        if let Some(r) = confidence {
            let _ = writeln!(
                out,
                "  {:<28} {:>8.2} {:>8.2} {:>8.2} {:>6}",
                "confidence", r.p50, r.p95, r.max, r.n
            );
        }
    }

    struct Acted<'a> {
        on: u32,
        labels: Option<u32>,
        cursor: Option<u32>,
        by: Option<&'a str>,
    }
    let acted: Vec<Acted> = lines
        .iter()
        .filter(|(r, _)| ACTIONS.contains(&r.outcome.as_str()))
        .filter_map(|(r, c)| {
            Some(Acted {
                on: r.target.target_monitor?,
                labels: r.monitor,
                cursor: c.cursor_monitor,
                by: c.chosen_by.as_deref(),
            })
        })
        .collect();
    if acted.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\n{:<30} {:>8} {:>14} {:>14}",
        "Actions on the monitor of", "actions", "short labels", "the cursor"
    );
    for (name, words) in [("", "all")].into_iter().chain(CHOOSERS) {
        let rows: Vec<_> = acted
            .iter()
            .filter(|a| name.is_empty() || a.by == Some(name))
            .collect();
        let n = rows.len();
        if n == 0 {
            continue;
        }
        let labels = rows.iter().filter(|a| a.labels == Some(a.on)).count();
        let cursor = rows.iter().filter(|a| a.cursor == Some(a.on)).count();
        let words = if name.is_empty() {
            words.to_owned()
        } else {
            format!("{words} chose")
        };
        let _ = writeln!(
            out,
            "  {words:<28} {n:>8} {labels:>7} {:>5.0}% {cursor:>7} {:>5.0}%",
            share(labels, n),
            share(cursor, n)
        );
    }
}

/// The actions that went to one kind of window.
#[derive(Default)]
struct ActedOn {
    /// In the order of `ACTIONS`.
    counts: [usize; 4],
    monitors: BTreeSet<u32>,
}

const ACTIONS: [&str; 4] = ["click", "right_click", "double_click", "move"];

/// The actions per window they went to, and on which monitors.
fn push_targets(out: &mut String, shown: &[&InvokeRecord]) {
    let mut targets: BTreeMap<(&str, &str), ActedOn> = BTreeMap::new();
    for r in shown {
        let Some(exe) = r.target.target_exe.as_deref() else {
            continue;
        };
        let Some(action) = ACTIONS.iter().position(|a| *a == r.outcome) else {
            continue;
        };
        let class = r.target.target_class.as_deref().unwrap_or("?");
        let t = targets.entry((exe, class)).or_default();
        t.counts[action] += 1;
        t.monitors.extend(r.target.target_monitor);
    }
    if targets.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "\n{:<42} {:>6} {:>6} {:>6} {:>6}  displays",
        "Acted on", "click", "right", "double", "move"
    );
    for ((exe, class), t) in &targets {
        let [click, right, double, mv] = t.counts;
        let name = format!("{exe} {class}");
        let monitors: Vec<String> = t.monitors.iter().map(u32::to_string).collect();
        let _ = writeln!(
            out,
            "  {name:<40} {click:>6} {right:>6} {double:>6} {mv:>6}  {}",
            monitors.join(", ")
        );
    }
}

/// How often accessibility had nothing for a monitor, and why, over every
/// line: those with hints and those without (D-077).
fn push_unavailable(out: &mut String, records: &[(InvokeRecord, ChoiceRecord)]) {
    let blind = records
        .iter()
        .filter(|(r, _)| !r.a11y_unavailable.is_empty())
        .count();
    if blind == 0 {
        return;
    }
    let mut why: BTreeMap<&str, usize> = BTreeMap::new();
    for u in records.iter().flat_map(|(r, _)| &r.a11y_unavailable) {
        *why.entry(u.why.as_str()).or_default() += 1;
    }
    let monitors: usize = why.values().sum();
    let reasons: Vec<String> = why.iter().map(|(w, n)| format!("{w} {n}")).collect();
    let _ = writeln!(
        out,
        "Accessibility unavailable in {blind} of {} invokes, on {monitors} monitor{}: {}.",
        records.len(),
        if monitors == 1 { "" } else { "s" },
        reasons.join(", ")
    );
}

/// The report for the lines of an `invokes.jsonl`.
pub fn report(text: &str) -> String {
    let mut records = Vec::new();
    let mut skipped = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<InvokeRecord>(line) {
            Ok(r) => {
                // The Mac's lines, and older ones, have none of it.
                let c = serde_json::from_str::<ChoiceRecord>(line).unwrap_or_default();
                records.push((r, c));
            }
            Err(_) => skipped += 1,
        }
    }
    let shown: Vec<&InvokeRecord> = records
        .iter()
        .map(|(r, _)| r)
        .filter(|r| r.hints > 0)
        .collect();
    let chosen: Vec<(&InvokeRecord, &ChoiceRecord)> = records
        .iter()
        .filter(|(r, c)| r.hints > 0 && c.chosen_by.is_some())
        .map(|(r, c)| (r, c))
        .collect();

    let mut out = String::new();
    let _ = writeln!(out, "{} invokes with hints", shown.len());
    let nothing = records
        .iter()
        .filter(|(r, _)| r.outcome == "nothing")
        .count();
    if nothing > 0 {
        let _ = writeln!(out, "{nothing} presses with nothing to hint");
    }
    if skipped > 0 {
        let _ = writeln!(out, "({skipped} lines skipped: not invoke records)");
    }
    push_unavailable(&mut out, &records);
    push_dropped(&mut out, &records);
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
    for (name, get) in STEPS.iter().chain([&T1, &T2]) {
        if let Some(r) = row(&shown, *get) {
            push_row(&mut out, name, &r);
        }
    }
    let with_vision: Vec<&InvokeRecord> = shown
        .iter()
        .copied()
        .filter(|r| r.vision_hints.is_some())
        .collect();
    if !with_vision.is_empty() {
        let _ = writeln!(
            out,
            "\n{:<30} {:>8} {:>8} {:>8} {:>6}",
            "Vision at the hotkey", "p50", "p95", "max", "n"
        );
        for (name, get) in &VISION {
            if let Some(r) = row(&with_vision, *get) {
                push_row(&mut out, name, &r);
            }
        }
        let refreshed = with_vision
            .iter()
            .filter(|r| r.refresh.tiles_wanted.is_some())
            .count();
        let late = with_vision
            .iter()
            .filter(|r| r.refresh.tiles_late.is_some_and(|n| n > 0))
            .count();
        let not_back = with_vision
            .iter()
            .filter(|r| r.refresh.tiles_reading.is_some_and(|n| n > 0))
            .count();
        let _ = writeln!(
            out,
            "  Invokes with a refresh: {refreshed} of {}; with tiles late: {late}; \
             with a read not back by the deadline: {not_back}.",
            with_vision.len()
        );
    }

    let mut by_app: BTreeMap<&str, Vec<&InvokeRecord>> = BTreeMap::new();
    for r in &shown {
        by_app.entry(r.exe.as_str()).or_default().push(r);
    }
    let measured = shown.iter().any(|r| r.t2_ms.is_some());
    let (first_paint, get) = if measured { T2 } else { T1 };
    let short = if measured { "t2" } else { "t1" };
    header(&mut out, &format!("Per app, hotkey to {short}"));
    for (exe, rs) in &by_app {
        if let Some(r) = row(rs, get) {
            push_row(&mut out, exe, &r);
        }
    }

    let mut by_monitor: BTreeMap<u32, Vec<&InvokeRecord>> = BTreeMap::new();
    for r in &shown {
        if let Some(m) = r.monitor {
            by_monitor.entry(m).or_default().push(r);
        }
    }
    if !by_monitor.is_empty() {
        header(&mut out, &format!("Per monitor, hotkey to {short}"));
        for (m, rs) in &by_monitor {
            if let Some(r) = row(rs, get) {
                push_row(&mut out, &format!("display {m}"), &r);
            }
        }
    }
    push_targets(&mut out, &shown);
    push_sources(&mut out, &shown);
    push_choices(&mut out, &chosen);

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
    use hootkey_core::{MonitorId, Timestamp};
    use hootkey_engine::{ChosenBy, Unavailable, UnavailableMonitors};
    use hootkey_gaze::{GazeEstimate, GazeRead, GazeStatus, MonitorOrder};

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

    fn acted(outcome: &str, monitor: u32, target_monitor: u32, exe: &str, class: &str) -> String {
        InvokeRecord {
            monitor: Some(monitor),
            outcome: outcome.into(),
            target: Target {
                target_monitor: Some(target_monitor),
                target_exe: Some(exe.into()),
                target_class: Some(class.into()),
                ..Target::default()
            },
            ..rec("claude.exe", f64::from(monitor), 100)
        }
        .to_line()
    }

    #[test]
    fn the_report_has_monitors_and_where_actions_went() {
        let chrome = ("chrome.exe", "Chrome_WidgetWin_1");
        let lines = [
            acted("click", 5, 6, chrome.0, chrome.1),
            acted("click", 1, 1, chrome.0, chrome.1),
            acted("right_click", 5, 5, "explorer.exe", "CabinetWClass"),
            acted("cancel", 5, 5, "Code.exe", "Chrome_WidgetWin_1"),
            rec("Slack.exe", 2.0, 100).to_line(),
        ];
        let text = report(&lines.join("\n"));
        let line = |start: &str| {
            let found = text.lines().find(|l| l.trim_start().starts_with(start));
            let words: Vec<&str> = found.unwrap_or("").split_whitespace().collect();
            words.join(" ")
        };
        assert_eq!(line("display 1"), "display 1 1.0 1.0 1.0 1");
        assert_eq!(line("display 5"), "display 5 5.0 5.0 5.0 3");
        assert_eq!(
            line("chrome.exe Chrome"),
            "chrome.exe Chrome_WidgetWin_1 2 0 0 0 1, 6"
        );
        assert_eq!(
            line("explorer.exe Cabinet"),
            "explorer.exe CabinetWClass 0 1 0 0 5"
        );
        assert!(!text.contains("Code.exe"), "a cancel acts on nothing");
    }

    #[test]
    fn lines_from_before_monitors_were_recorded_still_parse() {
        let old = r#"{"unix_ms":1,"exe":"chrome.exe","hints":3,"t1_ms":4.0,"outcome":"click"}"#;
        let r: InvokeRecord = serde_json::from_str(old).unwrap();
        assert_eq!((r.monitor, &r.target), (None, &Target::default()));
        assert!(
            !r.to_line().contains("target_"),
            "left out without a target"
        );
        let text = report(old);
        assert!(!text.contains("Per monitor") && !text.contains("Acted on"));
        assert!(!text.contains("Vision at the hotkey") && !text.contains("vision hints"));
        assert!(!text.contains("chosen by") && !text.contains("Actions on the monitor"));
        assert!(!r.to_line().contains("tiles_") && !r.to_line().contains("vision"));
        assert!(r.a11y_unavailable.is_empty());
        assert!(!text.contains("nothing to hint") && !text.contains("unavailable"));
    }

    fn blind(display: u32, why: &str) -> UnavailableRecord {
        UnavailableRecord {
            display,
            why: why.into(),
        }
    }

    #[test]
    fn where_accessibility_had_nothing_round_trips_and_is_left_out_without_it() {
        let r = InvokeRecord {
            a11y_unavailable: vec![blind(2, "no_window_list")],
            ..rec("chrome.exe", 3.0, 150)
        };
        let line = r.to_line();
        assert!(
            line.contains(r#""a11y_unavailable":[{"display":2,"why":"no_window_list"}]"#),
            "{line}"
        );
        assert_eq!(serde_json::from_str::<InvokeRecord>(&line).unwrap(), r);
        assert!(
            !rec("chrome.exe", 3.0, 150)
                .to_line()
                .contains("a11y_unavailable")
        );
    }

    #[test]
    fn the_engines_unavailable_monitors_become_display_numbers_and_names() {
        let mut u = UnavailableMonitors::default();
        u.push(MonitorId(2), Unavailable::NoWindowList);
        u.push(MonitorId(1), Unavailable::UnknownMonitor);
        assert_eq!(
            UnavailableRecord::of(u),
            [blind(2, "no_window_list"), blind(1, "unknown_monitor")]
        );
    }

    #[test]
    fn the_report_counts_presses_with_nothing_and_where_accessibility_had_nothing() {
        let line = |outcome: &str, hints: usize, why: Vec<UnavailableRecord>| {
            InvokeRecord {
                outcome: outcome.into(),
                a11y_unavailable: why,
                ..rec("claude.exe", 5.0, hints)
            }
            .to_line()
        };
        let lines = [
            line("click", 100, vec![]),
            line("cancel", 40, vec![blind(2, "no_window_list")]),
            line(
                "nothing",
                0,
                vec![blind(1, "no_window_list"), blind(2, "unknown_monitor")],
            ),
            line("nothing", 0, vec![]),
        ];
        let text = report(&lines.join("\n"));
        assert!(
            text.starts_with("2 invokes with hints\n2 presses with nothing to hint\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "Accessibility unavailable in 2 of 4 invokes, on 3 monitors: \
                 no_window_list 2, unknown_monitor 1."
            ),
            "{text}"
        );
    }

    fn vision_rec(exe: &str, source: &str, vision_hints: usize, late: u32) -> InvokeRecord {
        InvokeRecord {
            vision_ms: Some(4.0),
            vision_hints: Some(vision_hints),
            vision_boxes: Some(vision_hints * 2),
            refresh: RefreshRecord {
                tiles_wanted: Some(10),
                wanted_ours: Some(4),
                wanted_due: Some(6),
                reads: Some(1),
                tiles_read: Some(10),
                tiles_reading: Some(late),
                tiles_hashed: Some(10 - late),
                tiles_searched: Some(2),
                tiles_late: Some(late),
                refresh_start_ms: Some(0.3),
                read_ms: Some(2.0),
                hash_ms: Some(1.0),
                search_ms: Some(3.0),
                refresh_end_ms: Some(7.0),
                ..RefreshRecord::default()
            },
            source: Some(source.into()),
            target: Target {
                target_exe: Some(exe.into()),
                ..Target::default()
            },
            ..rec("claude.exe", 20.0, 100)
        }
    }

    #[test]
    fn the_report_has_vision_at_the_hotkey_and_its_share_of_actions() {
        let lines = [
            vision_rec("photoshop.exe", "vision", 30, 0),
            vision_rec("photoshop.exe", "vision", 30, 2),
            vision_rec("photoshop.exe", "a11y", 30, 0),
            vision_rec("chrome.exe", "a11y", 2, 0),
            // Before step 8: in neither.
            rec("chrome.exe", 3.0, 100),
        ]
        .map(|r| r.to_line());
        let back: InvokeRecord = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(back, vision_rec("photoshop.exe", "vision", 30, 2));

        let text = report(&lines.join("\n"));
        let line = |start: &str| {
            text.lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                .find(|l| l.starts_with(start))
                .unwrap_or_default()
        };
        assert_eq!(
            line("waiting for vision"),
            "waiting for vision 4.0 4.0 4.0 4"
        );
        assert_eq!(line("late"), "late 0.0 2.0 2.0 4");
        assert_eq!(line("reads"), "reads 1.0 1.0 1.0 4");
        assert_eq!(
            line("changed under our hints"),
            "changed under our hints 4.0 4.0 4.0 4"
        );
        assert_eq!(line("due"), "due 6.0 6.0 6.0 4");
        // Reasons no invoke logged have no row.
        assert_eq!(line("hot "), "");
        assert_eq!(
            line("in a read not back"),
            "in a read not back 0.0 2.0 2.0 4"
        );
        assert_eq!(line("vision hints"), "vision hints 30.0 30.0 30.0 4");
        assert!(
            text.contains(
                "Invokes with a refresh: 4 of 4; with tiles late: 1; \
                 with a read not back by the deadline: 1."
            ),
            "{text}"
        );
        assert_eq!(line("all apps"), "all apps 4 2 50%");
        assert_eq!(line("photoshop.exe 3"), "photoshop.exe 3 2 67%");
        assert_eq!(line("chrome.exe 1"), "chrome.exe 1 0 0%");
        // From before D-079: no counts, and no line about them.
        assert!(!lines[1].contains("vision_dropped"));
        assert!(!text.contains("windows gone"), "{text}");
    }

    #[test]
    fn the_report_counts_the_hints_left_out_on_windows_gone() {
        let with = |boxes, hints| InvokeRecord {
            vision_dropped: Some(boxes),
            vision_dropped_hints: Some(hints),
            ..vision_rec("explorer.exe", "a11y", 2, 10)
        };
        let lines = [
            with(320, 171),
            with(0, 0),
            // All where accessibility has its own: none would have been one.
            with(5, 0),
            vision_rec("chrome.exe", "a11y", 2, 0),
            // Right after a switch: nothing was left to show.
            InvokeRecord {
                hints: 0,
                outcome: "nothing".into(),
                ..with(40, 30)
            },
        ]
        .map(|r| r.to_line());
        let back: InvokeRecord = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(back, with(320, 171));

        let has = |text: &str, want: &str| {
            assert!(
                text.lines()
                    .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                    .any(|l| l == want),
                "{want:?} not in\n{text}"
            );
        };
        let text = report(&lines.join("\n"));
        // The table is of invokes with hints, as its times are.
        has(&text, "boxes of windows gone 5.0 320.0 320.0 3");
        has(&text, "hints but for that 0.0 171.0 171.0 3");
        has(
            &text,
            "Invokes that left out hints on windows gone: 2 of 4, 201 hints in all.",
        );
        // With no other invokes, too.
        has(
            &report(&lines[4]),
            "Invokes that left out hints on windows gone: 1 of 1, 30 hints in all.",
        );
    }

    fn ids(v: &[u32]) -> MonitorOrder {
        MonitorOrder::new(v.iter().map(|&i| MonitorId(i)))
    }

    #[test]
    fn a_choice_is_logged_with_gazes_numbers_rounded() {
        let at = Timestamp(10_000_000_000);
        let newest = GazeEstimate {
            monitor: MonitorId(1),
            confidence: 0.554_32,
            yaw_deg: 20.123_4,
            pitch_deg: -4.567_8,
            at: Timestamp(at.0 - 123_456_789),
            order: ids(&[1, 6, 5]),
        };
        let choice = Choice {
            order: ids(&[5]),
            by: ChosenBy::Cursor,
            cursor: Some(MonitorId(5)),
            gaze: GazeRead {
                at,
                status: GazeStatus::Tracking,
                newest: Some(newest),
                usable: false,
            },
        };
        let c = ChoiceRecord::new(&choice);
        assert_eq!(
            c,
            ChoiceRecord {
                chosen_by: Some("cursor".into()),
                cursor_monitor: Some(5),
                gaze_monitor: Some(1),
                gaze_order: Some(vec![1, 6, 5]),
                gaze_confidence: Some(0.554),
                gaze_age_ms: Some(123.5),
                gaze_yaw: Some(20.12),
                gaze_pitch: Some(-4.57),
                gaze_unused: Some("unsure".into()),
            }
        );

        let r = rec("chrome.exe", 3.0, 150);
        let line = r.to_line_with(&c);
        assert!(!line.contains('\n'));
        assert!(line.contains(r#""chosen_by":"cursor""#), "{line}");
        let back: InvokeRecord = serde_json::from_str(&line).unwrap();
        assert_eq!(back, r);
        let back: ChoiceRecord = serde_json::from_str(&line).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn with_gaze_off_the_line_says_only_what_chose_and_why() {
        let choice = Choice {
            order: ids(&[6]),
            by: ChosenBy::Primary,
            cursor: None,
            gaze: GazeRead::off(Timestamp(1)),
        };
        let c = ChoiceRecord::new(&choice);
        let line = rec("chrome.exe", 3.0, 150).to_line_with(&c);
        assert!(
            line.contains(r#""chosen_by":"primary""#) && line.contains(r#""gaze_unused":"off""#),
            "{line}"
        );
        assert!(!line.contains("cursor_monitor") && !line.contains("gaze_monitor"));
    }

    fn chose(line: String, c: ChoiceRecord) -> String {
        let r: InvokeRecord = serde_json::from_str(&line).unwrap();
        r.to_line_with(&c)
    }

    fn gazed(confidence: f64, age_ms: f64) -> ChoiceRecord {
        ChoiceRecord {
            chosen_by: Some("gaze".into()),
            cursor_monitor: Some(5),
            gaze_monitor: Some(1),
            gaze_order: Some(vec![1, 6, 5]),
            gaze_confidence: Some(confidence),
            gaze_age_ms: Some(age_ms),
            gaze_yaw: Some(20.0),
            gaze_pitch: Some(-4.0),
            gaze_unused: None,
        }
    }

    #[test]
    fn the_report_has_what_chose_and_where_actions_went_against_the_cursor() {
        let chrome = ("chrome.exe", "Chrome_WidgetWin_1");
        let unsure = ChoiceRecord {
            chosen_by: Some("cursor".into()),
            gaze_unused: Some("unsure".into()),
            ..gazed(0.55, 250.0)
        };
        let off = ChoiceRecord {
            chosen_by: Some("primary".into()),
            gaze_unused: Some("off".into()),
            ..ChoiceRecord::default()
        };
        let lines = [
            // Gaze chose the left; the click went there, not to the cursor's.
            chose(acted("click", 1, 1, chrome.0, chrome.1), gazed(0.9, 40.0)),
            // Gaze chose the left; the click went to the cursor's.
            chose(acted("click", 1, 5, chrome.0, chrome.1), gazed(0.8, 60.0)),
            chose(acted("click", 5, 5, chrome.0, chrome.1), unsure),
            chose(acted("cancel", 6, 6, chrome.0, chrome.1), off),
            // From before step 7, or the Mac: in none of it.
            acted("click", 5, 5, chrome.0, chrome.1),
        ];
        let text = report(&lines.join("\n"));
        let has = |want: &str| {
            text.lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                .any(|l| l == want)
        };
        for want in [
            "Shortest labels chosen by invokes share",
            "gaze 2 50%",
            "the cursor 1 25%",
            "the primary 1 25%",
            "Gaze didn't choose: off 1, unsure 1.",
            "age, ms 60.0 250.0 250.0 3",
            "confidence 0.80 0.90 0.90 3",
            "all 3 2 67% 2 67%",
            "gaze chose 2 1 50% 1 50%",
            "the cursor chose 1 1 100% 1 100%",
        ] {
            assert!(has(want), "{want:?} not in\n{text}");
        }
        assert!(
            !text.contains("the primary chose"),
            "a cancel acts on nothing"
        );
    }

    #[test]
    fn an_empty_log_says_so() {
        assert_eq!(report(""), "0 invokes with hints\n");
    }
}
