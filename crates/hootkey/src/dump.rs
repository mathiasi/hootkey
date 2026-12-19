// SPDX-License-Identifier: GPL-3.0-or-later
//! A dump of one invoke's hints and the front window's elements, for a
//! report of hints in odd places. The user switches it on in the menu
//! ("Save hints at each hotkey"): while it's on, each hotkey's hints are
//! written with their labels as drawn, and the front window is walked
//! again while they're up, recording every element read. Odd hints come
//! and go, so the dump has to be there already when the user sees them.
//! The newest [`KEEP`] are kept. Labels, roles and frames only: never
//! titles, names or text.
//!
//! Rects are `[left, top, right, bottom]` in global units, points on the
//! Mac, as accessibility gives them. Each hint lists the walked elements
//! whose part in sight has its bounds, so their parents say what holds and
//! what clips it. A hint the fresh walk doesn't have lists none: its
//! element was gone or had moved by then, or its hint was from an older
//! walk.

use std::path::{Path, PathBuf};

use hootkey_core::whole_file::{self, Flush};
use hootkey_core::{Element, Monitor, Point, Rect, Source};
use serde::Serialize;

/// Edges within this many global units count as the same: the window
/// server and accessibility round differently, as in the walk.
const SAME_EDGE: f64 = 2.0;

/// A rect in global units: left, top, right, bottom.
pub type Edges = [i32; 4];

/// Dumps kept in the log folder, newest first. One of Chrome on a Reddit
/// thread, 3,948 elements, was 660 KB (2026-12-09).
pub const KEEP: usize = 20;

/// The file for the dump of the invoke at `unix_ms`.
pub fn path_in(logs: &Path, unix_ms: u64) -> PathBuf {
    logs.join(format!("hints-{unix_ms}.json"))
}

/// The time in a dump's file name, or `None` for any other file.
fn unix_ms_of(name: &str) -> Option<u64> {
    name.strip_prefix("hints-")?
        .strip_suffix(".json")?
        .parse()
        .ok()
}

/// Whether `name` is a part of a dump: one being written
/// ([`whole_file::staged_for`]), or left as `hints-<unix_ms>.json.part` by a
/// Hootkey from before #90.
fn is_part(name: &str) -> bool {
    whole_file::staged_for(name)
        .or_else(|| name.strip_suffix(".part"))
        .and_then(unix_ms_of)
        .is_some()
}

/// Removes all but the newest [`KEEP`] dumps in `logs`, and the parts of
/// any whose save stopped, and says how many went. Saves don't overlap, so
/// every part is one of those. Goes on past a file it can't remove, and
/// gives the first such error after.
pub fn prune(logs: &Path) -> std::io::Result<usize> {
    let mut dumps: Vec<(u64, PathBuf)> = Vec::new();
    let mut parts: Vec<PathBuf> = Vec::new();
    for e in std::fs::read_dir(logs)?.filter_map(Result::ok) {
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(at) = unix_ms_of(name) {
            dumps.push((at, e.path()));
        } else if is_part(name) {
            parts.push(e.path());
        }
    }
    dumps.sort_by_key(|d| std::cmp::Reverse(d.0));
    let mut removed = 0;
    let mut failed = None;
    for path in dumps.iter().skip(KEEP).map(|d| &d.1).chain(&parts) {
        match std::fs::remove_file(path) {
            Ok(()) => removed += 1,
            Err(e) => {
                failed.get_or_insert(e);
            }
        }
    }
    failed.map_or(Ok(removed), Err)
}

/// One element that the fresh walk read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Node {
    pub depth: usize,
    /// The element it is a child of, by index.
    pub parent: Option<usize>,
    pub role: String,
    pub subrole: Option<String>,
    /// Its own frame.
    pub frame: Option<Edges>,
    /// What clips it in the walk; `None` when nothing of its clip is left.
    pub clip: Option<Edges>,
    /// What of its frame is inside that clip: what can get a hint.
    pub shown: Option<Edges>,
    pub enabled: bool,
    /// Whether it counts as having a click action, for an element with
    /// something in sight.
    pub action: Option<bool>,
}

/// The front window, walked while the hints were up.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Walk {
    pub exe: String,
    pub window: Edges,
    pub truncated: bool,
    /// Elements that couldn't be read.
    pub errors: usize,
    pub walk_ms: f64,
}

/// The front window's stored walk that the hints came from, as compose
/// took it at the hotkey. A hint the fresh walk doesn't have came from it
/// or from another window's.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Stored {
    /// How long before the hotkey that walk started. Negative when it
    /// started after the hotkey: the hints came from the one before it.
    pub before_hotkey_ms: f64,
    /// The window's frame then.
    pub window: Edges,
    /// The clickable elements it found.
    pub items: usize,
    /// False when the newest walk failed, so this one is older.
    pub complete: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MonitorOut {
    pub id: u32,
    pub origin: [f64; 2],
    pub size_px: [u32; 2],
    pub px_per_global: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HintOut {
    /// As drawn.
    pub label: String,
    pub monitor: u32,
    /// Its element's bounds, in global units.
    pub bounds: [f64; 4],
    pub click: [f64; 2],
    pub role: String,
    pub source: &'static str,
    /// The walked elements whose part in sight has these bounds, by index.
    pub elements: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Dump {
    pub unix_ms: u64,
    /// The front app when the hints showed.
    pub exe: String,
    pub monitors: Vec<MonitorOut>,
    /// Best-ranked first, on every monitor.
    pub hints: Vec<HintOut>,
    /// The front window's stored walk at the hotkey; `None` when there was
    /// no front window or it had no walk.
    pub stored: Option<Stored>,
    /// The front window walked again, or why it couldn't be.
    pub walk: Result<Walk, String>,
    /// In walk order.
    pub elements: Vec<Node>,
}

/// The dump of `hints` and of the front window's walk, `nodes` from it.
/// Its `stored` is `None`, for the caller to set.
pub fn dump(
    unix_ms: u64,
    exe: &str,
    hints: &[(String, Element)],
    monitors: &[Monitor],
    walk: Result<Walk, String>,
    nodes: Vec<Node>,
) -> Dump {
    let hints = hints
        .iter()
        .filter_map(|(label, e)| {
            let m = monitors.iter().find(|m| m.id == e.monitor)?;
            let bounds = global_edges(m, e.bounds);
            let click = m.to_global(e.click_point);
            Some(HintOut {
                label: label.clone(),
                monitor: e.monitor.0,
                bounds,
                click: [click.x, click.y],
                role: format!("{:?}", e.role),
                source: match e.source {
                    Source::Accessibility => "a11y",
                    Source::Vision => "vision",
                },
                elements: matching(&nodes, bounds),
            })
        })
        .collect();
    Dump {
        unix_ms,
        exe: exe.to_string(),
        monitors: monitors
            .iter()
            .map(|m| MonitorOut {
                id: m.id.0,
                origin: [m.origin.x, m.origin.y],
                size_px: [m.size_px.0, m.size_px.1],
                px_per_global: m.px_per_global,
            })
            .collect(),
        hints,
        stored: None,
        walk,
        elements: nodes,
    }
}

/// Monitor-local pixels as global edges.
fn global_edges(m: &Monitor, r: Rect) -> [f64; 4] {
    let w = i32::try_from(r.w).unwrap_or(i32::MAX);
    let h = i32::try_from(r.h).unwrap_or(i32::MAX);
    let a = m.to_global(Point::new(r.x, r.y));
    let b = m.to_global(Point::new(r.x.saturating_add(w), r.y.saturating_add(h)));
    [a.x, a.y, b.x, b.y]
}

/// The nodes whose part in sight is `bounds`, within [`SAME_EDGE`].
fn matching(nodes: &[Node], bounds: [f64; 4]) -> Vec<usize> {
    nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| {
            n.shown.is_some_and(|s| {
                s.iter()
                    .zip(bounds)
                    .all(|(&a, b)| (f64::from(a) - b).abs() <= SAME_EDGE)
            })
        })
        .map(|(i, _)| i)
        .collect()
}

/// Writes `dump` to `path` as one line of JSON, whole or not at all. Each
/// dump is a file of its own, so a part that a save leaves when Hootkey is
/// stopped is the next [`prune`]'s to remove.
pub fn write(path: &Path, dump: &Dump) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(dump).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    whole_file::write(path, &bytes, Flush::Later)
}

/// What an accessibility role or subrole may hold in a dump: an
/// identifier, as theirs are (`AXButton`). Anything else an app puts there
/// becomes `?`, so no text of its can get into a report.
pub fn identifier(s: String) -> String {
    let ok =
        !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if ok { s } else { "?".into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hootkey_core::{GlobalPoint, MonitorId, Role};

    /// A Retina display at the global origin, and one to its left at 1×.
    fn monitors() -> Vec<Monitor> {
        vec![
            Monitor {
                id: MonitorId(1),
                name: "built-in".into(),
                size_px: (3024, 1964),
                scale: 2.0,
                origin: GlobalPoint::new(0.0, 0.0),
                px_per_global: 2.0,
                primary: true,
            },
            Monitor {
                id: MonitorId(2),
                name: "left".into(),
                size_px: (1920, 1080),
                scale: 1.0,
                origin: GlobalPoint::new(-1920.0, 0.0),
                px_per_global: 1.0,
                primary: false,
            },
        ]
    }

    fn element(monitor: u32, bounds: Rect) -> Element {
        Element {
            monitor: MonitorId(monitor),
            bounds,
            click_point: bounds.center(),
            source: Source::Accessibility,
            confidence: 1.0,
            role: Role::Button,
        }
    }

    fn node(parent: Option<usize>, shown: Option<Edges>) -> Node {
        Node {
            depth: parent.map_or(0, |p| p + 1),
            parent,
            role: "AXGroup".into(),
            shown,
            frame: shown,
            enabled: true,
            ..Node::default()
        }
    }

    #[test]
    fn a_hint_lists_the_elements_shown_at_its_bounds_in_global_units() {
        // 200×100 px at (400, 300) on the 2× display: 100×50 points at (200, 150).
        let hint = ("ÆKL".to_string(), element(1, Rect::new(400, 300, 200, 100)));
        let nodes = vec![
            node(None, Some([0, 0, 1512, 982])),
            node(Some(0), Some([201, 149, 300, 200])),
            node(Some(0), Some([210, 150, 300, 200])),
        ];

        let d = dump(
            1,
            "Google Chrome",
            &[hint],
            &monitors(),
            Ok(Walk::default()),
            nodes,
        );

        let h = &d.hints[0];
        assert_eq!(h.label, "ÆKL");
        assert_eq!(h.bounds, [200.0, 150.0, 300.0, 200.0]);
        assert_eq!(h.click, [250.0, 175.0]);
        assert_eq!(h.role, "Button");
        assert_eq!(h.source, "a11y");
        assert_eq!(h.elements, vec![1]);
    }

    #[test]
    fn hints_on_a_monitor_left_of_the_origin_have_negative_edges() {
        let hint = ("A".to_string(), element(2, Rect::new(100, 100, 80, 30)));

        let d = dump(
            1,
            "Finder",
            &[hint],
            &monitors(),
            Ok(Walk::default()),
            Vec::new(),
        );

        assert_eq!(d.hints[0].bounds, [-1820.0, 100.0, -1740.0, 130.0]);
        assert!(d.hints[0].elements.is_empty());
    }

    #[test]
    fn a_hint_on_an_unknown_monitor_is_left_out() {
        let hint = ("A".to_string(), element(9, Rect::new(0, 0, 10, 10)));

        let d = dump(
            1,
            "Finder",
            &[hint],
            &monitors(),
            Ok(Walk::default()),
            Vec::new(),
        );

        assert!(d.hints.is_empty());
    }

    #[test]
    fn the_json_holds_the_walk_or_why_it_failed() {
        let ok = dump(
            7,
            "Finder",
            &[],
            &monitors(),
            Ok(Walk::default()),
            vec![node(None, None)],
        );
        let failed = dump(
            7,
            "Finder",
            &[],
            &monitors(),
            Err("no front window".into()),
            Vec::new(),
        );

        let ok = serde_json::to_value(&ok).unwrap();
        let failed = serde_json::to_value(&failed).unwrap();

        assert_eq!(ok["unix_ms"], 7);
        assert_eq!(ok["monitors"][0]["px_per_global"], 2.0);
        assert_eq!(ok["walk"]["Ok"]["exe"], "");
        assert_eq!(ok["stored"], serde_json::Value::Null);
        assert_eq!(ok["elements"][0]["role"], "AXGroup");
        assert_eq!(ok["elements"][0]["shown"], serde_json::Value::Null);
        assert_eq!(failed["walk"]["Err"], "no front window");
    }

    #[test]
    fn write_puts_one_line_of_json_in_the_file() {
        let dir = std::env::temp_dir().join(format!("hootkey-dump-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = path_in(&dir, 1);
        let d = dump(
            1,
            "Finder",
            &[],
            &monitors(),
            Ok(Walk::default()),
            Vec::new(),
        );

        write(&path, &d).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no part");
        let back: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back["exe"], "Finder");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn roles_are_kept_only_as_identifiers() {
        assert_eq!(identifier("AXButton".into()), "AXButton");
        assert_eq!(identifier("AXEmptyGroup".into()), "AXEmptyGroup");
        assert_eq!(identifier("a title, not a role".into()), "?");
        assert_eq!(identifier("Größe".into()), "?");
        assert_eq!(identifier(String::new()), "?");
        assert_eq!(identifier("A".repeat(65)), "?");
    }

    #[test]
    fn prune_keeps_the_newest_dumps_and_leaves_other_files() {
        let dir = std::env::temp_dir().join(format!("hootkey-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Numbers, not names, give the order: 900 is older than 1000.
        let mut times = vec![900, 1000];
        times.extend((0..KEEP as u64).map(|i| 2000 + i));
        for &at in times.iter().rev() {
            std::fs::write(path_in(&dir, at), "{}").unwrap();
        }
        for other in [
            "invokes.jsonl",
            "hints-x.json",
            "hints-5.txt",
            "hints-x.json.part",
            "hints-x.json.7-3.part",
            "run.json.7-3.part",
        ] {
            std::fs::write(dir.join(other), "").unwrap();
        }
        // Saves that stopped before their rename, one as they were named
        // before.
        let parts = ["hints-5000.json.7-3.part", "hints-5001.json.part"].map(|n| dir.join(n));
        for part in &parts {
            std::fs::write(part, "{").unwrap();
        }

        assert_eq!(prune(&dir).unwrap(), 4);

        assert!(!path_in(&dir, 900).exists());
        assert!(!path_in(&dir, 1000).exists());
        assert!(path_in(&dir, 2000).exists());
        assert!(!parts.iter().any(|p| p.exists()));
        let left = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(left, KEEP + 6);
        assert_eq!(prune(&dir).unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
