// SPDX-License-Identifier: GPL-3.0-or-later
//! The CI gate (docs/PLAN.md, "Bench and fixtures"): the base commit's bench
//! and this one run in turns on the same runner, on this commit's fixtures,
//! since shared runners differ too much from one run to the next to compare
//! with a stored number.
//!
//! It fails if this commit is more than `tolerance` slower at p50, by the
//! median over the turns, in searching a tile or in all tiles of a monitor;
//! or if it finds fewer targets, or fewer through the merge's hints. Recall
//! and extras on the fixtures are exact, so any drop counts.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::report::{self, Report};

#[derive(Clone, Debug)]
pub struct Options {
    pub base: PathBuf,
    pub head: PathBuf,
    pub fixtures: PathBuf,
    pub turns: usize,
    pub tolerance: f64,
}

/// What the gate found, and whether it passes.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub pass: bool,
    pub summary: String,
}

fn bench(bin: &Path, fixtures: &Path) -> Result<Report, String> {
    let out = Command::new(bin)
        .args(["run", "--json", "--rounds", "2", "--fixtures"])
        .arg(fixtures)
        .output()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{} exited with {}: {}",
            bin.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let r: Report = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("{}: not a report ({e})", bin.display()))?;
    if r.version != report::VERSION {
        return Err(format!(
            "{}: report version {}, not {}",
            bin.display(),
            r.version,
            report::VERSION
        ));
    }
    Ok(r)
}

fn p50(r: &Report, stage: &str) -> f64 {
    r.stages
        .iter()
        .find(|s| s.name == stage)
        .map_or(0.0, |s| s.p50_us)
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Times are gated on these stages.
const GATED: [&str; 2] = ["search", "all tiles of a monitor"];
const SHOWN: [&str; 6] = [
    "downscale",
    "hash",
    "search",
    "seams",
    "merge",
    "all tiles of a monitor",
];

pub fn gate(o: &Options) -> Result<Outcome, String> {
    let (mut base, mut head) = (Vec::new(), Vec::new());
    for turn in 0..o.turns.max(1) {
        match bench(&o.base, &o.fixtures) {
            Ok(r) => base.push(r),
            Err(e) if turn == 0 => {
                return Ok(Outcome {
                    pass: true,
                    summary: format!(
                        "Gate skipped: the base commit's bench gave no report it can compare ({e}).\n"
                    ),
                });
            }
            Err(e) => return Err(e),
        }
        head.push(bench(&o.head, &o.fixtures)?);
    }
    Ok(compare(&base, &head, o.tolerance))
}

/// The verdict from both sides' reports, one per turn.
pub fn compare(base: &[Report], head: &[Report], tolerance: f64) -> Outcome {
    let mut s = String::new();
    let mut pass = true;
    let _ = writeln!(
        s,
        "### Bench gate: {} turns each, base then head\n\n| Stage | Base p50 | Head p50 | Head / base | Gated |\n| --- | --- | --- | --- | --- |",
        base.len()
    );
    for stage in SHOWN {
        let b = median(base.iter().map(|r| p50(r, stage)).collect());
        let h = median(head.iter().map(|r| p50(r, stage)).collect());
        let ratio = if b > 0.0 { h / b } else { 1.0 };
        let gated = GATED.contains(&stage);
        let bad = gated && ratio > 1.0 + tolerance;
        pass &= !bad;
        let _ = writeln!(
            s,
            "| {stage} | {b:.1} µs | {h:.1} µs | {ratio:.2} | {} |",
            if !gated {
                "no"
            } else if bad {
                "**slower**"
            } else {
                "ok"
            }
        );
    }
    let (Some(b), Some(h)) = (base.first(), head.first()) else {
        return Outcome {
            pass: false,
            summary: s + "\nNo reports.\n",
        };
    };
    let (bt, ht) = (&b.total, &h.total);
    let _ = writeln!(
        s,
        "\n| Fixtures | Base | Head |\n| --- | --- | --- |\n| targets found | {} of {} | {} of {} |\n| targets found by hints in gaps | {} | {} |\n| extras | {} | {} |\n| hints in gaps | {} | {} |\n| their extras | {} | {} |",
        bt.found,
        bt.targets,
        ht.found,
        ht.targets,
        bt.hint_found,
        ht.hint_found,
        bt.extras,
        ht.extras,
        bt.hints,
        ht.hints,
        bt.hint_extras,
        ht.hint_extras
    );
    if ht.found < bt.found || ht.hint_found < bt.hint_found {
        pass = false;
        let _ = writeln!(s, "\n**Recall dropped.**");
    }
    let _ = writeln!(
        s,
        "\n{}",
        if pass { "Gate passed." } else { "Gate failed." }
    );
    Outcome { pass, summary: s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Stage;
    use crate::score::Score;

    fn report(search: f64, found: usize) -> Report {
        Report {
            version: report::VERSION,
            stages: vec![
                Stage {
                    name: "search".into(),
                    p50_us: search,
                    ..Stage::default()
                },
                Stage {
                    name: "all tiles of a monitor".into(),
                    p50_us: search * 30.0,
                    ..Stage::default()
                },
            ],
            total: Score {
                targets: 10,
                found,
                ..Score::default()
            },
            ..Report::default()
        }
    }

    #[test]
    fn ten_percent_slower_passes_and_thirty_fails() {
        let base = [report(100.0, 8), report(104.0, 8), report(98.0, 8)];
        let a = [report(110.0, 8), report(111.0, 8), report(109.0, 8)];
        assert!(compare(&base, &a, 0.2).pass);
        let b = [report(130.0, 8), report(131.0, 8), report(129.0, 8)];
        assert!(!compare(&base, &b, 0.2).pass);
    }

    #[test]
    fn one_target_fewer_fails() {
        let base = [report(100.0, 8)];
        assert!(!compare(&base, &[report(90.0, 7)], 0.2).pass);
        assert!(compare(&base, &[report(90.0, 9)], 0.2).pass);
    }
}
