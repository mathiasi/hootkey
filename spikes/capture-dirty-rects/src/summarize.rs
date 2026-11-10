// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns recorded logs into the markdown tables for docs/spikes/B-capture.md.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

use crate::log::{OutputInfo, Record};

#[derive(Default)]
struct PerOutput {
    frames: u64,
    pointer_only: u64,
    dirty_share: Vec<f64>,
    move_rects: u64,
    frames_with_moves: u64,
    handle_us: Vec<f64>,
    cpu_ms: f64,
    access_lost: u64,
    events: Vec<String>,
    /// When capture was working again after a loss, ns since start.
    recovered_at: Vec<u64>,
    readback_us: Vec<f64>,
    readback_mpx: Vec<f64>,
    full_readback_us: Vec<f64>,
}

/// Changes inside the scenario window, kept apart from everything else on
/// that monitor (other apps, the taskbar, a person using the machine).
struct Window {
    name: String,
    out: String,
    /// Output-local left/top/right/bottom.
    rect: [i32; 4],
    frames_inside: u64,
    inside_share: Vec<f64>,
    outside_px: u64,
}

fn overlap(a: &[i32; 4], b: &[i32; 4]) -> u64 {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0) as u64;
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0) as u64;
    w * h
}

pub fn run(files: &[PathBuf]) -> Result<(), String> {
    if files.is_empty() {
        return Err("summarize needs at least one .jsonl file".into());
    }
    for path in files {
        summarize_file(path)?;
    }
    Ok(())
}

fn summarize_file(path: &PathBuf) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut label = String::from("?");
    let mut outputs: Vec<OutputInfo> = Vec::new();
    let mut end_ns = 0u64;
    let mut stats: BTreeMap<String, PerOutput> = BTreeMap::new();
    let mut scenario: Option<String> = None;
    let mut window: Option<Window> = None;
    // The desktop-switch driver's marks: (switched away, switched back), ns.
    let mut switches: Vec<(u64, Option<u64>)> = Vec::new();

    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("{}: {e}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: Record = serde_json::from_str(&line)
            .map_err(|e| format!("{}:{}: {e}", path.display(), n + 1))?;
        match record {
            Record::Start {
                label: l,
                outputs: o,
                ..
            } => {
                label = l;
                outputs = o;
            }
            Record::Scenario { name, out, rect } => {
                if let (Some(out), Some(r)) = (out, rect)
                    && let Some(o) = outputs.iter().find(|o| o.name == out)
                {
                    window = Some(Window {
                        name: name.clone(),
                        out,
                        rect: [r[0] - o.x, r[1] - o.y, r[2] - o.x, r[3] - o.y],
                        frames_inside: 0,
                        inside_share: Vec::new(),
                        outside_px: 0,
                    });
                }
                scenario = Some(name);
            }
            Record::Frame {
                out,
                pointer_only,
                moves,
                dirty,
                dirty_px,
                handle_us,
                readback_us,
                full_readback_us,
                ..
            } => {
                if let Some(w) = window.as_mut().filter(|w| w.out == out && !pointer_only) {
                    let inside: u64 = dirty.iter().map(|d| overlap(d, &w.rect)).sum();
                    w.outside_px += dirty_px - inside;
                    if inside > 0 {
                        w.frames_inside += 1;
                        let area = overlap(&w.rect, &w.rect).max(1);
                        w.inside_share.push(inside as f64 / area as f64);
                    }
                }
                let area = outputs
                    .iter()
                    .find(|o| o.name == out)
                    .map_or(0, |o| (o.w.max(0) as u64) * (o.h.max(0) as u64));
                let s = stats.entry(out).or_default();
                if pointer_only {
                    s.pointer_only += 1;
                    continue;
                }
                s.frames += 1;
                if area > 0 {
                    s.dirty_share.push(dirty_px as f64 / area as f64);
                }
                s.move_rects += moves.len() as u64;
                s.frames_with_moves += u64::from(!moves.is_empty());
                s.handle_us.push(f64::from(handle_us));
                if let Some(us) = readback_us {
                    s.readback_us.push(f64::from(us));
                    s.readback_mpx.push(dirty_px as f64 / 1e6);
                }
                if let Some(us) = full_readback_us {
                    s.full_readback_us.push(f64::from(us));
                }
            }
            Record::Cpu { out, cpu_ms, .. } => stats.entry(out).or_default().cpu_ms = cpu_ms,
            Record::Event { t_ns, out, what } if out == "driver" => {
                if what == "switch away" {
                    switches.push((t_ns, None));
                } else if what == "switched back"
                    && let Some(last) = switches.last_mut()
                {
                    last.1 = Some(t_ns);
                } else {
                    println!("driver: {what}");
                }
            }
            Record::Event { t_ns, out, what } => {
                let s = stats.entry(out).or_default();
                s.access_lost += u64::from(what == "access lost");
                if what.starts_with("recovered after") {
                    s.recovered_at.push(t_ns);
                }
                if !what.starts_with("opened via") {
                    s.events.push(what);
                }
            }
            Record::End { t_ns } => end_ns = t_ns,
        }
    }

    let secs = (end_ns as f64 / 1e9).max(1e-9);
    println!(
        "### {label} ({secs:.0} s, {}{})\n",
        path.file_name()
            .map_or_else(String::new, |f| f.to_string_lossy().into_owned()),
        scenario.map_or_else(String::new, |s| format!(", driven: {s}"))
    );
    if let Some(w) = window.as_mut() {
        let [l, t, r, b] = w.rect;
        println!(
            "| Scenario window | Frames/s with changes inside | Inside: share of window p50 | p95 | Elsewhere on {}: Mpx/s |",
            w.out
        );
        println!("| --- | --- | --- | --- | --- |");
        println!(
            "| {} {}x{} at ({l}, {t}) | {:.1} | {} | {} | {:.2} |\n",
            w.name,
            r - l,
            b - t,
            w.frames_inside as f64 / secs,
            percentile(&mut w.inside_share, 0.50)
                .map_or("–".into(), |v| format!("{:.1}%", v * 100.0)),
            percentile(&mut w.inside_share, 0.95)
                .map_or("–".into(), |v| format!("{:.1}%", v * 100.0)),
            w.outside_px as f64 / secs / 1e6,
        );
    }
    println!(
        "| Monitor | Frames/s | Pointer-only | Dirty area p50 | Dirty area p95 | Move rects/s | Frames with moves | Handle p95 | Capture CPU | Access lost |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    for o in &outputs {
        let Some(s) = stats.get_mut(&o.name) else {
            continue;
        };
        let total = s.frames + s.pointer_only;
        println!(
            "| {} ({}x{}) | {:.1} | {} | {} | {} | {:.1} | {} | {} | {:.2}% | {} |",
            o.name,
            o.w,
            o.h,
            s.frames as f64 / secs,
            pct(s.pointer_only as f64, total as f64),
            percentile(&mut s.dirty_share, 0.50)
                .map_or("–".into(), |v| format!("{:.2}%", v * 100.0)),
            percentile(&mut s.dirty_share, 0.95)
                .map_or("–".into(), |v| format!("{:.2}%", v * 100.0)),
            s.move_rects as f64 / secs,
            pct(s.frames_with_moves as f64, s.frames as f64),
            percentile(&mut s.handle_us, 0.95).map_or("–".into(), |v| format!("{v:.0} µs")),
            s.cpu_ms / (secs * 1000.0) * 100.0,
            s.access_lost,
        );
    }
    if stats
        .values()
        .any(|s| !s.readback_us.is_empty() || !s.full_readback_us.is_empty())
    {
        let ms = |v: Option<f64>| v.map_or("–".into(), |us| format!("{:.2} ms", us / 1000.0));
        println!(
            "\n| Monitor | Dirty readback p50 | p95 | Dirty Mpx per frame, median | Full-frame readback p50 | p95 |"
        );
        println!("| --- | --- | --- | --- | --- | --- |");
        for o in &outputs {
            let Some(s) = stats.get_mut(&o.name) else {
                continue;
            };
            println!(
                "| {} | {} | {} | {} | {} | {} |",
                o.name,
                ms(percentile(&mut s.readback_us, 0.50)),
                ms(percentile(&mut s.readback_us, 0.95)),
                percentile(&mut s.readback_mpx, 0.50).map_or("–".into(), |v| format!("{v:.2}")),
                ms(percentile(&mut s.full_readback_us, 0.50)),
                ms(percentile(&mut s.full_readback_us, 0.95)),
            );
        }
    }
    if !switches.is_empty() {
        println!(
            "\n{} switches to an empty desktop. Recovery = capture working again, measured from the switch back.\n",
            switches.len()
        );
        println!("| Monitor | Access lost | Recovery after each switch back | Worst |");
        println!("| --- | --- | --- | --- |");
        for o in &outputs {
            let Some(s) = stats.get(&o.name) else {
                continue;
            };
            // Pair each switch with the *last* recovery before the next switch:
            // a duplication reopened right at the switch back can be lost
            // again within ~20 ms, and only the one that stays counts.
            let delays: Vec<Option<f64>> = switches
                .iter()
                .enumerate()
                .map(|(i, &(away, back))| {
                    let back = back?;
                    let next = switches.get(i + 1).map_or(u64::MAX, |n| n.0);
                    let rec = s
                        .recovered_at
                        .iter()
                        .rev()
                        .find(|&&t| t >= away && t < next)?;
                    Some((*rec as f64 - back as f64) / 1e6)
                })
                .collect();
            let cells: Vec<String> = delays
                .iter()
                .map(|d| d.map_or("not lost".into(), |ms| format!("{ms:.0} ms")))
                .collect();
            let worst = delays
                .iter()
                .flatten()
                .copied()
                .fold(None, |m: Option<f64>, d| Some(m.map_or(d, |m| m.max(d))));
            println!(
                "| {} | {} | {} | {} |",
                o.name,
                s.access_lost,
                cells.join(", "),
                worst.map_or("–".into(), |w| format!("{w:.0} ms"))
            );
        }
    }
    for o in &outputs {
        if let Some(s) = stats.get(&o.name)
            && !s.events.is_empty()
        {
            println!("\n{}: {}", o.name, s.events.join("; "));
        }
    }
    println!();
    Ok(())
}

fn pct(part: f64, whole: f64) -> String {
    if whole == 0.0 {
        "–".into()
    } else {
        format!("{:.0}%", part / whole * 100.0)
    }
}

fn percentile(v: &mut [f64], p: f64) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let i = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
    Some(v[i])
}
