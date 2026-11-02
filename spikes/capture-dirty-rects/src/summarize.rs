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
            Record::Frame {
                out,
                pointer_only,
                moves,
                dirty_px,
                handle_us,
                ..
            } => {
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
            }
            Record::Cpu { out, cpu_ms, .. } => stats.entry(out).or_default().cpu_ms = cpu_ms,
            Record::Event { out, what, .. } => {
                let s = stats.entry(out).or_default();
                s.access_lost += u64::from(what == "access lost");
                if !what.starts_with("opened via") {
                    s.events.push(what);
                }
            }
            Record::End { t_ns } => end_ns = t_ns,
        }
    }

    let secs = (end_ns as f64 / 1e9).max(1e-9);
    println!(
        "### {label} ({secs:.0} s, {})\n",
        path.file_name()
            .map_or_else(String::new, |f| f.to_string_lossy().into_owned())
    );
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
