// SPDX-License-Identifier: GPL-3.0-or-later
//! `invokes.jsonl`: one line per invoke with the time of each step, and
//! `hootkey report`, which turns the file into p50, p95 and max per step.
//! The lines hold executable names, counts and times: never titles, text or
//! pixels. Also what chose the monitor with the shortest labels, and gaze's
//! numbers: angles, never camera frames. On Windows since M4's step 7, and
//! on the Mac since step 12.
//! Since D-077, a press with nothing to hint has a line too, and a line
//! names the monitors accessibility had nothing for, and why.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hootkey_core::{MonitorId, Source, Timestamp};
use hootkey_engine::{Action, Choice, ChosenBy, InvokeStats, UnavailableMonitors};
use hootkey_overlay::Presented;
use serde::{Deserialize, Serialize};

use crate::jsonl;

/// How an invoke ended. The log keeps every version's lines, so a name once
/// written stays as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Click,
    RightClick,
    DoubleClick,
    Move,
    /// Esc or the hotkey again, or Hootkey stopping with the hints up, as for
    /// a display change or `hootkey quit`: on Windows since #90, which wrote
    /// no line before. Pause, Reload and Quit in the tray or menu bar are
    /// [`Self::Mouse`]: the click that opens the menu ends the hints first.
    Cancel,
    Error,
    /// The keyboard was released with hints up.
    Released,
    /// The user's mouse took the hints down (D-064).
    Mouse,
    /// Another app came to the front (D-064)...
    App,
    /// ...or another Space did, on the Mac.
    Space,
    /// A label typed, but its window had changed, so nothing was clicked
    /// (D-064).
    Stale,
    /// No hints to show (D-077).
    Nothing,
    /// One this version doesn't know, from another version's line. Only
    /// read, never written.
    #[default]
    #[serde(other)]
    Unknown,
}

impl Ending {
    /// What was done at a hint; None if nothing was, or nothing known.
    fn action(self) -> Option<Action> {
        match self {
            Self::Click => Some(Action::Click),
            Self::RightClick => Some(Action::RightClick),
            Self::DoubleClick => Some(Action::DoubleClick),
            Self::Move => Some(Action::Move),
            Self::Cancel
            | Self::Error
            | Self::Released
            | Self::Mouse
            | Self::App
            | Self::Space
            | Self::Stale
            | Self::Nothing
            | Self::Unknown => None,
        }
    }
}

impl From<Action> for Ending {
    fn from(a: Action) -> Self {
        match a {
            Action::Click => Self::Click,
            Action::RightClick => Self::RightClick,
            Action::DoubleClick => Self::DoubleClick,
            Action::Move => Self::Move,
        }
    }
}

/// Its name in the line, for `hootkey.log`.
impl fmt::Display for Ending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.serialize(f)
    }
}

/// Where the hint acted on came from. Its names stay, as [`Ending`]'s do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintSource {
    A11y,
    Vision,
    /// As [`Ending::Unknown`].
    #[serde(other)]
    Unknown,
}

impl From<Source> for HintSource {
    fn from(s: Source) -> Self {
        match s {
            Source::Accessibility => Self::A11y,
            Source::Vision => Self::Vision,
        }
    }
}

/// What chose the monitor with the shortest labels, in the order the report
/// has them. Its names stay, as [`Ending`]'s do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Chooser {
    Gaze,
    Cursor,
    Primary,
    /// As [`Ending::Unknown`].
    #[serde(other)]
    Unknown,
}

impl Chooser {
    /// In the report.
    fn words(self) -> &'static str {
        match self {
            Self::Gaze => "gaze",
            Self::Cursor => "the cursor",
            Self::Primary => "the primary",
            Self::Unknown => "something unknown",
        }
    }
}

impl From<ChosenBy> for Chooser {
    fn from(by: ChosenBy) -> Self {
        match by {
            ChosenBy::Gaze => Self::Gaze,
            ChosenBy::Cursor => Self::Cursor,
            ChosenBy::Primary => Self::Primary,
        }
    }
}

/// One invoke, from the hotkey to its click or cancel. Times in ms.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InvokeRecord {
    /// When the hotkey was pressed, in ms since the Unix epoch.
    pub unix_ms: u64,
    /// The foreground app's executable name.
    pub exe: String,
    /// The monitor that got the shortest labels, which t1 and t2 are for,
    /// by display number. Before M4's step 7 on Windows and step 12 on the
    /// Mac, the cursor's; since, [`ChoiceRecord`] says what chose it.
    pub monitor: Option<u32>,
    pub hints: usize,
    /// Elements that got no hint, as the alphabet has too few keys to label
    /// them all. Left out when there are none, and by the versions before it,
    /// which showed no hints at all then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_out: Option<usize>,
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
    /// The monitors whose hints couldn't be drawn, by display number, as
    /// after a GPU reset (#83). Left out when there are none, and by the
    /// versions before it, which didn't know.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub undrawn: Vec<u32>,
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
    /// Of `vision_dropped`, those that would have been hints, whether or not
    /// the alphabet had labels left for them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_dropped_hints: Option<usize>,
    /// What vision's refresh of `monitor` did at the hotkey.
    #[serde(flatten)]
    pub refresh: RefreshRecord,
    pub outcome: Ending,
    /// Where the hint acted on came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<HintSource>,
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
/// the hotkey (M4's step 7, and step 12 on the Mac). Each `None` in older
/// lines.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChoiceRecord {
    /// What chose [`InvokeRecord::monitor`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_by: Option<Chooser>,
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
    pub fn new(c: &Choice) -> Self {
        let newest = c.gaze.newest.any();
        Self {
            chosen_by: Some(c.by.into()),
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
    /// The line without what chose its monitor, as lines were before M4's
    /// step 7: for tests.
    #[cfg(test)]
    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The line with what chose its monitor, as both apps write it.
    pub fn to_line_with(&self, choice: &ChoiceRecord) -> String {
        serde_json::to_string(&LineWith {
            record: self,
            choice,
        })
        .unwrap_or_default()
    }
}

/// The overlay's marker appeared on `monitor` in the colour of shows with
/// this parity, in the frame put on screen `at`: `--measure` only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerSeen {
    pub monitor: MonitorId,
    /// `show % 2` of the show that painted it (see [`Presented::show`]).
    pub parity: u64,
    pub at: Timestamp,
}

/// An invoke the engine handled, until its line is written.
#[derive(Clone, Debug)]
pub struct Invoke {
    pub stats: InvokeStats,
    /// The foreground app's executable name.
    pub exe: String,
    /// When the hotkey was pressed, in ms since the Unix epoch.
    pub unix_ms: u64,
    /// Keys typed after the hotkey.
    pub keys: u32,
    /// Where the hint acted on came from.
    pub source: Option<Source>,
}

/// How an invoke ended, and what the app knows of it beside the engine.
#[derive(Debug)]
pub struct Ended {
    pub outcome: Ending,
    pub at: Timestamp,
    pub target: Target,
    pub composing: Option<Composing>,
    /// Vision runs. Without it, nothing of it is logged.
    pub vision: bool,
}

/// What composing the snapshots at the hotkey took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Composing {
    pub list: Duration,
    pub compose: Duration,
    /// `None` where the provider doesn't count them.
    pub occluded: Option<usize>,
    pub unwalked: usize,
}

impl Invoke {
    /// For the invoke `stats` describes, at `now`. `front` gives the app in
    /// front, and is asked only once the clock has been read, which it would
    /// otherwise put off.
    pub fn new(stats: InvokeStats, now: Timestamp, front: impl FnOnce() -> Option<String>) -> Self {
        let ago = now.duration_since(stats.at);
        let unix_ms = SystemTime::now()
            .checked_sub(ago)
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        Self {
            stats,
            exe: front().unwrap_or_else(|| "?".into()),
            unix_ms,
            keys: 0,
            source: None,
        }
    }

    /// Its line, with the frames the overlay `presented` since the last one,
    /// and the markers `seen`.
    pub fn record(
        self,
        ended: Ended,
        presented: &[Presented],
        seen: &[MarkerSeen],
    ) -> InvokeRecord {
        let s = self.stats;
        let frame = s.first_frame(presented);
        let t1 = frame.map(|x| x.at);
        // On screen: the first frame with this show's marker colour.
        let t2 = frame.and_then(|f| {
            seen.iter()
                .filter(|m| m.monitor == s.target && m.parity == f.show % 2 && m.at >= s.at)
                .map(|m| m.at)
                .min()
        });
        let refresh = s
            .refresh
            .map_or_else(RefreshRecord::default, |r| RefreshRecord {
                tiles_wanted: Some(r.wanted),
                wanted_blind: Some(r.why.blind),
                wanted_ours: Some(r.why.ours),
                wanted_hot: Some(r.why.hot),
                wanted_unsettled: Some(r.why.unsettled),
                wanted_waiting: Some(r.why.waiting),
                wanted_due: Some(r.why.due),
                reads: Some(r.reads),
                tiles_read: Some(r.read),
                tiles_reading: Some(r.reading),
                tiles_hashed: Some(r.hashed),
                tiles_searched: Some(r.searched),
                tiles_late: Some(r.late),
                refresh_start_ms: Some(ms(r.started)),
                read_ms: Some(ms(r.read_time)),
                hash_ms: Some(ms(r.hash_time)),
                search_ms: Some(ms(r.search_time)),
                refresh_end_ms: Some(ms(r.ended)),
            });
        let (c, vision) = (ended.composing, ended.vision);
        InvokeRecord {
            unix_ms: self.unix_ms,
            exe: self.exe,
            monitor: Some(s.target.0),
            hints: s.hints,
            left_out: (s.left_out > 0).then_some(s.left_out),
            complete: s.complete(),
            a11y_unavailable: UnavailableRecord::of(s.unavailable),
            snapshot_age_ms: ms_between(s.oldest_snapshot, s.at),
            queue_ms: ms_between(s.at, s.started),
            snapshot_ms: ms_between(s.started, s.snapshots),
            vision_ms: vision.then(|| ms_between(s.snapshots, s.vision)),
            labels_ms: ms_between(s.vision, s.labelled),
            show_ms: ms_between(s.labelled, s.shown),
            mark_ms: Some(ms_between(s.shown, s.marked)),
            t1_ms: t1.map(|t| ms_between(s.at, t)),
            t2_ms: t2.map(|t| ms_between(s.at, t)),
            undrawn: s.undrawn(presented).into_iter().map(|m| m.0).collect(),
            list_ms: c.map(|c| ms(c.list)),
            compose_ms: c.map(|c| ms(c.compose)),
            occluded: c.and_then(|c| c.occluded),
            unwalked: c.map(|c| c.unwalked),
            vision_hints: vision.then_some(s.vision_hints),
            vision_boxes: vision.then_some(s.vision_boxes),
            vision_dropped: vision.then_some(s.vision_dropped),
            vision_dropped_hints: vision.then_some(s.vision_dropped_hints),
            refresh,
            source: self.source.map(Into::into),
            outcome: ended.outcome,
            keys: self.keys,
            total_ms: ms_between(s.at, ended.at),
            target: ended.target,
        }
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn ms_between(a: Timestamp, b: Timestamp) -> f64 {
    ms(b.duration_since(a))
}

/// `invokes.jsonl`, opened at the first line, and again after one that
/// couldn't be written or a full file (`jsonl`).
#[derive(Debug)]
pub struct Lines {
    path: PathBuf,
    file: Option<File>,
    /// The most the file holds, in bytes.
    max: u64,
}

impl Lines {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            max: jsonl::MAX_BYTES,
        }
    }

    pub fn write(&mut self, line: &str) {
        let line = jsonl::whole(line);
        // Closed before the rename.
        self.file = self.file.take().filter(|f| {
            f.metadata()
                .is_ok_and(|m| !jsonl::is_full(m.len(), line.len(), self.max))
        });
        if self.file.is_none() {
            if let Err(e) = jsonl::rotate(&self.path, line.len(), self.max) {
                tracing::warn!("invokes.jsonl is full, and can't be renamed: {e}");
            }
            match jsonl::open(&self.path) {
                Ok(f) => self.file = Some(f),
                Err(e) => tracing::warn!("can't open invokes.jsonl: {e}"),
            }
        }
        if let Some(f) = &mut self.file
            && f.write_all(&line).is_err()
        {
            self.file = None;
        }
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
/// Where a short alphabet ran out of labels ([`InvokeRecord::left_out`]), it
/// may have taken fewer: some of those boxes would have got no label.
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
    let mut unknown = 0;
    for r in shown {
        let Some(source) = r.source else {
            continue;
        };
        let exe = r.target.target_exe.as_deref().unwrap_or("?");
        let a = apps.entry(exe).or_default();
        a.0 += 1;
        match source {
            HintSource::A11y => {}
            HintSource::Vision => a.1 += 1,
            HintSource::Unknown => unknown += 1,
        }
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
    if unknown > 0 {
        let _ = writeln!(
            out,
            "  Actions on hints from a source this version doesn't know: {unknown} of {all}."
        );
    }
}

/// What chose the monitor with the shortest labels, why gaze didn't, and
/// the share of actions on that monitor against the cursor's (M4's step
/// 7). Only invokes logged since, which say what chose.
fn push_choices(out: &mut String, lines: &[(&InvokeRecord, &ChoiceRecord)]) {
    if lines.is_empty() {
        return;
    }
    let share = |k: usize, n: usize| 100.0 * k as f64 / n as f64;
    let _ = writeln!(
        out,
        "\n{:<30} {:>8} {:>8}",
        "Shortest labels chosen by", "invokes", "share"
    );
    let mut choosers: BTreeMap<Chooser, usize> = BTreeMap::new();
    for by in lines.iter().filter_map(|(_, c)| c.chosen_by) {
        *choosers.entry(by).or_default() += 1;
    }
    for (by, k) in choosers {
        let (words, s) = (by.words(), share(k, lines.len()));
        let _ = writeln!(out, "  {words:<28} {k:>8} {s:>7.0}%");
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

    struct Acted {
        on: u32,
        labels: Option<u32>,
        cursor: Option<u32>,
        by: Option<Chooser>,
    }
    let acted: Vec<Acted> = lines
        .iter()
        .filter(|(r, _)| r.outcome.action().is_some())
        .filter_map(|(r, c)| {
            Some(Acted {
                on: r.target.target_monitor?,
                labels: r.monitor,
                cursor: c.cursor_monitor,
                by: c.chosen_by,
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
    let mut chose: BTreeMap<Chooser, Vec<&Acted>> = BTreeMap::new();
    for a in &acted {
        if let Some(by) = a.by {
            chose.entry(by).or_default().push(a);
        }
    }
    let all = ("all".to_owned(), acted.iter().collect());
    let each = chose
        .into_iter()
        .map(|(by, rows)| (format!("{} chose", by.words()), rows));
    for (words, rows) in std::iter::once(all).chain(each) {
        let n = rows.len();
        let labels = rows.iter().filter(|a| a.labels == Some(a.on)).count();
        let cursor = rows.iter().filter(|a| a.cursor == Some(a.on)).count();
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
    click: usize,
    right: usize,
    double: usize,
    mv: usize,
    monitors: BTreeSet<u32>,
}

/// The actions per window they went to, and on which monitors.
fn push_targets(out: &mut String, shown: &[&InvokeRecord]) {
    let mut targets: BTreeMap<(&str, &str), ActedOn> = BTreeMap::new();
    for r in shown {
        let Some(exe) = r.target.target_exe.as_deref() else {
            continue;
        };
        let Some(action) = r.outcome.action() else {
            continue;
        };
        let class = r.target.target_class.as_deref().unwrap_or("?");
        let t = targets.entry((exe, class)).or_default();
        *match action {
            Action::Click => &mut t.click,
            Action::RightClick => &mut t.right,
            Action::DoubleClick => &mut t.double,
            Action::Move => &mut t.mv,
        } += 1;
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
        let name = format!("{exe} {class}");
        let monitors: Vec<String> = t.monitors.iter().map(u32::to_string).collect();
        let _ = writeln!(
            out,
            "  {name:<40} {:>6} {:>6} {:>6} {:>6}  {}",
            t.click,
            t.right,
            t.double,
            t.mv,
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
                // Lines from before M4's step 7 on Windows, or step 12 on
                // the Mac, have none of it.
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
    let ended = |how| records.iter().filter(|(r, _)| r.outcome == how).count();
    let nothing = ended(Ending::Nothing);
    if nothing > 0 {
        let _ = writeln!(out, "{nothing} presses with nothing to hint");
    }
    let undrawn = records.iter().filter(|(r, _)| !r.undrawn.is_empty());
    let undrawn = undrawn.count();
    if undrawn > 0 {
        let _ = writeln!(
            out,
            "{undrawn} invokes with hints that couldn't be drawn on every monitor"
        );
    }
    if skipped > 0 {
        let _ = writeln!(out, "({skipped} lines skipped: not invoke records)");
    }
    let unknown = ended(Ending::Unknown);
    if unknown > 0 {
        let _ = writeln!(
            out,
            "({unknown} invokes ended in a way this version doesn't know)"
        );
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
    use std::fs;
    use std::path::Path;

    use hootkey_core::{MonitorId, Timestamp};
    use hootkey_engine::{ChosenBy, Unavailable, UnavailableMonitors};
    use hootkey_gaze::{GazeEstimate, GazeRead, GazeStatus, MonitorOrder, Newest};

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
            outcome: Ending::Click,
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

    /// Each is written under its name, and read back from it.
    fn assert_names<T>(names: &[(T, &str)])
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + fmt::Debug,
    {
        for (value, name) in names {
            let json = format!("\"{name}\"");
            assert_eq!(serde_json::to_string(value).unwrap(), json);
            assert_eq!(serde_json::from_str::<T>(&json).unwrap(), *value);
        }
    }

    /// The names in the logs there are, which must not change.
    #[test]
    fn outcomes_sources_and_choosers_keep_their_names_in_the_log() {
        let endings = [
            (Ending::Click, "click"),
            (Ending::RightClick, "right_click"),
            (Ending::DoubleClick, "double_click"),
            (Ending::Move, "move"),
            (Ending::Cancel, "cancel"),
            (Ending::Error, "error"),
            (Ending::Released, "released"),
            (Ending::Mouse, "mouse"),
            (Ending::App, "app"),
            (Ending::Space, "space"),
            (Ending::Stale, "stale"),
            (Ending::Nothing, "nothing"),
        ];
        assert_names(&endings);
        for (ending, name) in endings {
            assert_eq!(ending.to_string(), name, "in hootkey.log");
        }
        assert_names(&[(HintSource::A11y, "a11y"), (HintSource::Vision, "vision")]);
        assert_names(&[
            (Chooser::Gaze, "gaze"),
            (Chooser::Cursor, "cursor"),
            (Chooser::Primary, "primary"),
        ]);
    }

    #[test]
    fn the_engines_actions_and_choosers_keep_their_names_in_the_log() {
        for a in [
            Action::Click,
            Action::RightClick,
            Action::DoubleClick,
            Action::Move,
        ] {
            assert_eq!(Ending::from(a).action(), Some(a));
        }
        // The engine's own name is in hootkey.log, beside the line's.
        for by in [ChosenBy::Gaze, ChosenBy::Cursor, ChosenBy::Primary] {
            let logged = serde_json::to_value(Chooser::from(by)).unwrap();
            assert_eq!(logged, by.name());
        }
    }

    #[test]
    fn names_from_another_version_read_as_unknown_and_show_in_the_report() {
        let line = |outcome: &str, source: &str, by: &str| {
            format!(
                r#"{{"exe":"a.exe","hints":3,"monitor":1,"t1_ms":4.0,"outcome":"{outcome}","source":"{source}","chosen_by":"{by}","target_exe":"b.exe","target_monitor":1}}"#
            )
        };
        let newer = line("triple_click", "ocr", "voice");
        let r: InvokeRecord = serde_json::from_str(&newer).unwrap();
        let c: ChoiceRecord = serde_json::from_str(&newer).unwrap();
        assert_eq!(
            (r.outcome, r.source, c.chosen_by),
            (
                Ending::Unknown,
                Some(HintSource::Unknown),
                Some(Chooser::Unknown)
            )
        );
        // Only the names are unknown: the rest of the line is read.
        assert_eq!((r.hints, r.t1_ms), (3, Some(4.0)));

        let text = report(
            &[
                newer,
                line("click", "vision", "cursor"),
                line("click", "a11y", "voice"),
            ]
            .join("\n"),
        );
        let lines: Vec<String> = text
            .lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        for want in [
            "3 invokes with hints",
            "(1 invokes ended in a way this version doesn't know)",
            "b.exe ? 2 0 0 0 1",
            "all apps 3 1 33%",
            "Actions on hints from a source this version doesn't know: 1 of 3.",
            "the cursor 1 33%",
            "something unknown 2 67%",
            "all 2 2 100% 0 0%",
            "something unknown chose 1 1 100% 0 0%",
        ] {
            assert!(lines.iter().any(|l| l == want), "{want:?} not in\n{text}");
        }
        assert!(!text.contains("skipped"), "{text}");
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

    fn acted(outcome: Ending, monitor: u32, target_monitor: u32, exe: &str, class: &str) -> String {
        InvokeRecord {
            monitor: Some(monitor),
            outcome,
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
            acted(Ending::Click, 5, 6, chrome.0, chrome.1),
            acted(Ending::Click, 1, 1, chrome.0, chrome.1),
            acted(Ending::RightClick, 5, 5, "explorer.exe", "CabinetWClass"),
            acted(Ending::Cancel, 5, 5, "Code.exe", "Chrome_WidgetWin_1"),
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
        assert!(!text.contains("this version doesn't know"));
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
        let line = |outcome: Ending, hints: usize, why: Vec<UnavailableRecord>| {
            InvokeRecord {
                outcome,
                a11y_unavailable: why,
                ..rec("claude.exe", 5.0, hints)
            }
            .to_line()
        };
        let lines = [
            line(Ending::Click, 100, vec![]),
            line(Ending::Cancel, 40, vec![blind(2, "no_window_list")]),
            line(
                Ending::Nothing,
                0,
                vec![blind(1, "no_window_list"), blind(2, "unknown_monitor")],
            ),
            line(Ending::Nothing, 0, vec![]),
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

    fn vision_rec(exe: &str, source: HintSource, vision_hints: usize, late: u32) -> InvokeRecord {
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
            source: Some(source),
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
            vision_rec("photoshop.exe", HintSource::Vision, 30, 0),
            vision_rec("photoshop.exe", HintSource::Vision, 30, 2),
            vision_rec("photoshop.exe", HintSource::A11y, 30, 0),
            vision_rec("chrome.exe", HintSource::A11y, 2, 0),
            // Before step 8: in neither.
            rec("chrome.exe", 3.0, 100),
        ]
        .map(|r| r.to_line());
        let back: InvokeRecord = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(back, vision_rec("photoshop.exe", HintSource::Vision, 30, 2));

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
            ..vision_rec("explorer.exe", HintSource::A11y, 2, 10)
        };
        let lines = [
            with(320, 171),
            with(0, 0),
            // All where accessibility has its own: none would have been one.
            with(5, 0),
            vision_rec("chrome.exe", HintSource::A11y, 2, 0),
            // Right after a switch: nothing was left to show.
            InvokeRecord {
                hints: 0,
                outcome: Ending::Nothing,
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
                newest: Newest::Refused(newest),
            },
        };
        let c = ChoiceRecord::new(&choice);
        assert_eq!(
            c,
            ChoiceRecord {
                chosen_by: Some(Chooser::Cursor),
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

    /// `ms` after the hotkey, which came 10 s into the run.
    fn after(ms: u64) -> Timestamp {
        Timestamp(10_000_000_000 + ms * 1_000_000)
    }

    /// An invoke on monitor 5 with 12 hints, each step a ms longer than the
    /// one before.
    fn stats() -> InvokeStats {
        InvokeStats {
            at: after(0),
            started: after(1),
            snapshots: after(3),
            vision: after(6),
            labelled: after(10),
            shown: after(15),
            marked: after(21),
            hints: 12,
            left_out: 0,
            vision_hints: 4,
            vision_boxes: 9,
            vision_dropped: 3,
            vision_dropped_hints: 2,
            refresh: None,
            target: MonitorId(5),
            choice: Choice {
                order: ids(&[5]),
                by: ChosenBy::Cursor,
                cursor: Some(MonitorId(5)),
                gaze: GazeRead::off(after(0)),
            },
            composed_complete: true,
            unavailable: UnavailableMonitors::default(),
            oldest_snapshot: Timestamp(after(0).0 - 250_000_000),
        }
    }

    fn invoke(stats: InvokeStats) -> Invoke {
        Invoke::new(stats, stats.marked, || Some("Finder".into()))
    }

    fn ended(outcome: Ending, vision: bool) -> Ended {
        Ended {
            outcome,
            at: after(900),
            target: Target::default(),
            composing: None,
            vision,
        }
    }

    #[test]
    fn an_invoke_knows_its_app_and_when_its_hotkey_came() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let i = Invoke::new(stats(), after(5_000), || None);
        // The hotkey came 5 s before.
        let ago = now.as_millis() as i128 - i128::from(i.unix_ms);
        assert!((4_000..=5_000).contains(&ago), "{ago}");
        assert_eq!((i.exe.as_str(), i.keys, i.source), ("?", 0, None));
    }

    #[test]
    fn a_record_has_each_steps_time() {
        let mut i = invoke(stats());
        i.keys = 2;
        i.source = Some(Source::Accessibility);
        let unix_ms = i.unix_ms;
        let target = Target {
            target_exe: Some("Dock".into()),
            ..Target::default()
        };
        let ended = Ended {
            target: target.clone(),
            composing: Some(Composing {
                list: Duration::from_micros(1500),
                compose: Duration::from_micros(500),
                occluded: None,
                unwalked: 3,
            }),
            ..ended(Ending::Click, false)
        };
        let r = i.record(ended, &[], &[]);
        assert_eq!(
            r,
            InvokeRecord {
                unix_ms,
                exe: "Finder".into(),
                monitor: Some(5),
                hints: 12,
                complete: true,
                snapshot_age_ms: 250.0,
                queue_ms: 1.0,
                snapshot_ms: 2.0,
                labels_ms: 4.0,
                show_ms: 5.0,
                mark_ms: Some(6.0),
                list_ms: Some(1.5),
                compose_ms: Some(0.5),
                unwalked: Some(3),
                outcome: Ending::Click,
                source: Some(HintSource::A11y),
                keys: 2,
                total_ms: 900.0,
                target,
                // Vision doesn't run, so nothing of it is there.
                ..InvokeRecord::default()
            }
        );
        assert!(!r.to_line().contains("vision"), "{}", r.to_line());
    }

    #[test]
    fn with_vision_a_record_has_its_hints_and_its_refresh() {
        let mut s = stats();
        let r = s.refresh.insert(Default::default());
        (r.wanted, r.late, r.hashed) = (7, 1, 6);
        r.why.hot = 2;
        r.started = Duration::from_micros(250);
        r.ended = Duration::from_millis(9);
        let mut i = invoke(s);
        i.source = Some(Source::Vision);
        let r = i.record(ended(Ending::Move, true), &[], &[]);
        assert_eq!(r.vision_ms, Some(3.0));
        assert_eq!((r.vision_hints, r.vision_boxes), (Some(4), Some(9)));
        assert_eq!(
            (r.vision_dropped, r.vision_dropped_hints),
            (Some(3), Some(2))
        );
        assert_eq!(r.source, Some(HintSource::Vision));
        let f = &r.refresh;
        assert_eq!(
            (f.tiles_wanted, f.wanted_hot, f.tiles_hashed, f.tiles_late),
            (Some(7), Some(2), Some(6), Some(1))
        );
        assert_eq!(
            (f.refresh_start_ms, f.refresh_end_ms),
            (Some(0.25), Some(9.0))
        );
        // The composition's are there only with one.
        assert_eq!((r.list_ms, r.occluded, r.unwalked), (None, None, None));
    }

    #[test]
    fn hints_are_on_screen_with_the_first_marker_of_their_own_show() {
        let frame = |monitor, at, show| Presented {
            monitor: MonitorId(monitor),
            at: after(at),
            drawn: true,
            show,
        };
        let seen = |monitor, parity, at| MarkerSeen {
            monitor: MonitorId(monitor),
            parity,
            at: after(at),
        };
        let presented = [frame(6, 11, 3), frame(5, 16, 7), frame(5, 12, 7)];
        let times = |markers: &[MarkerSeen]| {
            let r = invoke(stats()).record(ended(Ending::Cancel, false), &presented, markers);
            (r.t1_ms, r.t2_ms)
        };
        // Another monitor's, and the colour of the show before, don't count.
        let markers = [
            seen(6, 1, 20),
            seen(5, 0, 22),
            seen(5, 1, 40),
            seen(5, 1, 30),
        ];
        assert_eq!(times(&markers), (Some(12.0), Some(30.0)));
        assert_eq!(times(&markers[..2]), (Some(12.0), None));
        // Without a frame of its own, neither is known.
        let r = invoke(stats()).record(ended(Ending::Cancel, false), &presented[..1], &markers);
        assert_eq!((r.t1_ms, r.t2_ms), (None, None));
    }

    #[test]
    fn a_line_counts_the_elements_left_without_a_label() {
        let line = |left_out| {
            let s = InvokeStats {
                left_out,
                ..stats()
            };
            let r = invoke(s).record(ended(Ending::Cancel, false), &[], &[]);
            assert_eq!(r.hints, 12);
            r.to_line()
        };
        let some = line(621);
        assert!(some.contains(r#""left_out":621"#), "{some}");
        let none = line(0);
        assert!(!none.contains("left_out"), "{none}");
        let read: InvokeRecord = serde_json::from_str(&none).unwrap();
        assert_eq!(read.left_out, None);
    }

    #[test]
    fn a_line_names_the_monitors_whose_hints_could_not_be_drawn() {
        let frame = |monitor, drawn| Presented {
            monitor: MonitorId(monitor),
            at: after(12),
            drawn,
            show: 1,
        };
        let record = |presented: &[Presented]| {
            invoke(stats()).record(ended(Ending::Cancel, false), presented, &[])
        };
        let failed = record(&[frame(5, false), frame(6, true)]);
        assert_eq!((failed.t1_ms, &failed.undrawn[..]), (None, &[5][..]));
        let line = failed.to_line();
        assert!(line.contains(r#""undrawn":[5]"#), "{line}");
        assert_eq!(serde_json::from_str::<InvokeRecord>(&line).unwrap(), failed);

        // As every line before the field: without it, and read as none.
        let fine = record(&[frame(5, true), frame(6, true)]).to_line();
        assert!(!fine.contains("undrawn"), "{fine}");
        let read: InvokeRecord = serde_json::from_str(&fine).unwrap();
        assert!(read.undrawn.is_empty());

        let text = report(&[line, fine.clone()].join("\n"));
        let words = "1 invokes with hints that couldn't be drawn";
        assert!(text.contains(words), "{text}");
        assert!(!report(&fine).contains("couldn't be drawn"));
    }

    #[test]
    fn lines_are_appended_and_the_file_is_made_again_if_it_could_not_be() {
        let dir = std::env::temp_dir().join(format!("hootkey-lines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("invokes.jsonl");
        let mut lines = Lines::new(path.clone());
        // No folder yet: the line is lost, and nothing else.
        lines.write("lost");
        std::fs::create_dir_all(&dir).unwrap();
        lines.write("one");
        lines.write("two");
        // Another run's go after them.
        Lines::new(path.clone()).write("three");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\nthree\n");
        let _ = std::fs::remove_dir_all(&dir);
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
            chosen_by: Some(Chooser::Gaze),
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
            chosen_by: Some(Chooser::Cursor),
            gaze_unused: Some("unsure".into()),
            ..gazed(0.55, 250.0)
        };
        let off = ChoiceRecord {
            chosen_by: Some(Chooser::Primary),
            gaze_unused: Some("off".into()),
            ..ChoiceRecord::default()
        };
        let lines = [
            // Gaze chose the left; the click went there, not to the cursor's.
            chose(
                acted(Ending::Click, 1, 1, chrome.0, chrome.1),
                gazed(0.9, 40.0),
            ),
            // Gaze chose the left; the click went to the cursor's.
            chose(
                acted(Ending::Click, 1, 5, chrome.0, chrome.1),
                gazed(0.8, 60.0),
            ),
            chose(acted(Ending::Click, 5, 5, chrome.0, chrome.1), unsure),
            chose(acted(Ending::Cancel, 6, 6, chrome.0, chrome.1), off),
            // From before step 7, or step 12 on the Mac: in none of it.
            acted(Ending::Click, 5, 5, chrome.0, chrome.1),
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

    /// `Lines` for a file in `dir` that holds at most `max` bytes.
    fn lines(dir: &Path, max: u64) -> Lines {
        Lines {
            max,
            ..Lines::new(dir.join("invokes.jsonl"))
        }
    }

    #[test]
    fn a_full_invoke_log_becomes_the_older_one() {
        let dir = jsonl::temp("invokes-rotate");
        let mut lines = lines(&dir, 12);
        let (path, older) = (lines.path.clone(), jsonl::older(&lines.path));
        // Four bytes each with their newline, so three to a file.
        for line in ["111", "222", "333"] {
            lines.write(line);
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "111\n222\n333\n");
        assert!(!older.exists());

        lines.write("444");
        assert_eq!(fs::read_to_string(&older).unwrap(), "111\n222\n333\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "444\n");

        // The next time, the file before goes. A new `Lines`, as after a
        // restart, goes on where the last one stopped.
        let mut lines = self::lines(&dir, 12);
        for line in ["555", "666", "777"] {
            lines.write(line);
        }
        assert_eq!(fs::read_to_string(&older).unwrap(), "444\n555\n666\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "777\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_invoke_log_that_cannot_be_renamed_loses_no_line() {
        let dir = jsonl::temp("invokes-stuck");
        let mut lines = lines(&dir, 8);
        let older = jsonl::older(&lines.path);
        // No file can take the place of a folder that isn't empty.
        fs::create_dir_all(older.join("in the way")).unwrap();
        for line in ["111", "222", "333", "444"] {
            lines.write(line);
        }
        assert_eq!(
            fs::read_to_string(&lines.path).unwrap(),
            "111\n222\n333\n444\n"
        );

        // It is renamed once it can be.
        fs::remove_dir_all(&older).unwrap();
        lines.write("555");
        assert_eq!(fs::read_to_string(&older).unwrap(), "111\n222\n333\n444\n");
        assert_eq!(fs::read_to_string(&lines.path).unwrap(), "555\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_report_covers_both_files_and_a_line_cut_short() {
        let dir = jsonl::temp("invokes-report");
        let line = |exe: &str| rec(exe, 3.0, 10).to_line();
        let mut lines = lines(&dir, (line("a.exe").len() as u64 + 1) * 2);
        for exe in ["a.exe", "b.exe", "c.exe"] {
            lines.write(&line(exe));
        }
        let files = [jsonl::older(&lines.path), lines.path.clone()];
        let (found, text) = jsonl::read(&files).unwrap();
        assert_eq!(found.len(), 2);
        assert!(report(&text).starts_with("3 invokes with hints\n"));

        // As a crash in the middle of a write leaves it.
        let cut = line("d.exe");
        let mut file = jsonl::open(&lines.path).unwrap();
        file.write_all(&cut.as_bytes()[..cut.len() / 2]).unwrap();
        drop(file);
        let text = report(&jsonl::read(&files).unwrap().1);
        assert!(
            text.starts_with("3 invokes with hints\n(1 lines skipped: not invoke records)\n"),
            "{text}"
        );

        // The next run's first line is whole.
        let mut lines = Lines::new(lines.path.clone());
        lines.write(&line("e.exe"));
        let text = report(&jsonl::read(&files).unwrap().1);
        assert!(
            text.starts_with("4 invokes with hints\n(1 lines skipped: not invoke records)\n"),
            "{text}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_log_says_so() {
        assert_eq!(report(""), "0 invokes with hints\n");
    }
}
