// SPDX-License-Identifier: GPL-3.0-or-later
//! The CI gate (docs/PLAN.md, "Bench and fixtures"): the base commit's bench
//! and this one run in turns on the same runner, on this commit's fixtures,
//! since shared runners differ too much from one run to the next to compare
//! with a stored number. Which of them goes first alternates, so what drifts
//! within a turn lands on both alike.
//!
//! It fails if this commit is more than `tolerance` slower, by the median
//! over the turns, in searching a tile (p50 or p95) or in all tiles of a
//! monitor (p50, and at each scale on its own); if either report lacks one
//! of those times; or if this commit finds fewer targets, or fewer through
//! the merge's hints. Recall on the fixtures is exact, so any drop counts.
//!
//! A base whose report has another [`report::VERSION`] can't be compared,
//! and skips the gate. Any other failure of either bench fails it. That
//! includes a base that can't run this commit's fixtures, which no version
//! helps: a change that fixes the bench or the detector for a new fixture,
//! or that renames a field of `annotations.json`, fails here however right
//! it is. So the fix goes in first, and the fixture in a change after it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::report::{self, Report, Stage};

#[derive(Clone, Debug)]
pub struct Options {
    pub base: PathBuf,
    pub head: PathBuf,
    pub fixtures: PathBuf,
    /// Rounded up to an even number, so each side goes first as often.
    pub turns: usize,
    pub tolerance: f64,
}

/// What the gate found, and whether it passes.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub pass: bool,
    pub summary: String,
}

impl Outcome {
    /// The reason goes in the summary: CI's job summary has nothing else.
    fn failed(why: &str) -> Self {
        Self {
            pass: false,
            summary: format!("Gate failed: {why}\n"),
        }
    }
}

/// Why a bench gave no report to compare.
#[derive(Clone, Debug, PartialEq)]
enum NoReport {
    /// It ran, and its report has this other version.
    OtherVersion(u32),
    Failed(String),
}

impl NoReport {
    fn message(self, side: &str) -> String {
        match self {
            Self::OtherVersion(v) => format!(
                "the {side} commit's report has version {v}, not {}",
                report::VERSION
            ),
            Self::Failed(e) => format!("the {side} commit's bench failed: {e}"),
        }
    }
}

fn bench(bin: &Path, fixtures: &Path) -> Result<Report, NoReport> {
    let failed = |e: String| NoReport::Failed(format!("{}: {e}", bin.display()));
    let out = Command::new(bin)
        .args(["run", "--json", "--rounds", "2", "--fixtures"])
        .arg(fixtures)
        .output()
        .map_err(|e| failed(e.to_string()))?;
    if !out.status.success() {
        return Err(failed(format!(
            "exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    parse(&out.stdout)
}

/// The version is read on its own first: another version's report may not
/// have this one's fields.
fn parse(json: &[u8]) -> Result<Report, NoReport> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let failed = |e: serde_json::Error| NoReport::Failed(format!("not a report ({e})"));
    let Version { version } = serde_json::from_slice(json).map_err(failed)?;
    if version != report::VERSION {
        return Err(NoReport::OtherVersion(version));
    }
    serde_json::from_slice(json).map_err(failed)
}

pub fn gate(o: &Options) -> Outcome {
    run(
        o.turns,
        o.tolerance,
        || bench(&o.base, &o.fixtures),
        || bench(&o.head, &o.fixtures),
    )
}

/// The gate over two benches, each called once a turn.
fn run(
    turns: usize,
    tolerance: f64,
    mut base: impl FnMut() -> Result<Report, NoReport>,
    mut head: impl FnMut() -> Result<Report, NoReport>,
) -> Outcome {
    let (mut bases, mut heads) = (Vec::new(), Vec::new());
    for turn in 0..turns.max(1).next_multiple_of(2) {
        let base_first = turn % 2 == 0;
        for is_base in [base_first, !base_first] {
            if !is_base {
                match head() {
                    Ok(r) => heads.push(r),
                    Err(e) => return Outcome::failed(&e.message("head")),
                }
                continue;
            }
            match base() {
                Ok(r) => bases.push(r),
                Err(e @ NoReport::OtherVersion(_)) => {
                    return Outcome {
                        pass: true,
                        summary: format!("Gate skipped: {}.\n", e.message("base")),
                    };
                }
                Err(e) => return Outcome::failed(&e.message("base")),
            }
        }
    }
    compare(&bases, &heads, tolerance)
}

/// The median over the turns, or none if a turn has no such time. One of
/// 0 µs is none too: that is what a report gives for a stage it never timed.
fn median(reports: &[Report], time: impl Fn(&Report) -> Option<f64>) -> Option<f64> {
    let mut v: Vec<f64> = reports
        .iter()
        .map(|r| time(r).filter(|t| *t > 0.0))
        .collect::<Option<_>>()?;
    v.sort_by(f64::total_cmp);
    // With an even number, the mean of the middle two: the turns a side went
    // first and those it went second can be two groups, with the middle
    // between them, and either one alone would be a whole group off.
    let (low, high) = (v.len().checked_sub(1)? / 2, v.len() / 2);
    Some(f64::midpoint(v[low], v[high]))
}

fn stage(r: &Report, name: &str, time: fn(&Stage) -> f64) -> Option<f64> {
    r.stages.iter().find(|s| s.name == name).map(time)
}

fn percent(scale: f64) -> u32 {
    (scale * 100.0).round() as u32
}

/// The mean over the images at one scale of each one's p50. A p50 over the
/// images too would be one image's time, and miss the slower ones'.
fn monitor_at(r: &Report, scale: u32) -> Option<f64> {
    let times: Vec<f64> = r
        .images
        .iter()
        .filter(|i| percent(i.scale) == scale)
        .map(|i| i.monitor_p50_us)
        .collect();
    let timed = !times.is_empty() && times.iter().all(|t| *t > 0.0);
    timed.then(|| times.iter().sum::<f64>() / times.len() as f64)
}

const MONITOR: &str = "all tiles of a monitor";

/// One time of both sides, as the gate's table shows it.
struct Row {
    name: String,
    gated: bool,
    base: Option<f64>,
    head: Option<f64>,
}

fn rows(base: &[Report], head: &[Report]) -> Vec<Row> {
    let row = |name: String, gated: bool, time: &dyn Fn(&Report) -> Option<f64>| Row {
        name,
        gated,
        base: median(base, time),
        head: median(head, time),
    };
    let p50 = |name: &str, gated: bool| {
        row(format!("{name}, p50"), gated, &|r| {
            stage(r, name, |s| s.p50_us)
        })
    };
    let mut rows = vec![
        p50("downscale", false),
        p50("hash", false),
        p50("search", true),
        // The report has no search time per scale, so the p95 stands in: the
        // p50 over both scales' tiles can stay put when one scale is slower.
        row("search, p95".into(), true, &|r| {
            stage(r, "search", |s| s.p95_us)
        }),
        p50("seams", false),
        p50("merge", false),
        p50(MONITOR, true),
    ];
    let scales: BTreeSet<u32> = base
        .iter()
        .chain(head)
        .flat_map(|r| r.images.iter().map(|i| percent(i.scale)))
        .collect();
    for s in scales {
        rows.push(row(format!("{MONITOR} at {s}%"), true, &|r| {
            monitor_at(r, s)
        }));
    }
    rows
}

/// The verdict from both sides' reports, one per turn.
pub fn compare(base: &[Report], head: &[Report], tolerance: f64) -> Outcome {
    let (Some(b), Some(h)) = (base.first(), head.first()) else {
        return Outcome::failed("no reports.");
    };
    let mut s = String::new();
    let mut pass = true;
    let _ = writeln!(
        s,
        "### Bench gate: {} turns, base and head going first in turn\n\n| Time | Base | Head | Head / base | Gated |\n| --- | --- | --- | --- | --- |",
        base.len()
    );
    let us = |t: Option<f64>| t.map_or("–".into(), |t| format!("{t:.1} µs"));
    for r in rows(base, head) {
        let ratio = r.base.zip(r.head).map(|(b, h)| h / b);
        let (ok, verdict) = match ratio {
            _ if !r.gated => (true, "no"),
            None => (false, "**missing**"),
            Some(x) if x > 1.0 + tolerance => (false, "**slower**"),
            Some(_) => (true, "ok"),
        };
        pass &= ok;
        let _ = writeln!(
            s,
            "| {} | {} | {} | {} | {verdict} |",
            r.name,
            us(r.base),
            us(r.head),
            ratio.map_or("–".into(), |x| format!("{x:.2}"))
        );
    }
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
    use crate::pipeline::Times;
    use crate::report::ImageRow;
    use crate::score::Score;

    /// A report of 4 images at 100% and 4 at 150%, as the fixtures are,
    /// each scale's search and whole monitor `slow` times as long as usual.
    fn report(slow: [f64; 2], found: usize) -> Report {
        let mut times = Times::default();
        let mut images = Vec::new();
        for (scale, slow, monitor) in [(1.0, slow[0], 4000.0), (1.5, slow[1], 8000.0)] {
            for _ in 0..4 {
                times
                    .search
                    .extend([90.0, 100.0, 110.0, 120.0].map(|t| t * slow));
                times.monitor.push(monitor * slow);
                images.push(ImageRow {
                    scale,
                    monitor_p50_us: monitor * slow,
                    ..ImageRow::default()
                });
            }
        }
        Report {
            version: report::VERSION,
            stages: report::stages(&times),
            images,
            total: Score {
                targets: 10,
                found,
                ..Score::default()
            },
            ..Report::default()
        }
    }

    fn usual() -> Report {
        report([1.0, 1.0], 8)
    }

    /// The table's rows that don't pass.
    fn bad(base: &Report, head: &Report) -> Vec<String> {
        let o = compare(std::slice::from_ref(base), std::slice::from_ref(head), 0.2);
        let rows: Vec<String> = o
            .summary
            .lines()
            .filter(|l| l.ends_with("** |"))
            .map(|l| l.split(" | ").next().unwrap()[2..].to_string())
            .collect();
        assert_eq!(o.pass, rows.is_empty(), "{}", o.summary);
        rows
    }

    #[test]
    fn ten_percent_slower_passes_and_thirty_fails() {
        let side = |slow: [f64; 3]| slow.map(|s| report([s, s], 8));
        let base = side([1.0, 1.04, 0.98]);
        assert!(compare(&base, &side([1.10, 1.11, 1.09]), 0.2).pass);
        assert!(!compare(&base, &side([1.30, 1.31, 1.29]), 0.2).pass);
    }

    #[test]
    fn one_target_fewer_fails() {
        let base = [usual()];
        assert!(!compare(&base, &[report([0.9, 0.9], 7)], 0.2).pass);
        assert!(compare(&base, &[report([0.9, 0.9], 9)], 0.2).pass);
    }

    #[test]
    fn a_gated_stage_missing_from_either_report_fails() {
        for (name, rows) in [
            ("search", &["search, p50", "search, p95"][..]),
            (MONITOR, &["all tiles of a monitor, p50"]),
        ] {
            let mut renamed = usual();
            for s in renamed.stages.iter_mut().filter(|s| s.name == name) {
                s.name = "renamed".into();
            }
            assert_eq!(bad(&usual(), &renamed), rows);
            assert_eq!(bad(&renamed, &usual()), rows);
        }
        // A stage that isn't gated may come and go.
        let mut fewer = usual();
        fewer.stages.retain(|s| s.name != "hash");
        assert!(bad(&usual(), &fewer).is_empty());
    }

    #[test]
    fn images_without_a_time_or_without_one_scale_fail() {
        let mut untimed = usual();
        untimed.images[7].monitor_p50_us = 0.0;
        let mut one_scale = usual();
        one_scale.images.truncate(4);
        for r in [untimed, one_scale] {
            assert_eq!(bad(&usual(), &r), ["all tiles of a monitor at 150%"]);
            assert_eq!(bad(&r, &usual()), ["all tiles of a monitor at 150%"]);
        }
    }

    #[test]
    fn slower_at_one_scale_alone_fails() {
        // Neither p50 over both scales shows it.
        let at_150 = report([1.0, 1.3], 8);
        assert_eq!(
            bad(&usual(), &at_150),
            ["search, p95", "all tiles of a monitor at 150%"]
        );
        let at_100 = report([1.3, 1.0], 8);
        assert!(bad(&usual(), &at_100).contains(&"all tiles of a monitor at 100%".into()));
    }

    #[test]
    fn a_base_bench_that_fails_fails_the_gate() {
        // The summary says which bench failed, and why.
        let failed = || Err(NoReport::Failed("exit code: 1".into()));
        let fails = |o: Outcome, why: &str| {
            assert!(!o.pass && o.summary.starts_with(why), "{o:?}");
        };
        fails(
            run(2, 0.2, failed, || Ok(usual())),
            "Gate failed: the base commit's bench failed: exit code: 1",
        );
        fails(
            run(2, 0.2, || Ok(usual()), failed),
            "Gate failed: the head commit's bench failed: exit code: 1",
        );

        let nowhere = std::env::temp_dir().join("hootkey-bench-no-such-program");
        let o = gate(&Options {
            base: nowhere.clone(),
            head: nowhere.clone(),
            fixtures: nowhere,
            turns: 2,
            tolerance: 0.2,
        });
        fails(o, "Gate failed: the base commit's bench failed: ");
    }

    #[test]
    fn only_a_base_of_another_version_skips_the_gate() {
        let old = || Err(NoReport::OtherVersion(0));
        let o = run(2, 0.2, old, || Ok(usual()));
        assert!(o.pass && o.summary.starts_with("Gate skipped"), "{o:?}");
        assert!(!run(2, 0.2, || Ok(usual()), old).pass);
    }

    #[test]
    fn a_report_of_another_version_is_told_from_no_report() {
        let json = serde_json::to_vec(&usual()).unwrap();
        assert_eq!(parse(&json), Ok(usual()));
        // Its other fields needn't be this version's.
        assert_eq!(
            parse(br#"{"version": 0, "times": []}"#),
            Err(NoReport::OtherVersion(0))
        );
        let this = format!(r#"{{"version": {}}}"#, report::VERSION);
        for none in ["", "a panic", r#"{"stages": []}"#, &this] {
            let got = parse(none.as_bytes());
            assert!(matches!(got, Err(NoReport::Failed(_))), "{none}: {got:?}");
        }
    }

    #[test]
    fn the_median_of_an_even_number_is_between_the_middle_two() {
        let of = |slow: &[f64]| {
            let r: Vec<Report> = slow.iter().map(|s| report([*s, *s], 8)).collect();
            median(&r, |r| monitor_at(r, 100)).map(f64::round)
        };
        assert_eq!(of(&[0.7, 1.0, 1.0, 0.7]), Some(3400.0));
        assert_eq!(of(&[1.1, 0.7, 1.0]), Some(4000.0));
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn a_warm_second_place_does_not_hide_a_slower_head() {
        // The second bench of each turn takes 0.7 of its time, so a head
        // that always went second would read 1.3 × 0.7 = 0.91.
        let order = std::cell::RefCell::new(String::new());
        let bench = |side: char, slow: f64| {
            let mut o = order.borrow_mut();
            let warm = if o.len() % 2 == 1 { 0.7 } else { 1.0 };
            o.push(side);
            Ok(report([slow * warm; 2], 8))
        };
        let gate = |head: f64| run(5, 0.2, || bench('b', 1.0), || bench('h', head));
        assert!(!gate(1.3).pass);
        // 5 turns are made 6, so each side goes first 3 times.
        assert_eq!(order.take(), "bhhbbhhbbhhb");
        assert!(gate(1.0).pass);
    }
}
