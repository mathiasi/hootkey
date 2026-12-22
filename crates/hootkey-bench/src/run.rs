// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey-bench run`: every image of one or more datasets through the
//! pipeline, timed over a number of rounds, then scored and reported.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use hootkey_core::merge::{MergeRules, VisionBox, keep_vision};
use hootkey_core::space::Logical;
use hootkey_vision::classic::confidence;
use hootkey_vision::{ClassicDetector, Detection, DetectionKind, Detector};

use crate::coco::{self, Dataset, Image};
use crate::image::{self, Bgra};
use crate::masks::Gaps;
use crate::pipeline::{self, Config, Times};
use crate::report::{self, AppRow, CategoryRow, ImageRow, Report, RuleRow, SweepRow};
use crate::rules::CHOSEN;
use crate::score::{self, Score};

/// A dataset's folder holds this file and the images it names.
pub const ANNOTATIONS: &str = "annotations.json";

/// The committed fixtures, from the repository's root.
pub const FIXTURES: &str = "crates/hootkey-bench/fixtures";

/// Thresholds the report shows recall and extras at.
pub const SWEEP: [f32; 8] = [0.2, 0.3, 0.4, 0.5, 0.55, 0.6, 0.7, 0.85];

#[derive(Clone, Debug)]
pub struct Options {
    pub datasets: Vec<PathBuf>,
    pub rounds: usize,
    pub config: Config,
    /// Pictures of the detections go here, one folder per dataset.
    pub draw: Option<PathBuf>,
    /// The known rule the gaps are made with, by key: Hootkey's unless
    /// another is asked for, to compare.
    pub rule: &'static str,
}

#[derive(Debug)]
pub struct Loaded {
    pub label: String,
    pub dir: PathBuf,
    pub ds: Dataset,
    pub images: Vec<Bgra>,
}

/// The fixtures' folder: from the repository's root, or from this crate's
/// own folder where it was built.
pub fn fixtures_dir() -> PathBuf {
    let here = PathBuf::from(FIXTURES);
    if here.join(ANNOTATIONS).exists() {
        return here;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// `path` itself if it holds annotations, else each folder in it that does,
/// sorted: a corpus root holds one folder per collected run.
pub fn find(path: &Path) -> Result<Vec<PathBuf>, String> {
    if path.join(ANNOTATIONS).exists() {
        return Ok(vec![path.to_path_buf()]);
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join(ANNOTATIONS).exists())
        .collect();
    out.sort();
    if out.is_empty() {
        return Err(format!(
            "{}: no {ANNOTATIONS} in it or in its folders",
            path.display()
        ));
    }
    Ok(out)
}

pub fn load(dir: &Path) -> Result<Loaded, String> {
    let ds = coco::load(&dir.join(ANNOTATIONS))?;
    let images = ds
        .images
        .iter()
        .map(|i| {
            let img = image::load(&dir.join(&i.file_name))?;
            if (img.w, img.h) != (i.width as usize, i.height as usize) {
                return Err(format!(
                    "{}: {}×{}, the annotations say {}×{}",
                    i.file_name, img.w, img.h, i.width, i.height
                ));
            }
            Ok(img)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let label = dir
        .file_name()
        .map_or_else(|| "dataset".into(), |n| n.to_string_lossy().into_owned());
    Ok(Loaded {
        label,
        dir: dir.to_path_buf(),
        ds,
        images,
    })
}

/// One image's results from the first round.
#[derive(Debug)]
pub struct ImageResult {
    pub detections: Vec<Detection<Logical>>,
    /// Element detections in physical pixels, all of them.
    pub boxes: Vec<VisionBox>,
    /// Indices into `boxes` of the hints the merge keeps.
    pub kept: Vec<usize>,
    pub gaps: Gaps,
    pub tiles: usize,
    pub whole: usize,
    pub lost_at_seams: usize,
}

/// Elements of the whole image searched at once that the tiles, joined at
/// their seams, have nothing for at an IoU of a half: how many there are,
/// and how many of them are lost.
fn seam_loss(
    whole: &[Detection<Logical>],
    tiled: &[Detection<Logical>],
    threshold: f32,
) -> (usize, usize) {
    let elements =
        |d: &&Detection<Logical>| d.kind == DetectionKind::Element && d.confidence >= threshold;
    let tiled: Vec<&Detection<Logical>> = tiled.iter().filter(elements).collect();
    let whole: Vec<&Detection<Logical>> = whole.iter().filter(elements).collect();
    let lost = whole
        .iter()
        .filter(|w| !tiled.iter().any(|t| t.bounds.iou(&w.bounds) >= 0.5))
        .count();
    (whole.len(), lost)
}

/// What the rounds gave.
struct Measured {
    /// Every image of every round.
    times: Times,
    /// Per dataset and image, the first round's results.
    results: Vec<Vec<ImageResult>>,
    /// Per dataset and image, its whole monitor's time in each round.
    monitor: Vec<Vec<Vec<f64>>>,
}

/// Every image through the pipeline in each round, at least one.
fn measure(
    det: &mut ClassicDetector,
    loaded: &[Loaded],
    opts: &Options,
) -> Result<Measured, String> {
    let cfg = &opts.config;
    let mut times = Times::default();
    let mut results: Vec<Vec<ImageResult>> = Vec::new();
    let mut monitor: Vec<Vec<Vec<f64>>> = loaded
        .iter()
        .map(|l| vec![Vec::new(); l.ds.images.len()])
        .collect();
    for round in 0..opts.rounds.max(1) {
        for (li, l) in loaded.iter().enumerate() {
            if round == 0 {
                results.push(Vec::new());
            }
            for (k, (img, px)) in l.ds.images.iter().zip(&l.images).enumerate() {
                let scale = img.scale();
                let mut t = Times::default();
                let (dets, tiles) = pipeline::detect(det, px, scale, cfg, &mut t)?;
                monitor[li][k].extend(&t.monitor);
                let boxes = pipeline::boxes(&dets, scale);
                if round == 0 {
                    let gaps = Gaps::new(&l.ds, img, opts.rule);
                    let kept =
                        pipeline::merge(&boxes, &gaps, &gaps.known_rects, &cfg.rules, &mut t);
                    let whole_dets = pipeline::detect_whole(det, px, scale)?;
                    let (whole, lost_at_seams) =
                        seam_loss(&whole_dets, &dets, cfg.rules.min_confidence);
                    results[li].push(ImageResult {
                        detections: dets,
                        boxes,
                        kept,
                        gaps,
                        tiles,
                        whole,
                        lost_at_seams,
                    });
                } else {
                    let r = &results[li][k];
                    pipeline::merge(&boxes, &r.gaps, &r.gaps.known_rects, &cfg.rules, &mut t);
                }
                times.extend(&t);
            }
        }
    }
    Ok(Measured {
        times,
        results,
        monitor,
    })
}

/// What the images add up to.
#[derive(Default)]
struct Tally {
    total: Score,
    /// Per executable, its windows, by dataset and place there, and their
    /// score.
    apps: BTreeMap<String, (BTreeSet<(usize, usize)>, Score)>,
    /// Per executable and kind of control, the targets and those found.
    categories: BTreeMap<(String, String), (usize, usize)>,
    /// Per executable and rule, the hints it made.
    hint_rules: BTreeMap<(String, &'static str), usize>,
}

impl Tally {
    /// Adds an image of dataset `li`, and gives its own score.
    fn add(
        &mut self,
        li: usize,
        ds: &Dataset,
        img: &Image,
        r: &ImageResult,
        threshold: f32,
    ) -> Score {
        let exe = |w: usize| {
            ds.windows
                .get(w)
                .map_or("?", |w| w.exe.as_str())
                .to_string()
        };
        for (i, found) in score::targets_found(ds, img, &r.gaps.owner, &r.boxes, threshold) {
            let a = &ds.annotations[i];
            let name = ds
                .categories
                .iter()
                .find(|c| c.id == a.category_id)
                .map_or_else(|| "?".to_string(), |c| c.name.clone());
            let e = self.categories.entry((exe(a.window), name)).or_default();
            e.0 += 1;
            e.1 += usize::from(found);
        }
        for &h in &r.kept {
            let p = r.boxes[h].click_point;
            if let Some(w) = r.gaps.owner.get(p.x, p.y) {
                let rule = confidence::rule(r.boxes[h].confidence);
                *self.hint_rules.entry((exe(w), rule)).or_default() += 1;
            }
        }
        let words = r
            .detections
            .iter()
            .filter(|d| d.kind == DetectionKind::Word)
            .count();
        let (s, per) = score::image(ds, img, &r.gaps.owner, &r.boxes, &r.kept, words, threshold);
        for (w, ws) in per {
            let e = self.apps.entry(exe(w)).or_default();
            e.0.insert((li, w));
            e.1.add(&ws);
        }
        self.total.add(&s);
        s
    }

    /// The app with the most targets first.
    fn app_rows(&self) -> Vec<AppRow> {
        let mut apps: Vec<AppRow> = self
            .apps
            .iter()
            .map(|(exe, (windows, score))| AppRow {
                exe: exe.clone(),
                windows: windows.len(),
                score: *score,
            })
            .collect();
        apps.sort_by(|a, b| {
            b.score
                .targets
                .cmp(&a.score.targets)
                .then(a.exe.cmp(&b.exe))
        });
        apps
    }

    fn category_rows(&self) -> Vec<CategoryRow> {
        self.categories
            .iter()
            .map(|((exe, category), &(targets, found))| CategoryRow {
                exe: exe.clone(),
                category: category.clone(),
                targets,
                found,
            })
            .collect()
    }

    fn rule_rows(&self) -> Vec<RuleRow> {
        self.hint_rules
            .iter()
            .map(|((exe, rule), &hints)| RuleRow {
                exe: exe.clone(),
                rule: (*rule).into(),
                hints,
            })
            .collect()
    }
}

/// All images' score at each threshold of [`SWEEP`], with the merge's other
/// rules as in `rules`.
fn sweep(loaded: &[Loaded], results: &[Vec<ImageResult>], rules: &MergeRules) -> Vec<SweepRow> {
    SWEEP
        .iter()
        .map(|&th| {
            let mut s = Score::default();
            let rules = MergeRules {
                min_confidence: th,
                ..*rules
            };
            for (l, results) in loaded.iter().zip(results) {
                for (img, r) in l.ds.images.iter().zip(results) {
                    let kept = keep_vision(&r.boxes, &r.gaps, &r.gaps.known_rects, &rules);
                    s.add(&score::image(&l.ds, img, &r.gaps.owner, &r.boxes, &kept, 0, th).0);
                }
            }
            SweepRow {
                threshold: th,
                score: s,
            }
        })
        .collect()
}

/// A picture of image `k`'s detections and hints, and a JSON list of the
/// hints, in a folder of `dir` named after its dataset.
fn draw(dir: &Path, l: &Loaded, k: usize, r: &ImageResult, threshold: f32) -> Result<(), String> {
    let img = &l.ds.images[k];
    let out = dir.join(&l.label);
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    crate::draw::detections(
        &out.join(&img.file_name),
        &l.images[k],
        &l.ds,
        img,
        r,
        threshold,
    )?;
    crate::draw::hints(
        &out.join(img.file_name.replace(".png", "-hints.json")),
        &l.ds,
        r,
    )
}

pub fn run(opts: &Options) -> Result<Report, String> {
    let mut loaded = Vec::new();
    for d in &opts.datasets {
        for dir in find(d)? {
            loaded.push(load(&dir)?);
        }
    }
    let cfg = &opts.config;
    let threshold = cfg.rules.min_confidence;
    let mut det = ClassicDetector::new(cfg.params);
    let measured = measure(&mut det, &loaded, opts)?;

    let mut images = Vec::new();
    let mut tally = Tally::default();
    for (li, l) in loaded.iter().enumerate() {
        for (k, img) in l.ds.images.iter().enumerate() {
            let r = &measured.results[li][k];
            let score = tally.add(li, &l.ds, img, r, threshold);
            let px = (img.width as usize * img.height as usize).max(1);
            images.push(ImageRow {
                dataset: l.label.clone(),
                file: img.file_name.clone(),
                width: img.width as usize,
                height: img.height as usize,
                scale: img.scale(),
                tiles: r.tiles,
                gap_share: r.gaps.gap_px() as f64 / px as f64,
                score,
                whole: r.whole,
                lost_at_seams: r.lost_at_seams,
                monitor_p50_us: report::percentile(&measured.monitor[li][k], 0.5),
            });
            if let Some(dir) = &opts.draw {
                draw(dir, l, k, r, threshold)?;
            }
        }
    }
    Ok(Report {
        version: report::VERSION,
        detector: det.name().into(),
        threshold,
        rounds: opts.rounds.max(1),
        stages: report::stages(&measured.times),
        images,
        apps: tally.app_rows(),
        total: tally.total,
        sweep: sweep(&loaded, &measured.results, &cfg.rules),
        categories: tally.category_rows(),
        hint_rules: tally.rule_rows(),
    })
}

/// What the golden files hold for one image: every detection after seams,
/// in the monitor's logical pixels, one per line, and the image's score.
pub fn golden(l: &Loaded, k: usize, cfg: &Config) -> Result<String, String> {
    let img = &l.ds.images[k];
    let scale = img.scale();
    let mut det = ClassicDetector::new(cfg.params);
    let (dets, tiles) =
        pipeline::detect(&mut det, &l.images[k], scale, cfg, &mut Times::default())?;
    let boxes = pipeline::boxes(&dets, scale);
    let gaps = Gaps::new(&l.ds, img, CHOSEN.key());
    let kept = keep_vision(&boxes, &gaps, &gaps.known_rects, &cfg.rules);
    let words = dets
        .iter()
        .filter(|d| d.kind == DetectionKind::Word)
        .count();
    let (s, _) = score::image(
        &l.ds,
        img,
        &gaps.owner,
        &boxes,
        &kept,
        words,
        cfg.rules.min_confidence,
    );
    let mut o = String::new();
    let _ = writeln!(
        o,
        "# {} at {:.2}: {tiles} tiles; threshold {:.2}",
        img.file_name, scale, cfg.rules.min_confidence
    );
    let _ = writeln!(
        o,
        "# targets {} found {} detections {} extras {} words {} hints {} hint_extras {} hint_found {}",
        s.targets, s.found, s.detections, s.extras, s.words, s.hints, s.hint_extras, s.hint_found
    );
    let _ = writeln!(o, "# kind confidence x y w h, logical px");
    for d in &dets {
        let kind = match d.kind {
            DetectionKind::Element => 'E',
            DetectionKind::Word => 'W',
        };
        let b = d.bounds;
        let _ = writeln!(
            o,
            "{kind} {:.2} {} {} {} {}",
            d.confidence, b.x, b.y, b.w, b.h
        );
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use hootkey_core::{Point, Rect};

    use super::*;

    fn el(x: i32, w: u32, c: f32) -> Detection<Logical> {
        let bounds = Rect::at(x, 0, w, 10);
        Detection {
            bounds,
            click_point: Point::at(x, 5),
            confidence: c,
            kind: DetectionKind::Element,
        }
    }

    #[test]
    fn an_element_only_the_whole_image_has_is_lost_at_the_seams() {
        let whole = [el(0, 20, 0.8), el(100, 20, 0.8), el(200, 20, 0.2)];
        let tiled = [el(1, 20, 0.8)];
        assert_eq!(seam_loss(&whole, &tiled, 0.5), (2, 1));
    }
}
