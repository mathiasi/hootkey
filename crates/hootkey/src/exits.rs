// SPDX-License-Identifier: GPL-3.0-or-later
//! How runs end, so that one that disappears can be explained afterwards.
//!
//! - `run.json` says when this run started, when it was last alive, and how
//!   it ended. A run that finds one without an ending knows that the run
//!   before it was killed, crashed or hung, and roughly when.
//! - `exits.jsonl` gets a line for each panic and each time the main thread
//!   stops responding. Lines are written straight to the file, because the
//!   normal log's writer thread may not get to finish. One older file is
//!   kept beside it (`jsonl`).
//!
//! Windows itself records native crashes, and panics that abort because
//! they happen in a callback, in the Application event log (checked
//! 2026-11-23). It records nothing for a process that is killed, or for a
//! panic in the keyboard's or the mouse's hook, which is caught (D-r3p9b).

use std::fs;
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use hootkey_core::whole_file::{self, Flush};
use serde::{Deserialize, Serialize};

use crate::jsonl;
use crate::paths::Paths;

/// Where else to look for how a run ended.
#[cfg(not(target_os = "macos"))]
const ELSEWHERE: &str = "the Application event log";
#[cfg(target_os = "macos")]
const ELSEWHERE: &str = "~/Library/Logs/DiagnosticReports";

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
                ended: None,
            },
        };
        run.write()?;
        Ok((run, previous))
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

    /// Whole or not at all, so being killed never leaves half a file.
    fn write(&self) -> io::Result<()> {
        let text = serde_json::to_string(&self.state).map_err(io::Error::other)?;
        whole_file::write(&self.path, text.as_bytes(), Flush::Later)
    }
}

/// Starts this run's record, and logs it if the run before never ended.
pub fn begin_run(paths: &Paths) -> Option<RunFile> {
    match RunFile::begin(&paths.run(), std::process::id(), unix_ms()) {
        Ok((run, previous)) => {
            if let Some(p) = previous {
                tracing::warn!(
                    pid = p.pid,
                    started = %utc(p.started_unix_ms),
                    last_alive = %utc(p.alive_unix_ms),
                    "the previous run ended without saying why; look in exits.jsonl and {ELSEWHERE}"
                );
            }
            Some(run)
        }
        Err(e) => {
            tracing::warn!("can't write run.json: {e}");
            None
        }
    }
}

/// Held while a thread checks `exits.jsonl`'s size and renames it. Two that
/// found it full at once would otherwise both rename it: the second would
/// put the new file in the older one's place. The Mac's Caps Lock guard, a
/// process of its own, isn't held back, but it writes one line at most.
static ROTATING: Mutex<()> = Mutex::new(());

/// One line of `exits.jsonl`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExitLine {
    pub unix_ms: u64,
    pub pid: u32,
    /// `panic`, `stuck`, `unstuck`, or on the Mac `caps-lock`: Hootkey ended
    /// without putting Caps Lock back, and the guard checked the remap it
    /// left (D-072), or a guard didn't start because another process held
    /// its lock. `message` says which, and what came of it: put back,
    /// nothing to put back, or couldn't put it back.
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
        self.append_within(path, jsonl::MAX_BYTES)
    }

    fn append_within(&self, path: &Path, max: u64) -> io::Result<()> {
        let line = serde_json::to_string(self).map_err(io::Error::other)?;
        let line = jsonl::whole(&line);
        {
            let _held = ROTATING.lock().unwrap_or_else(PoisonError::into_inner);
            // Without it, the line goes in the full file.
            let _ = jsonl::rotate(path, line.len(), max);
        }
        let mut file = jsonl::open(path)?;
        file.write_all(&line)?;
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
        run.alive(61_000).unwrap();
        drop(run);
        let (_, previous) = RunFile::begin(&path, 8, 90_000).unwrap();
        assert_eq!(
            previous,
            Some(RunState {
                pid: 7,
                started_unix_ms: 1000,
                alive_unix_ms: 61_000,
                ended: None
            })
        );
        let _ = fs::remove_dir_all(&dir);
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

    /// The messages of the lines in `path`.
    fn messages(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<ExitLine>(l).unwrap().message)
            .collect()
    }

    /// Adds a line with `message`, to a file that holds `most` like it.
    fn append(path: &Path, message: &str, most: u64) {
        let line = ExitLine::new("stuck", message.into());
        let len = serde_json::to_string(&line).unwrap().len() as u64 + 1;
        line.append_within(path, len * most).unwrap();
    }

    #[test]
    fn a_full_exit_log_becomes_the_older_one() {
        let dir = temp("rotate");
        let path = dir.join("exits.jsonl");
        for message in ["one", "two", "six", "ten"] {
            append(&path, message, 2);
        }
        assert_eq!(messages(&jsonl::older(&path)), ["one", "two"]);
        assert_eq!(messages(&path), ["six", "ten"]);

        append(&path, "new", 2);
        assert_eq!(messages(&jsonl::older(&path)), ["six", "ten"]);
        assert_eq!(messages(&path), ["new"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_exit_log_that_cannot_be_renamed_loses_no_line() {
        let dir = temp("stuck");
        let path = dir.join("exits.jsonl");
        // No file can take the place of a folder that isn't empty.
        fs::create_dir_all(jsonl::older(&path).join("in the way")).unwrap();
        for message in ["one", "two", "six"] {
            append(&path, message, 2);
        }
        assert_eq!(messages(&path), ["one", "two", "six"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn threads_that_find_the_exit_log_full_at_once_lose_no_line() {
        let dir = temp("threads");
        let path = dir.join("exits.jsonl");
        let all: Vec<String> = (10..38).map(|i| i.to_string()).collect();
        let (before, at_once) = all.split_at(20);
        for message in before {
            append(&path, message, 20);
        }
        let start = std::sync::Barrier::new(at_once.len());
        std::thread::scope(|s| {
            for message in at_once {
                s.spawn(|| {
                    start.wait();
                    append(&path, message, 20);
                });
            }
        });
        let mut kept = messages(&jsonl::older(&path));
        kept.extend(messages(&path));
        kept.sort();
        assert_eq!(kept, all);
        let _ = fs::remove_dir_all(&dir);
    }
}
