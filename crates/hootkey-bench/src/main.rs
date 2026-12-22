// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey-bench`: see the crate's documentation and `USAGE`.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use hootkey_bench::boxes::Boxes;
use hootkey_bench::labels::Labels;
use hootkey_bench::rules::{CHOSEN, Rule};
use hootkey_bench::{fixtures, gate, run};

const USAGE: &str = "usage:
  hootkey-bench run [--fixtures DIR] [--corpus DIR]... [--rounds N] [--threshold X] [--tile PX] [--overlap PX]
                    [--json] [--draw DIR] [--rule KEY] [--boxes FILE] [--max-extras N] [--labels FILE]
      With neither --fixtures nor --corpus, runs the committed fixtures.
      --rule makes the gaps with another known rule, to compare: a-leaf, b-any, c-text or
      d-named, Hootkey's.
      --boxes scores the boxes in FILE in the detector's place, and --max-extras sets the threshold
      to the lowest with at most N extras. --labels adds the hints in blind windows labelled by hand.
  hootkey-bench gate --base BIN [--head BIN] [--fixtures DIR] [--turns N] [--tolerance X]
      Each turn runs both benches, and they take turns to go first, so an odd N is rounded up.
  hootkey-bench collect [--label NAME] [--delay-s N] [--timeout-ms N] [--walks N] [--corpus DIR]
                        [--wake BUNDLE_ID]...
      Windows and the Mac. Saves screenshots of every monitor into the git-ignored corpus.
      On the Mac it runs as hootkey-bench.app, for Accessibility and Screen Recording, and
      --wake switches on that app's tree as well as Hootkey's default apps' (D-030).
  hootkey-bench fixtures RAW_DIR OUT_DIR
  hootkey-bench capture check
  hootkey-bench capture frames [--scene as-is|still|scroll] [--image PNG] [--seconds N]
  hootkey-bench capture reads [--scene as-is|still|scroll] [--image PNG] [--n N]
  hootkey-bench capture opens [--scene as-is|still|scroll] [--image PNG] [--n N]
  hootkey-bench capture pages --renders DIR --out DIR
      The Mac. Hootkey's own capture on the real screen, as hootkey-bench.app, for Screen
      Recording. scripts/capture-run.sh runs the parts.";

fn main() -> ExitCode {
    match cli() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// `--name value` pairs, and `--json` alone.
struct Args(std::vec::IntoIter<String>);

impl Args {
    fn next_pair(&mut self) -> Result<Option<(String, String)>, String> {
        let Some(name) = self.0.next() else {
            return Ok(None);
        };
        if name == "--json" {
            return Ok(Some((name, String::new())));
        }
        let value = self
            .0
            .next()
            .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))?;
        Ok(Some((name, value)))
    }
}

fn num<T: std::str::FromStr>(name: &str, v: &str) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    v.parse().map_err(|e| format!("{name}: {e}"))
}

fn cli() -> Result<ExitCode, String> {
    let mut all: Vec<String> = std::env::args().skip(1).collect();
    if all.is_empty() {
        return Err(USAGE.into());
    }
    let cmd = all.remove(0);
    match cmd.as_str() {
        "run" => run_cmd(Args(all.into_iter())),
        "gate" => gate_cmd(Args(all.into_iter())),
        "collect" => collect_cmd(Args(all.into_iter())),
        "capture" => capture_cmd(all),
        "fixtures" => match all.as_slice() {
            [raw, out] => {
                let n = fixtures::assemble(raw.as_ref(), out.as_ref())?;
                eprintln!("{n} fixture images in {out}");
                Ok(ExitCode::SUCCESS)
            }
            _ => Err(USAGE.into()),
        },
        _ => Err(USAGE.into()),
    }
}

fn run_cmd(mut args: Args) -> Result<ExitCode, String> {
    let mut opts = run::Options {
        datasets: Vec::new(),
        rounds: 3,
        config: Default::default(),
        draw: None,
        rule: CHOSEN.key(),
        boxes: None,
        labels: None,
        max_extras: None,
    };
    let mut json = false;
    while let Some((name, v)) = args.next_pair()? {
        match name.as_str() {
            "--fixtures" | "--corpus" => opts.datasets.push(PathBuf::from(v)),
            "--rounds" => opts.rounds = num(&name, &v)?,
            "--threshold" => opts.config.rules.min_confidence = num(&name, &v)?,
            "--tile" => opts.config.tile = num(&name, &v)?,
            "--overlap" => opts.config.overlap = num(&name, &v)?,
            "--boxes" => opts.boxes = Some(Boxes::load(v.as_ref())?),
            "--labels" => opts.labels = Some(Labels::load(v.as_ref())?),
            "--max-extras" => opts.max_extras = Some(num(&name, &v)?),
            "--draw" => opts.draw = Some(PathBuf::from(v)),
            "--rule" => {
                opts.rule = Rule::from_key(&v)
                    .ok_or_else(|| format!("--rule: no rule {v}\n{USAGE}"))?
                    .key();
            }
            "--json" => json = true,
            _ => return Err(format!("bad option {name}\n{USAGE}")),
        }
    }
    if opts.datasets.is_empty() {
        let fixtures = run::fixtures_dir();
        opts.datasets.push(fixtures.join(fixtures::MAC));
        opts.datasets.insert(0, fixtures);
    }
    let report = run::run(&opts)?;
    if json {
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!("{}", report.markdown());
    }
    Ok(ExitCode::SUCCESS)
}

fn gate_cmd(mut args: Args) -> Result<ExitCode, String> {
    let mut base = None;
    let mut head = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut fixtures = run::fixtures_dir();
    let (mut turns, mut tolerance) = (6, 0.2);
    while let Some((name, v)) = args.next_pair()? {
        match name.as_str() {
            "--base" => base = Some(PathBuf::from(v)),
            "--head" => head = PathBuf::from(v),
            "--fixtures" => fixtures = PathBuf::from(v),
            "--turns" => turns = num(&name, &v)?,
            "--tolerance" => tolerance = num(&name, &v)?,
            _ => return Err(format!("bad option {name}\n{USAGE}")),
        }
    }
    let base = base.ok_or_else(|| format!("gate needs --base\n{USAGE}"))?;
    let out = gate::gate(&gate::Options {
        base,
        head,
        fixtures,
        turns,
        tolerance,
    });
    println!("{}", out.summary);
    Ok(if out.pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(not(target_os = "macos"))]
fn capture_cmd(_args: Vec<String>) -> Result<ExitCode, String> {
    Err("capture needs the Mac; run and gate work anywhere".into())
}

#[cfg(target_os = "macos")]
fn capture_cmd(mut args: Vec<String>) -> Result<ExitCode, String> {
    use hootkey_bench::capture::mac::{Part, Scene, run};

    if args.is_empty() {
        return Err(USAGE.into());
    }
    let part = args.remove(0);
    let (mut scene, mut image) = ("as-is".to_string(), None);
    let (mut seconds, mut n) = (60, 20);
    let (mut renders, mut out) = (None, None);
    let mut args = Args(args.into_iter());
    while let Some((name, v)) = args.next_pair()? {
        match name.as_str() {
            "--scene" => scene = v,
            "--image" => image = Some(PathBuf::from(v)),
            "--seconds" => seconds = num(&name, &v)?,
            "--n" => n = num(&name, &v)?,
            "--renders" => renders = Some(PathBuf::from(v)),
            "--out" => out = Some(PathBuf::from(v)),
            _ => return Err(format!("bad option {name}\n{USAGE}")),
        }
    }
    let image = || image.clone().ok_or(format!("--image is needed\n{USAGE}"));
    let scene = match scene.as_str() {
        "as-is" => Scene::AsIs,
        "still" => Scene::Still,
        "patch" => Scene::Patch,
        "scroll" => Scene::Scroll(image()?),
        "page" => Scene::Page(image()?),
        other => return Err(format!("no scene {other}\n{USAGE}")),
    };
    let part = match (part.as_str(), renders, out) {
        ("check", ..) => Part::Check,
        ("frames", ..) => Part::Frames { scene, seconds },
        ("reads", ..) => Part::Reads { scene, n },
        ("opens", ..) => Part::Opens { scene, n },
        ("pages", Some(renders), Some(out)) => Part::Pages { renders, out },
        ("show", ..) => Part::Show(scene),
        _ => return Err(USAGE.into()),
    };
    // Hootkey's capture says through its log what opens and ends.
    tracing_subscriber::fmt()
        .with_max_level(tracing_subscriber::filter::LevelFilter::DEBUG)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    run(part)?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn collect_cmd(_args: Args) -> Result<ExitCode, String> {
    Err("collect needs Windows or the Mac; run and gate work anywhere".into())
}

#[cfg(any(windows, target_os = "macos"))]
fn collect_cmd(mut args: Args) -> Result<ExitCode, String> {
    use hootkey_bench::collect;
    #[cfg(target_os = "macos")]
    use hootkey_bench::collect::mac as platform;
    #[cfg(windows)]
    use hootkey_bench::collect::win as platform;

    let mut opts = platform::Options {
        label: "run".into(),
        timeout_ms: 2000,
        walks: 2,
        #[cfg(target_os = "macos")]
        wake: hootkey_a11y::mac::inspect::wake_by_default(),
    };
    let mut corpus = PathBuf::from("corpus/local");
    let mut delay_s = 0u64;
    while let Some((name, v)) = args.next_pair()? {
        match name.as_str() {
            "--label" => opts.label = collect::clean(&v),
            "--timeout-ms" => opts.timeout_ms = num(&name, &v)?,
            "--walks" => opts.walks = num(&name, &v)?,
            "--delay-s" => delay_s = num(&name, &v)?,
            "--corpus" => corpus = PathBuf::from(v),
            #[cfg(target_os = "macos")]
            "--wake" => opts.wake.push(v),
            _ => return Err(format!("bad option {name}\n{USAGE}")),
        }
    }
    if delay_s > 0 {
        eprintln!("starting in {delay_s} s");
        std::thread::sleep(std::time::Duration::from_secs(delay_s));
    }
    let (ds, shots) = platform::take(&opts)?;
    collect::ensure_ignored(&corpus)?;
    let dir = corpus.join(format!("{}-{}", ds.info.unix_time, opts.label));
    collect::write(&dir, &ds, &shots)?;
    println!(
        "| Window | Class | Outcome | Elements | Clickable | Visible | Gap under D |\n| --- | --- | --- | --- | --- | --- | --- |"
    );
    for (z, w) in ds.windows.iter().enumerate() {
        let (all, clickable) = ds
            .annotations
            .iter()
            .filter(|a| a.window == z)
            .fold((0, 0), |(a, c), x| (a + 1, c + usize::from(x.clickable)));
        let known = w.known_px.get(CHOSEN.key()).copied().unwrap_or(0);
        let gap = if w.visible_px > 0 {
            100.0 * w.visible_px.saturating_sub(known) as f64 / w.visible_px as f64
        } else {
            0.0
        };
        println!(
            "| {} | {} | {} | {all} | {clickable} | {:.2} MP | {gap:.1}% |",
            w.exe,
            w.class,
            w.outcome,
            w.visible_px as f64 / 1e6
        );
    }
    eprintln!("corpus: {}", dir.display());
    Ok(ExitCode::SUCCESS)
}
