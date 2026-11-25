// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike C: what UI Automation costs, for the M1 accessibility provider.
//!
//!   uia-snapshot walk  [--warm 5]
//!   uia-snapshot watch [--seconds 60] [--interval-ms 250]
//!
//! `walk` queries every visible top-level window once cold and `--warm` more
//! times, with the M1 plan's cached query. It reports the time and element
//! counts per window, then the cost of the occlusion check over every
//! clickable element and how many survive it on each monitor.
//!
//! `watch` re-walks the foreground window while you use it, and logs which
//! WinEvents came from that window, to see what signals a change.
//!
//! Only executable names, window classes, counts and timings are printed or
//! logged: never window titles, element names or text.

use std::process::ExitCode;

#[cfg(windows)]
mod desk;
#[cfg(windows)]
mod uia;
#[cfg(windows)]
mod watch;

const USAGE: &str = "usage: uia-snapshot walk  [--warm N]
       uia-snapshot watch [--seconds N] [--interval-ms N]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn run() -> Result<(), String> {
    Err("uia-snapshot needs Windows".into())
}

#[cfg(windows)]
fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut warm, mut seconds, mut interval_ms) = (5usize, 60u64, 250u64);
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
        let n: u64 = v.parse().map_err(|e| format!("{a}: {e}"))?;
        match a.as_str() {
            "--warm" => warm = n as usize,
            "--seconds" => seconds = n,
            "--interval-ms" => interval_ms = n,
            _ => return Err(format!("bad option {a}\n{USAGE}")),
        }
    }
    desk::dpi_aware();
    let q = uia::Query::new(500, 2000)?;
    match args.first().map(String::as_str) {
        Some("walk") => walk::run(&q, warm),
        Some("watch") => watch::run(&q, seconds, interval_ms),
        _ => Err(USAGE.into()),
    }
}

#[cfg(windows)]
mod walk {
    use std::collections::BTreeMap;
    use std::fs::{self, File};
    use std::io::Write;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    use crate::desk;
    use crate::uia::{Query, Walk};
    use crate::watch::{pct, pct_usize};

    pub fn run(q: &Query, warm: usize) -> Result<(), String> {
        let wins = desk::top_level_windows();
        eprintln!("{} visible top-level windows", wins.len());

        // Round 0 is cold: the first query of each window from this process.
        let mut walks: Vec<Vec<Walk>> = vec![Vec::new(); wins.len()];
        let mut round_ms = Vec::new();
        for round in 0..=warm {
            let t = Instant::now();
            for (w, out) in wins.iter().zip(walks.iter_mut()) {
                out.push(q.walk(w.hwnd, w.rect));
            }
            round_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            eprintln!("round {round}: {:.0} ms", round_ms[round]);
        }

        // Occlusion over the last round's clickable elements.
        let t = Instant::now();
        let (mut checked, mut offscreen, mut covered) = (0usize, 0usize, 0usize);
        let mut per_monitor: BTreeMap<String, usize> = BTreeMap::new();
        let mut per_exe_visible: BTreeMap<String, usize> = BTreeMap::new();
        for (w, ws) in wins.iter().zip(&walks) {
            let Some(last) = ws.last() else { continue };
            for item in &last.clickable {
                checked += 1;
                let (x, y) = item.center();
                match desk::monitor_at(x, y) {
                    None => offscreen += 1,
                    Some(m) if desk::visible_on(w.hwnd, x, y) => {
                        *per_monitor.entry(m).or_insert(0) += 1;
                        *per_exe_visible.entry(w.exe.clone()).or_insert(0) += 1;
                    }
                    Some(_) => covered += 1,
                }
            }
        }
        let occlusion_ms = t.elapsed().as_secs_f64() * 1000.0;

        let dir = std::path::Path::new("spikes/uia-snapshot/logs");
        let _ = fs::create_dir_all(dir);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = dir.join(format!("walk-{stamp}.jsonl"));
        let mut log = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;

        println!("\n### Walk: {} windows, 1 cold round and {warm} warm\n", wins.len());
        println!("Only windows with clickable elements or a walk over 2 ms are listed; z = 0 is the topmost.\n");
        println!("| z | App | Class | Size | Elements | Clickable | Cold | Warm p50 | Warm max | Clickable min–max | Error |");
        println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
        let mut per_exe: BTreeMap<String, (usize, f64, Vec<f64>)> = BTreeMap::new();
        let mut hidden = 0;
        for (w, ws) in wins.iter().zip(&walks) {
            let Some(cold) = ws.first() else { continue };
            let mut warm_ms: Vec<f64> = ws[1..].iter().map(Walk::ms).collect();
            let counts: Vec<usize> = ws.iter().map(|x| x.clickable.len()).collect();
            let last = ws.last().unwrap_or(cold);
            let e = per_exe.entry(w.exe.clone()).or_default();
            e.0 += last.clickable.len();
            e.1 += cold.ms();
            e.2.push(pct(&mut warm_ms.clone(), 0.5));
            let line = serde_json::json!({
                "z": w.z, "exe": w.exe, "class": w.class,
                "w": w.rect.right - w.rect.left, "h": w.rect.bottom - w.rect.top,
                "ex_style": w.ex_style,
                "walks": ws.iter().map(|x| serde_json::json!({
                    "ms_root": x.ms_root, "ms_find": x.ms_find, "ms_read": x.ms_read,
                    "total": x.total, "clickable": x.clickable.len(), "duplicates": x.duplicates,
                    "error": x.error,
                })).collect::<Vec<_>>(),
            });
            let _ = writeln!(log, "{line}");
            let worth = !last.clickable.is_empty() || ws.iter().any(|x| x.ms() > 2.0);
            if !worth {
                hidden += 1;
                continue;
            }
            println!(
                "| {} | {} | {} | {}×{} | {} | {} | {:.1} ms | {:.1} ms | {:.1} ms | {}–{} | {} |",
                w.z,
                w.exe,
                w.class,
                w.rect.right - w.rect.left,
                w.rect.bottom - w.rect.top,
                last.total,
                last.clickable.len(),
                cold.ms(),
                pct(&mut warm_ms, 0.5),
                pct(&mut warm_ms, 1.0),
                counts.iter().min().unwrap_or(&0),
                counts.iter().max().unwrap_or(&0),
                ws.iter().find_map(|x| x.error.clone()).unwrap_or_default(),
            );
        }
        println!("\n{hidden} more windows had no clickable elements and walked in under 2 ms.");

        println!("\n**Per app:**\n");
        println!("| App | Clickable (last round) | Cold, summed | Warm p50, summed | Visible after occlusion |");
        println!("| --- | --- | --- | --- | --- |");
        for (exe, (n, cold, warm_p50)) in &per_exe {
            println!(
                "| {exe} | {n} | {cold:.1} ms | {:.1} ms | {} |",
                warm_p50.iter().filter(|v| v.is_finite()).sum::<f64>(),
                per_exe_visible.get(exe).copied().unwrap_or(0)
            );
        }

        let mut warm_rounds = round_ms[1..].to_vec();
        println!("\n**Whole desktop:** cold round {:.0} ms; warm rounds p50 {:.0} ms, max {:.0} ms.", round_ms[0], pct(&mut warm_rounds, 0.5), pct(&mut warm_rounds, 1.0));
        println!(
            "\n**Occlusion check:** {checked} clickable elements in {occlusion_ms:.2} ms ({:.2} µs each). {offscreen} were off every monitor, {covered} were covered by another window, and {} are visible:",
            occlusion_ms * 1000.0 / checked.max(1) as f64,
            checked - offscreen - covered
        );
        for (m, n) in &per_monitor {
            println!("- {m}: {n}");
        }
        let mut per: Vec<usize> = per_monitor.values().copied().collect();
        println!(
            "\nLabels cover all monitors at once: {} visible in total, at most {} on one monitor. 8 keys give 512 labels in three keystrokes; 10 keys give 1000.",
            checked - offscreen - covered,
            pct_usize(&mut per, 1.0)
        );
        eprintln!("\nlog: {}", path.display());
        Ok(())
    }
}
