// SPDX-License-Identifier: GPL-3.0-or-later
//! `watch`: re-walks the foreground window every few hundred milliseconds
//! while you use it, and logs which WinEvents arrived for that window in
//! between. It answers: when the clickable elements change (scrolling, a new
//! page, a new folder), is there a WinEvent that says so, and how much noise
//! fires when nothing changed?

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_MAX, EVENT_MIN, GetForegroundWindow, GetMessageW, GetWindowRect, MSG,
    TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

use crate::desk;
use crate::uia::{Item, Query};

/// (top-level window, event) → count since the last tick.
static EVENTS: Mutex<Option<HashMap<(isize, u32), u32>>> = Mutex::new(None);

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let root = desk::root_of(hwnd);
    if let Ok(mut g) = EVENTS.lock() {
        *g.get_or_insert_with(HashMap::new)
            .entry((root.0 as isize, event))
            .or_insert(0) += 1;
    }
}

fn spawn_hook() {
    thread::spawn(|| {
        // SAFETY: an out-of-context hook for all events, then this thread's
        // message loop, which is where out-of-context events are delivered.
        unsafe {
            let _hook = SetWinEventHook(
                EVENT_MIN,
                EVENT_MAX,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

fn drain_for(root: HWND) -> BTreeMap<u32, u32> {
    let mut out = BTreeMap::new();
    if let Ok(mut g) = EVENTS.lock()
        && let Some(map) = g.as_mut()
    {
        for ((w, e), n) in map.drain() {
            if w == root.0 as isize {
                *out.entry(e).or_insert(0) += n;
            }
        }
    }
    out
}

pub fn event_name(e: u32) -> String {
    let n = match e {
        0x0003 => "SYSTEM_FOREGROUND",
        0x0004 => "SYSTEM_MENUSTART",
        0x0005 => "SYSTEM_MENUEND",
        0x0006 => "SYSTEM_MENUPOPUPSTART",
        0x0007 => "SYSTEM_MENUPOPUPEND",
        0x0008 => "SYSTEM_CAPTURESTART",
        0x0009 => "SYSTEM_CAPTUREEND",
        0x000A => "SYSTEM_MOVESIZESTART",
        0x000B => "SYSTEM_MOVESIZEEND",
        0x0012 => "SYSTEM_SCROLLINGSTART",
        0x0013 => "SYSTEM_SCROLLINGEND",
        0x0016 => "SYSTEM_MINIMIZESTART",
        0x0017 => "SYSTEM_MINIMIZEEND",
        0x8000 => "OBJECT_CREATE",
        0x8001 => "OBJECT_DESTROY",
        0x8002 => "OBJECT_SHOW",
        0x8003 => "OBJECT_HIDE",
        0x8004 => "OBJECT_REORDER",
        0x8005 => "OBJECT_FOCUS",
        0x8006 => "OBJECT_SELECTION",
        0x8007 => "OBJECT_SELECTIONADD",
        0x8008 => "OBJECT_SELECTIONREMOVE",
        0x8009 => "OBJECT_SELECTIONWITHIN",
        0x800A => "OBJECT_STATECHANGE",
        0x800B => "OBJECT_LOCATIONCHANGE",
        0x800C => "OBJECT_NAMECHANGE",
        0x800D => "OBJECT_DESCRIPTIONCHANGE",
        0x800E => "OBJECT_VALUECHANGE",
        0x800F => "OBJECT_PARENTCHANGE",
        0x8012 => "OBJECT_ACCELERATORCHANGE",
        0x8013 => "OBJECT_INVOKED",
        0x8014 => "OBJECT_TEXTSELECTIONCHANGED",
        0x8015 => "OBJECT_CONTENTSCROLLED",
        0x8017 => "OBJECT_CLOAKED",
        0x8018 => "OBJECT_UNCLOAKED",
        0x8019 => "OBJECT_LIVEREGIONCHANGED",
        0x8020 => "OBJECT_HOSTEDOBJECTSINVALIDATED",
        0x4E00..=0x4EFF => return format!("UIA_EVENT_{:#06x}", e),
        0x7500..=0x75FF => return format!("UIA_PROP_{:#06x}", e),
        _ => return format!("{e:#06x}"),
    };
    n.to_string()
}

#[derive(Default)]
struct PerApp {
    ticks: u32,
    walk_ms: Vec<f64>,
    clickable: Vec<usize>,
    /// Ticks where at least 10% (and at least 3) of the clickable elements
    /// moved, appeared or went away since the previous tick.
    changed: u32,
    /// Per event: ticks with a change where it fired / ticks without one where it fired.
    with_change: BTreeMap<u32, u32>,
    without_change: BTreeMap<u32, u32>,
    /// Changed ticks with no event at all from the window.
    silent_changes: u32,
}

pub fn run(q: &Query, seconds: u64, interval_ms: u64) -> Result<(), String> {
    spawn_hook();
    thread::sleep(Duration::from_millis(200));
    let dir = std::path::Path::new("spikes/uia-snapshot/logs");
    let _ = fs::create_dir_all(dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("watch-{stamp}.jsonl"));
    let mut log = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;

    eprintln!("watching the foreground window for {seconds} s, every {interval_ms} ms");
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds);
    let mut prev: Option<(isize, HashSet<Item>)> = None;
    let mut apps: BTreeMap<String, PerApp> = BTreeMap::new();
    while Instant::now() < end {
        let tick = Instant::now();
        // SAFETY: plain query.
        let fg = desk::root_of(unsafe { GetForegroundWindow() });
        let mut rect = RECT::default();
        // SAFETY: valid out-pointer.
        let _ = unsafe { GetWindowRect(fg, &mut rect) };
        let walk = q.walk(fg, rect);
        let now: HashSet<Item> = walk.clickable.iter().copied().collect();
        let events = drain_for(fg);
        let exe = desk::exe_of(fg);
        let same_window = prev.as_ref().is_some_and(|(w, _)| *w == fg.0 as isize);
        let diff = match &prev {
            Some((_, old)) if same_window => old.symmetric_difference(&now).count(),
            _ => 0,
        };
        let changed = same_window && diff >= 3 && diff * 10 >= now.len().max(1);
        let line = serde_json::json!({
            "t_ms": (start.elapsed().as_secs_f64() * 1000.0),
            "exe": exe, "same_window": same_window,
            "walk_ms": walk.ms(), "clickable": now.len(), "diff": diff, "changed": changed,
            "error": walk.error,
            "events": events.iter().map(|(e, n)| (event_name(*e), *n)).collect::<BTreeMap<_, _>>(),
        });
        let _ = writeln!(log, "{line}");
        if same_window {
            let a = apps.entry(exe).or_default();
            a.ticks += 1;
            a.walk_ms.push(walk.ms());
            a.clickable.push(now.len());
            let bucket = if changed {
                a.changed += 1;
                if events.is_empty() {
                    a.silent_changes += 1;
                }
                &mut a.with_change
            } else {
                &mut a.without_change
            };
            for e in events.keys() {
                *bucket.entry(*e).or_insert(0) += 1;
            }
        }
        prev = Some((fg.0 as isize, now));
        let spent = tick.elapsed();
        thread::sleep(Duration::from_millis(interval_ms).saturating_sub(spent));
    }

    println!("\n### Watch: {seconds} s, a walk every {interval_ms} ms\n");
    println!("A tick \"changed\" when at least 10% (and 3) of the window's clickable elements moved, appeared or went away since the tick before.\n");
    println!("| App | Ticks | Walk p50 / p95 | Clickable p50 | Changed ticks | Changed with no event |");
    println!("| --- | --- | --- | --- | --- | --- |");
    for (exe, a) in &apps {
        let mut ms = a.walk_ms.clone();
        let mut n = a.clickable.clone();
        println!(
            "| {exe} | {} | {:.1} / {:.1} ms | {} | {} | {} |",
            a.ticks,
            pct(&mut ms, 0.5),
            pct(&mut ms, 0.95),
            pct_usize(&mut n, 0.5),
            a.changed,
            a.silent_changes
        );
    }
    for (exe, a) in &apps {
        if a.changed == 0 {
            continue;
        }
        println!("\n{exe}: events in the {} changed ticks (and in the {} unchanged ones)", a.changed, a.ticks - a.changed);
        let mut rows: Vec<(u32, u32, u32)> = a
            .with_change
            .keys()
            .chain(a.without_change.keys())
            .copied()
            .collect::<HashSet<_>>()
            .into_iter()
            .map(|e| {
                (
                    e,
                    a.with_change.get(&e).copied().unwrap_or(0),
                    a.without_change.get(&e).copied().unwrap_or(0),
                )
            })
            .collect();
        rows.sort_by_key(|r| std::cmp::Reverse((r.1, std::cmp::Reverse(r.2))));
        for (e, w, wo) in rows.iter().take(8) {
            println!("  {:<32} {w:>4} changed  {wo:>4} unchanged", event_name(*e));
        }
    }
    eprintln!("\nlog: {}", path.display());
    Ok(())
}

pub fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1]
}

pub fn pct_usize(v: &mut [usize], p: f64) -> usize {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1]
}
