// SPDX-License-Identifier: GPL-3.0-or-later
//! How runs end, so that one that disappears can be explained afterwards.
//!
//! - `run.json` says when this run started, when it was last alive, and how
//!   it ended. A run that finds one without an ending knows that the run
//!   before it was killed, crashed or hung, and roughly when.
//! - `exits.jsonl` gets a line for each panic and each time the main thread
//!   stops responding. Lines are written straight to the file, because the
//!   normal log's writer thread may not get to finish.
//!
//! Windows itself records native crashes, and panics that abort because
//! they happen in a callback, in the Application event log (checked
//! 2026-11-23). It records nothing for a process that is killed, as one
//! is when the job it runs in closes. So `run.json` also says what the run
//! was started under: if that ended when the run did, it took the run
//! with it (2026-12-02).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

/// `2026-11-17T10:49:28Z`, for log lines.
pub fn utc(unix_ms: u64) -> String {
    let secs = unix_ms / 1000;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Days to a civil date, after Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RunState {
    pub pid: u32,
    pub started_unix_ms: u64,
    /// Updated about once a minute by the main thread.
    pub alive_unix_ms: u64,
    /// Why it ended; `None` while it runs, or if it never got to say.
    pub ended: Option<String>,
    /// The executables it was started under, nearest first: see
    /// [`started_under`].
    pub under: Vec<String>,
}

#[derive(Debug)]
pub struct RunFile {
    path: PathBuf,
    state: RunState,
}

impl RunFile {
    /// Starts this run's file. Also returns the previous run's state if
    /// that run never recorded an ending.
    pub fn begin(path: &Path, pid: u32, now: u64) -> io::Result<(Self, Option<RunState>)> {
        let previous = fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<RunState>(&text).ok())
            .filter(|s| s.ended.is_none());
        let run = Self {
            path: path.to_path_buf(),
            state: RunState {
                pid,
                started_unix_ms: now,
                alive_unix_ms: now,
                ..RunState::default()
            },
        };
        run.write()?;
        Ok((run, previous))
    }

    /// Records what this run was started under.
    pub fn under(&mut self, under: Vec<String>) -> io::Result<()> {
        self.state.under = under;
        self.write()
    }

    pub fn alive(&mut self, now: u64) -> io::Result<()> {
        self.state.alive_unix_ms = now;
        self.write()
    }

    pub fn end(&mut self, why: &str, now: u64) -> io::Result<()> {
        self.state.alive_unix_ms = now;
        self.state.ended = Some(why.to_string());
        self.write()
    }

    /// Through a temporary file, so being killed never leaves half a file.
    fn write(&self) -> io::Result<()> {
        let text = serde_json::to_string(&self.state).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, &self.path)
    }
}

/// The executables a process was started under, nearest first: its parent,
/// the parent's parent and so on, up to `depth`. A parent that has ended
/// may have left its process ID to a newer process, so the walk stops at
/// one that started after its child, or whose start can't be read.
///
/// `entry(pid)` gives a process's parent ID and executable name, and
/// `started(pid)` when it started, in any unit that keeps the order.
pub fn started_under(
    pid: u32,
    depth: usize,
    entry: impl Fn(u32) -> Option<(u32, String)>,
    started: impl Fn(u32) -> Option<u64>,
) -> Vec<String> {
    let mut under = Vec::new();
    let (mut child, Some(mut child_started)) = (pid, started(pid)) else {
        return under;
    };
    while under.len() < depth {
        let Some((parent, _)) = entry(child) else {
            break;
        };
        let (Some((_, exe)), Some(parent_started)) = (entry(parent), started(parent)) else {
            break;
        };
        if parent == child || parent_started > child_started {
            break;
        }
        under.push(exe);
        (child, child_started) = (parent, parent_started);
    }
    under
}

/// One line of `exits.jsonl`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExitLine {
    pub unix_ms: u64,
    pub pid: u32,
    /// `panic`, `stuck` or `unstuck`.
    pub kind: String,
    pub thread: String,
    /// `file:line:column`, for a panic.
    pub at: String,
    pub message: String,
}

impl ExitLine {
    pub fn new(kind: &str, message: String) -> Self {
        Self {
            unix_ms: unix_ms(),
            pid: std::process::id(),
            kind: kind.into(),
            message,
            ..Self::default()
        }
    }

    /// Appends the line and waits until it is on disk.
    pub fn append(&self, path: &Path) -> io::Result<()> {
        let mut line = serde_json::to_string(self).map_err(io::Error::other)?;
        line.push('\n');
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()
    }
}

/// Hootkey never reads window titles, element names or text, so a panic
/// message can't hold any. It is cut short all the same.
const MAX_MESSAGE: usize = 300;

fn panic_line(info: &PanicHookInfo<'_>) -> ExitLine {
    let message = info.payload_as_str().unwrap_or("(no message)");
    ExitLine {
        thread: std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string(),
        at: info.location().map(ToString::to_string).unwrap_or_default(),
        ..ExitLine::new("panic", message.chars().take(MAX_MESSAGE).collect())
    }
}

/// Records every panic, on any thread, before the default hook runs.
pub fn install_panic_hook(path: PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = panic_line(info).append(&path);
        default(info);
    }));
}

/// Notices when a counter that the main thread keeps raising stands still.
/// It counts checks rather than time, so a laptop in standby, where every
/// thread stops, doesn't look like a hang.
#[derive(Debug, Default)]
pub struct Stall {
    last: Option<u64>,
    same: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StallChange {
    Stuck,
    /// It moves again, after this many checks without a beat.
    Unstuck(u32),
}

impl Stall {
    /// Checks in a row without a beat that count as stuck.
    pub const LIMIT: u32 = 3;

    pub fn check(&mut self, beat: u64) -> Option<StallChange> {
        if self.last != Some(beat) {
            let same = std::mem::take(&mut self.same);
            self.last = Some(beat);
            return (same >= Self::LIMIT).then_some(StallChange::Unstuck(same));
        }
        self.same = self.same.saturating_add(1);
        (self.same == Self::LIMIT).then_some(StallChange::Stuck)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for one test.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hootkey-exits-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn utc_formats_known_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_399_000), "2000-02-28T23:59:59Z");
        assert_eq!(utc(951_782_400_000), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_794_826_168_999), "2026-11-16T10:49:28Z");
    }

    #[test]
    fn the_first_run_has_no_previous_one() {
        let dir = temp("first");
        let (_, previous) = RunFile::begin(&dir.join("run.json"), 1, 1000).unwrap();
        assert_eq!(previous, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_that_ended_is_not_reported() {
        let dir = temp("ended");
        let path = dir.join("run.json");
        let (mut run, _) = RunFile::begin(&path, 1, 1000).unwrap();
        run.alive(61_000).unwrap();
        run.end("quit", 62_000).unwrap();
        let (_, previous) = RunFile::begin(&path, 2, 90_000).unwrap();
        assert_eq!(previous, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_that_vanished_is_reported_with_when_it_was_last_alive() {
        let dir = temp("vanished");
        let path = dir.join("run.json");
        let (mut run, _) = RunFile::begin(&path, 7, 1000).unwrap();
        run.under(vec!["pwsh.exe".into(), "claude.exe".into()])
            .unwrap();
        run.alive(61_000).unwrap();
        drop(run);
        let (_, previous) = RunFile::begin(&path, 8, 90_000).unwrap();
        assert_eq!(
            previous,
            Some(RunState {
                pid: 7,
                started_unix_ms: 1000,
                alive_unix_ms: 61_000,
                ended: None,
                under: vec!["pwsh.exe".into(), "claude.exe".into()],
            })
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_file_from_before_under_is_read() {
        let dir = temp("older");
        let path = dir.join("run.json");
        fs::write(
            &path,
            r#"{"pid":34412,"started_unix_ms":1000,"alive_unix_ms":2000,"ended":null}"#,
        )
        .unwrap();
        let (_, previous) = RunFile::begin(&path, 1, 3000).unwrap();
        let previous = previous.unwrap();
        assert_eq!((previous.pid, previous.under.len()), (34412, 0));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Processes by ID: parent, executable, and when it started.
    fn tree(all: &[(u32, u32, &str, Option<u64>)]) -> impl Fn(u32, usize) -> Vec<String> {
        let all: Vec<(u32, u32, String, Option<u64>)> = all
            .iter()
            .map(|&(pid, parent, exe, at)| (pid, parent, exe.to_string(), at))
            .collect();
        move |pid, depth| {
            let find = |pid| all.iter().find(|p| p.0 == pid);
            started_under(
                pid,
                depth,
                |pid| find(pid).map(|p| (p.1, p.2.clone())),
                |pid| find(pid).and_then(|p| p.3),
            )
        }
    }

    #[test]
    fn under_walks_up_nearest_first() {
        let under = tree(&[
            (40, 30, "hootkey.exe", Some(400)),
            (30, 20, "pwsh.exe", Some(300)),
            (20, 10, "cmd.exe", Some(200)),
            (10, 4, "claude.exe", Some(100)),
            (4, 0, "System", None),
        ]);
        assert_eq!(under(40, 8), ["pwsh.exe", "cmd.exe", "claude.exe"]);
        assert_eq!(under(40, 2), ["pwsh.exe", "cmd.exe"]);
        assert_eq!(under(30, 8), ["cmd.exe", "claude.exe"]);
    }

    #[test]
    fn under_stops_at_a_reused_process_id() {
        // Explorer's parent ended long ago, and its ID now belongs to a
        // process that started later.
        let under = tree(&[
            (40, 30, "hootkey.exe", Some(400)),
            (30, 20, "explorer.exe", Some(300)),
            (20, 10, "svchost.exe", Some(350)),
        ]);
        assert_eq!(under(40, 8), ["explorer.exe"]);
    }

    #[test]
    fn under_stops_where_it_cant_tell() {
        let under = tree(&[
            (40, 30, "hootkey.exe", Some(400)),
            (30, 20, "svchost.exe", None),
        ]);
        assert_eq!(under(40, 8), Vec::<String>::new(), "a start it can't read");
        let under = tree(&[(40, 30, "hootkey.exe", Some(400))]);
        assert_eq!(under(40, 8), Vec::<String>::new(), "a parent that is gone");
        let under = tree(&[(40, 30, "hootkey.exe", None)]);
        assert_eq!(under(40, 8), Vec::<String>::new(), "its own start");
        let under = tree(&[(40, 40, "hootkey.exe", Some(400))]);
        assert_eq!(under(40, 8), Vec::<String>::new(), "its own parent");
    }

    #[test]
    fn a_damaged_run_file_is_replaced() {
        let dir = temp("damaged");
        let path = dir.join("run.json");
        fs::write(&path, "{\"pid\":").unwrap();
        let (_, previous) = RunFile::begin(&path, 1, 1000).unwrap();
        assert_eq!(previous, None);
        assert!(fs::read_to_string(&path).unwrap().contains("\"pid\":1"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_lines_are_appended() {
        let dir = temp("lines");
        let path = dir.join("exits.jsonl");
        for message in ["one", "two"] {
            ExitLine::new("stuck", message.into())
                .append(&path)
                .unwrap();
        }
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<ExitLine> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            (lines[1].kind.as_str(), lines[1].message.as_str()),
            ("stuck", "two")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_counter_that_moves_is_never_stuck() {
        let mut s = Stall::default();
        assert!((0..20).all(|beat| s.check(beat).is_none()));
    }

    #[test]
    fn a_still_counter_is_stuck_once_then_unstuck() {
        let mut s = Stall::default();
        assert_eq!(s.check(5), None);
        assert_eq!(s.check(5), None);
        assert_eq!(s.check(5), None);
        assert_eq!(s.check(5), Some(StallChange::Stuck));
        assert_eq!(s.check(5), None, "reported once");
        assert_eq!(s.check(6), Some(StallChange::Unstuck(4)));
        assert_eq!(s.check(7), None);
    }

    #[test]
    fn a_short_pause_is_not_stuck() {
        let mut s = Stall::default();
        s.check(1);
        s.check(1);
        s.check(1);
        assert_eq!(s.check(2), None);
    }
}
