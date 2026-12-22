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

use crate::boxes::Boxes;
use crate::coco::{self, Dataset, Image};
use crate::image::{self, Bgra};
use crate::labels::{Blind, Labels};
use crate::masks::Gaps;
use crate::pipeline::{self, Config, Times};
use crate::report::{
    self, AppRow, BlindRow, CategoryRow, ImageRow, Report, RuleRow, SweepRow, TagRow,
};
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
    /// Boxes to score in the detector's place. Nothing is searched or timed.
    pub boxes: Option<Boxes>,
    /// Hand labels for blind windows.
    pub labels: Option<Labels>,
    /// Sets the threshold: the lowest with at most this many extras over
    /// all images, so that two detectors are compared at the same number.
    pub max_extras: Option<usize>,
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
    /// What the whole image searched at once has.
    pub whole: Vec<Detection<Logical>>,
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

/// The lowest of the boxes' confidences with at most `most` extras over all
/// images. A box more is one extra more or none, so fewer boxes never have
/// more extras. Above all of them if even the best has too many.
fn threshold_for(
    loaded: &[Loaded],
    results: &[Vec<ImageResult>],
    most: usize,
) -> Result<f32, String> {
    let mut all: Vec<f32> = results
        .iter()
        .flatten()
        .flat_map(|r| r.boxes.iter().map(|b| b.confidence))
        .collect();
    all.sort_by(f32::total_cmp);
    all.dedup();
    let extras = |th: f32| -> usize {
        loaded
            .iter()
            .zip(results)
            .flat_map(|(l, rs)| l.ds.images.iter().zip(rs).map(move |(i, r)| (l, i, r)))
            .map(|(l, i, r)| {
                score::image(&l.ds, i, &r.gaps.owner, &r.boxes, &[], 0, th)
                    .0
                    .extras
            })
            .sum()
    };
    let at = all.partition_point(|&th| extras(th) > most);
    match all.get(at) {
        Some(&th) => Ok(th),
        None => all
            .last()
            .map(|t| t.next_up())
            .ok_or_else(|| "--max-extras: no boxes to set a threshold by".into()),
    }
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
                    let whole = pipeline::detect_whole(det, px, scale)?;
                    results[li].push(ImageResult {
                        detections: dets,
                        boxes,
                        kept,
                        gaps,
                        tiles,
                        whole,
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

/// The images with the boxes of `given` in the detector's place: the merge is
/// all that is timed, once.
fn take(given: &Boxes, loaded: &[Loaded], opts: &Options) -> Result<Measured, String> {
    let mut times = Times::default();
    let mut results = Vec::new();
    for l in loaded {
        let mut of = Vec::new();
        for img in &l.ds.images {
            let mut t = Times::default();
            let boxes = given.of(&l.label, &img.file_name)?;
            let gaps = Gaps::new(&l.ds, img, opts.rule);
            let rules = &opts.config.rules;
            let kept = pipeline::merge(&boxes, &gaps, &gaps.known_rects, rules, &mut t);
            of.push(ImageResult {
                detections: Vec::new(),
                boxes,
                kept,
                gaps,
                tiles: 0,
                whole: Vec::new(),
            });
            times.extend(&t);
        }
        results.push(of);
    }
    Ok(Measured {
        times,
        results,
        monitor: loaded
            .iter()
            .map(|l| vec![Vec::new(); l.ds.images.len()])
            .collect(),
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
    /// Per executable, the hints in its windows labelled by hand.
    blind: BTreeMap<String, Blind>,
    /// Per executable and the label's tag, the controls and those with a hint.
    tags: BTreeMap<(String, String), (usize, usize)>,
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

    /// Adds the hints on an image of `l` that has windows labelled by hand.
    fn add_labelled(&mut self, labels: &Labels, l: &Loaded, img: &Image, r: &ImageResult) {
        let exe = |w: usize| {
            l.ds.windows
                .get(w)
                .map_or("?", |w| w.exe.as_str())
                .to_string()
        };
        let (per, by_tag) = labels.score(&l.label, img.id, &r.gaps, &r.boxes, &r.kept);
        for (w, b) in per {
            self.blind.entry(exe(w)).or_default().add(&b);
        }
        for ((w, tag), (controls, hinted)) in by_tag {
            let e = self.tags.entry((exe(w), tag)).or_default();
            e.0 += controls;
            e.1 += hinted;
        }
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

    fn blind_rows(&self) -> Vec<BlindRow> {
        self.blind
            .iter()
            .map(|(exe, &score)| BlindRow {
                exe: exe.clone(),
                score,
            })
            .collect()
    }

    fn tag_rows(&self) -> Vec<TagRow> {
        self.tags
            .iter()
            .map(|((exe, tag), &(controls, hinted))| TagRow {
                exe: exe.clone(),
                tag: tag.clone(),
                controls,
                hinted,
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
/// hints, in a folder of `dir` named after its dataset. `classical` if the
/// classical detector found them.
fn draw(
    dir: &Path,
    l: &Loaded,
    k: usize,
    r: &ImageResult,
    threshold: f32,
    classical: bool,
) -> Result<(), String> {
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
        classical,
    )
}

pub fn run(opts: &Options) -> Result<Report, String> {
    let mut loaded = Vec::new();
    for d in &opts.datasets {
        for dir in find(d)? {
            loaded.push(load(&dir)?);
        }
    }
    if let Some(labels) = &opts.labels {
        labels.check(&loaded)?;
    }
    let mut rules = opts.config.rules;
    let mut det = ClassicDetector::new(opts.config.params);
    let mut measured = match &opts.boxes {
        Some(given) => take(given, &loaded, opts)?,
        None => measure(&mut det, &loaded, opts)?,
    };
    if let Some(most) = opts.max_extras {
        rules.min_confidence = threshold_for(&loaded, &measured.results, most)?;
        for r in measured.results.iter_mut().flatten() {
            r.kept = keep_vision(&r.boxes, &r.gaps, &r.gaps.known_rects, &rules);
        }
    }
    let threshold = rules.min_confidence;
    let classical = opts.boxes.is_none();

    let mut images = Vec::new();
    let mut tally = Tally::default();
    for (li, l) in loaded.iter().enumerate() {
        for (k, img) in l.ds.images.iter().enumerate() {
            let r = &measured.results[li][k];
            let score = tally.add(li, &l.ds, img, r, threshold);
            if let Some(labels) = &opts.labels {
                tally.add_labelled(labels, l, img, r);
            }
            let (whole, lost_at_seams) = seam_loss(&r.whole, &r.detections, threshold);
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
                whole,
                lost_at_seams,
                monitor_p50_us: report::percentile(&measured.monitor[li][k], 0.5),
            });
            if let Some(dir) = &opts.draw {
                draw(dir, l, k, r, threshold, classical)?;
            }
        }
    }
    Ok(Report {
        version: report::VERSION,
        detector: opts
            .boxes
            .as_ref()
            .map_or_else(|| det.name().into(), |b| b.name.clone()),
        threshold,
        rounds: if classical { opts.rounds.max(1) } else { 1 },
        stages: report::stages(&measured.times),
        images,
        apps: tally.app_rows(),
        total: tally.total,
        sweep: sweep(&loaded, &measured.results, &rules),
        categories: tally.category_rows(),
        // The rule is read from the classical detector's own confidences.
        hint_rules: if classical {
            tally.rule_rows()
        } else {
            Vec::new()
        },
        blind: tally.blind_rows(),
        blind_tags: tally.tag_rows(),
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
    use crate::labels::Label;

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

    /// One image, `400 × 100`, of a window with one button at 10–50.
    fn one_button(boxes: Vec<VisionBox>) -> (Loaded, ImageResult) {
        let ds = Dataset {
            images: vec![coco::Image {
                id: 1,
                width: 400,
                height: 100,
                monitor_rect: [0, 0, 400, 100],
                dpi: 96,
                ..Default::default()
            }],
            annotations: vec![coco::Annotation {
                image_id: 1,
                bbox: [10, 10, 40, 20],
                area: 800,
                clickable: true,
                shown: 1.0,
                ..Default::default()
            }],
            windows: vec![coco::Window {
                rect: [0, 0, 400, 100],
                ..Default::default()
            }],
            ..Default::default()
        };
        let gaps = Gaps::new(&ds, &ds.images[0], CHOSEN.key());
        let l = Loaded {
            label: "run".into(),
            dir: PathBuf::new(),
            ds,
            images: Vec::new(),
        };
        let r = ImageResult {
            detections: Vec::new(),
            boxes,
            kept: Vec::new(),
            gaps,
            tiles: 0,
            whole: Vec::new(),
        };
        (l, r)
    }

    #[test]
    fn the_threshold_is_the_lowest_with_no_more_extras_than_asked() {
        let at = |x: i32, confidence: f32| VisionBox {
            bounds: Rect::new(x - 2, 18, 4, 4),
            click_point: Point::new(x, 20),
            confidence,
        };
        // On nothing, on the button, on nothing, on nothing.
        let (l, r) = one_button(vec![at(300, 0.9), at(20, 0.6), at(200, 0.5), at(100, 0.2)]);
        let (l, r) = ([l], [vec![r]]);
        assert_eq!(threshold_for(&l, &r, 1), Ok(0.6));
        assert_eq!(threshold_for(&l, &r, 2), Ok(0.5));
        assert_eq!(threshold_for(&l, &r, 9), Ok(0.2));
        // Even the best is an extra, so nothing is left.
        assert!(threshold_for(&l, &r, 0).unwrap() > 0.9);
    }

    #[test]
    fn a_threshold_set_by_extras_also_decides_what_is_lost_at_the_seams() {
        let from = fixtures_dir();
        let mut ds = coco::load(&from.join(ANNOTATIONS)).unwrap();
        ds.images.truncate(1);
        let file = ds.images[0].file_name.clone();
        let dir = std::env::temp_dir().join(format!("hootkey-seams-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(from.join(&file), dir.join(&file)).unwrap();
        std::fs::write(dir.join(ANNOTATIONS), serde_json::to_string(&ds).unwrap()).unwrap();
        let mut opts = Options {
            datasets: vec![dir.clone()],
            rounds: 1,
            config: Config::default(),
            draw: None,
            rule: CHOSEN.key(),
            boxes: None,
            labels: None,
            max_extras: None,
        };
        let usual = run(&opts);
        opts.max_extras = Some(0);
        let set = run(&opts);
        opts.max_extras = None;
        opts.config.rules.min_confidence = set.as_ref().map_or(0.0, |r| r.threshold);
        let same = run(&opts);
        std::fs::remove_dir_all(&dir).unwrap();
        let seams = |r: Result<Report, String>| {
            let i = &r.unwrap().images[0];
            (i.whole, i.lost_at_seams)
        };
        let set = seams(set);
        assert_eq!(set, seams(same));
        assert_ne!(set, seams(usual));
    }

    #[test]
    fn a_threshold_set_by_extras_also_decides_the_hints_in_blind_windows() {
        let (l, _) = one_button(Vec::new());
        let mut ds = l.ds;
        ds.images[0].file_name = "m0.png".into();
        let dir = std::env::temp_dir().join(format!("hootkey-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        image::save_rgb(&dir.join("m0.png"), 400, 100, &[0; 400 * 100 * 3]).unwrap();
        std::fs::write(dir.join(ANNOTATIONS), serde_json::to_string(&ds).unwrap()).unwrap();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let label = Label {
            run: name.clone(),
            image_id: 1,
            bbox: [90, 10, 40, 20],
            sure: true,
            ..Default::default()
        };
        // On the labelled control, which accessibility doesn't know, and on
        // nothing. Both are extras, and both are over the usual threshold.
        let list = vec![
            [100.0, 15.0, 20.0, 10.0, 0.9],
            [200.0, 15.0, 20.0, 10.0, 0.7],
        ];
        let mut opts = Options {
            datasets: vec![dir.clone()],
            rounds: 1,
            config: Config::default(),
            draw: None,
            rule: CHOSEN.key(),
            boxes: Some(Boxes {
                name: "net".into(),
                images: BTreeMap::from([(format!("{name}/m0.png"), list)]),
            }),
            labels: Some(Labels {
                labels: vec![label.clone()],
            }),
            max_extras: None,
        };
        let all = run(&opts);
        opts.max_extras = Some(1);
        let one = run(&opts);
        opts.labels = Some(Labels {
            labels: vec![Label {
                run: "misspelt".into(),
                ..label
            }],
        });
        let misspelt = run(&opts);
        std::fs::remove_dir_all(&dir).unwrap();
        let (all, one) = (all.unwrap(), one.unwrap());
        let hints = |r: &Report| (r.blind[0].score.right, r.blind[0].score.nothing);
        assert_eq!(hints(&all), (1, 1));
        assert_eq!((one.threshold, hints(&one)), (0.9, (1, 0)));
        assert_eq!((one.detector.as_str(), one.hint_rules.len()), ("net", 0));
        assert!(misspelt.unwrap_err().contains("misspelt"));
    }
}
