// SPDX-License-Identifier: GPL-3.0-or-later
//! What `run` prints: per-stage p50 and p95, and per image and per app the
//! recall and extras. As Markdown tables, or as JSON for the CI gate.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::labels::Blind;
use crate::pipeline::Times;
use crate::score::Score;

/// The JSON's version. The gate skips a base whose report has another, and
/// fails on one it can't read or that lacks a gated time.
///
/// So raise it in a change that renames a gated stage, or that renames any
/// field of the report, gives it another type, or adds one without a
/// `#[serde(default)]`: the gate reads the whole report, also what it
/// doesn't use. A field added with a default needs no new version, and
/// keeps the gate running on that change, if that change doesn't gate it too.
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    pub detector: String,
    pub threshold: f32,
    pub rounds: usize,
    pub stages: Vec<Stage>,
    pub images: Vec<ImageRow>,
    pub apps: Vec<AppRow>,
    pub total: Score,
    pub sweep: Vec<SweepRow>,
    /// Targets and those found, per app and kind of control.
    #[serde(default)]
    pub categories: Vec<CategoryRow>,
    /// The hints vision adds in gaps, per app and the rule that made them.
    #[serde(default)]
    pub hint_rules: Vec<RuleRow>,
    /// The hints in blind windows labelled by hand, per app.
    #[serde(default)]
    pub blind: Vec<BlindRow>,
    /// Those windows' controls by the label's tag, and how many have a hint.
    #[serde(default)]
    pub blind_tags: Vec<TagRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BlindRow {
    pub exe: String,
    pub score: Blind,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TagRow {
    pub exe: String,
    pub tag: String,
    pub controls: usize,
    pub hinted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CategoryRow {
    pub exe: String,
    pub category: String,
    pub targets: usize,
    pub found: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleRow {
    pub exe: String,
    pub rule: String,
    pub hints: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    pub name: String,
    /// "tile" or "image".
    pub per: String,
    pub p50_us: f64,
    pub p95_us: f64,
    pub n: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImageRow {
    pub dataset: String,
    pub file: String,
    pub width: usize,
    pub height: usize,
    pub scale: f64,
    pub tiles: usize,
    /// Share of the image that is a gap under the run's rule.
    pub gap_share: f64,
    pub score: Score,
    /// Elements the whole image searched at once has, and how many of them
    /// the tiles joined at their seams don't.
    pub whole: usize,
    pub lost_at_seams: usize,
    /// Downscale, hash and search of all its tiles on one core, p50 over
    /// the rounds.
    #[serde(default)]
    pub monitor_p50_us: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppRow {
    pub exe: String,
    pub windows: usize,
    pub score: Score,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SweepRow {
    pub threshold: f32,
    pub score: Score,
}

/// Nearest-rank percentile, `q` in 0–1.
pub fn percentile(values: &[f64], q: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len());
    v[rank - 1]
}

pub fn stages(t: &Times) -> Vec<Stage> {
    let s = |name: &str, per: &str, v: &[f64]| Stage {
        name: name.into(),
        per: per.into(),
        p50_us: percentile(v, 0.5),
        p95_us: percentile(v, 0.95),
        n: v.len(),
    };
    vec![
        s("downscale", "tile", &t.downscale),
        s("hash", "tile", &t.hash),
        s("search", "tile", &t.search),
        s("seams", "image", &t.seams),
        s("merge", "image", &t.merge),
        s("all tiles of a monitor", "image", &t.monitor),
    ]
}

fn time(us: f64) -> String {
    if us >= 1000.0 {
        format!("{:.1} ms", us / 1000.0)
    } else {
        format!("{us:.0} µs")
    }
}

fn pct(n: usize, of: usize) -> String {
    if of == 0 {
        "–".into()
    } else {
        format!("{:.0}%", 100.0 * n as f64 / of as f64)
    }
}

impl Report {
    pub fn markdown(&self) -> String {
        let mut o = String::new();
        self.write_stages(&mut o);
        self.write_images(&mut o);
        self.write_apps(&mut o);
        self.write_kinds(&mut o);
        self.write_rules(&mut o);
        self.write_blind(&mut o);
        self.write_sweep(&mut o);
        o
    }

    fn write_stages(&self, o: &mut String) {
        let _ = writeln!(
            o,
            "### Stages, {} round(s), detector `{}`\n\n| Stage | Per | p50 | p95 | n |\n| --- | --- | --- | --- | --- |",
            self.rounds, self.detector
        );
        for s in &self.stages {
            let _ = writeln!(
                o,
                "| {} | {} | {} | {} | {} |",
                s.name,
                s.per,
                time(s.p50_us),
                time(s.p95_us),
                s.n
            );
        }
    }

    fn write_images(&self, o: &mut String) {
        let _ = writeln!(
            o,
            "\n### Per image, threshold {:.2}\n\n| Image | Size | Scale | Tiles | All tiles, one core | Gap | Targets | Found | Recall | Detections | Extras | Hints in gaps | Their extras | Hints on targets | Lost at seams |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
            self.threshold
        );
        for r in &self.images {
            let s = &r.score;
            let _ = writeln!(
                o,
                "| {}/{} | {}×{} | {:.2} | {} | {} | {:.0}% | {} | {} | {} | {} | {} | {} | {} | {} | {} of {} |",
                r.dataset,
                r.file,
                r.width,
                r.height,
                r.scale,
                r.tiles,
                time(r.monitor_p50_us),
                100.0 * r.gap_share,
                s.targets,
                s.found,
                pct(s.found, s.targets),
                s.detections,
                s.extras,
                s.hints,
                s.hint_extras,
                s.hint_found,
                r.lost_at_seams,
                r.whole
            );
        }
    }

    fn write_apps(&self, o: &mut String) {
        let _ = writeln!(
            o,
            "\n### Per app\n\n| App | Windows | Targets | Found | Recall | Detections | Extras | Hints in gaps | Their extras |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |"
        );
        for a in &self.apps {
            let s = &a.score;
            let _ = writeln!(
                o,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                a.exe,
                a.windows,
                s.targets,
                s.found,
                pct(s.found, s.targets),
                s.detections,
                s.extras,
                s.hints,
                s.hint_extras
            );
        }
        let t = &self.total;
        let _ = writeln!(
            o,
            "| all | | {} | {} | {} | {} | {} | {} | {} |",
            t.targets,
            t.found,
            pct(t.found, t.targets),
            t.detections,
            t.extras,
            t.hints,
            t.hint_extras
        );
    }

    /// Targets by kind, over all apps.
    fn write_kinds(&self, o: &mut String) {
        let mut cats: std::collections::BTreeMap<&str, (usize, usize)> = Default::default();
        for c in &self.categories {
            let e = cats.entry(&c.category).or_default();
            e.0 += c.targets;
            e.1 += c.found;
        }
        let _ = writeln!(
            o,
            "\n### Targets by kind, all apps\n\n| Kind | Targets | Found | Recall |\n| --- | --- | --- | --- |"
        );
        let mut cats: Vec<_> = cats.into_iter().collect();
        cats.sort_by_key(|c| std::cmp::Reverse(c.1.0));
        for (name, (t, f)) in cats {
            let _ = writeln!(o, "| {name} | {t} | {f} | {} |", pct(f, t));
        }
    }

    /// Hints in gaps by the rule that made them, if any did.
    fn write_rules(&self, o: &mut String) {
        if self.hint_rules.is_empty() {
            return;
        }
        let _ = writeln!(
            o,
            "\n### Hints in gaps by rule\n\n| App | Rule | Hints |\n| --- | --- | --- |"
        );
        for r in &self.hint_rules {
            let _ = writeln!(o, "| {} | {} | {} |", r.exe, r.rule, r.hints);
        }
    }

    /// The hints in blind windows labelled by hand, if there are labels.
    fn write_blind(&self, o: &mut String) {
        if self.blind.is_empty() {
            return;
        }
        let _ = writeln!(
            o,
            "\n### Blind windows labelled by hand\n\n| App | Controls | In a gap | With a hint | Second hints | Hints on nothing | Can't tell |\n| --- | --- | --- | --- | --- | --- | --- |"
        );
        let row = |o: &mut String, name: &str, b: &Blind| {
            let _ = writeln!(
                o,
                "| {name} | {} | {} | {} ({}) | {} | {} | {} |",
                b.controls,
                b.in_gap,
                b.right,
                pct(b.right, b.in_gap),
                b.second,
                b.nothing,
                b.unclear
            );
        };
        let mut all = Blind::default();
        for b in &self.blind {
            all.add(&b.score);
            row(o, &b.exe, &b.score);
        }
        row(o, "all", &all);
        let _ = writeln!(
            o,
            "\n| App | Kind | Controls | With a hint |\n| --- | --- | --- | --- |"
        );
        for t in &self.blind_tags {
            let _ = writeln!(
                o,
                "| {} | {} | {} | {} |",
                t.exe, t.tag, t.controls, t.hinted
            );
        }
    }

    /// The score by threshold, over all images.
    fn write_sweep(&self, o: &mut String) {
        let _ = writeln!(
            o,
            "\n### By threshold, all images\n\n| Threshold | Recall | Detections | Extras | Hints in gaps | Their extras |\n| --- | --- | --- | --- | --- | --- |"
        );
        for w in &self.sweep {
            let s = &w.score;
            let _ = writeln!(
                o,
                "| {:.2} | {} ({} of {}) | {} | {} | {} | {} |",
                w.threshold,
                pct(s.found, s.targets),
                s.found,
                s.targets,
                s.detections,
                s.extras,
                s.hints,
                s.hint_extras
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_are_nearest_rank() {
        let v: Vec<f64> = (1..=20).map(f64::from).collect();
        assert_eq!(percentile(&v, 0.5), 10.0);
        assert_eq!(percentile(&v, 0.95), 19.0);
        assert_eq!(percentile(&[3.0], 0.95), 3.0);
        assert_eq!(percentile(&[], 0.5), 0.0);
    }
}
