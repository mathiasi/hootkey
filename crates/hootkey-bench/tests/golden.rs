// SPDX-License-Identifier: GPL-3.0-or-later
//! Golden tests: the detections on every committed fixture, the Mac's too,
//! so a change in what the detector finds shows in the diff. After a
//! deliberate change, run with `HOOTKEY_UPDATE_GOLDEN=1` to write the files
//! again, and read the diff before committing it.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;

use hootkey_bench::fixtures;
use hootkey_bench::pipeline::Config;
use hootkey_bench::run::{self, Loaded};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

#[test]
fn detections_on_the_fixtures_match_the_golden_files() {
    assert_eq!(differences(&fixtures_dir()), Ok(String::new()));
}

#[test]
fn detections_on_the_macs_fixtures_match_the_golden_files() {
    let mac = fixtures_dir().join(fixtures::MAC);
    assert_eq!(differences(&mac), Ok(String::new()));
}

/// Where the detections on `dir`'s images differ from its golden files, a
/// line per image, or nothing after writing them again.
fn differences(dir: &Path) -> Result<String, String> {
    let golden = dir.join("golden");
    let fixtures = run::load(dir)?;
    let update = std::env::var_os("HOOTKEY_UPDATE_GOLDEN").is_some();
    if update {
        fs::create_dir_all(&golden).map_err(|e| e.to_string())?;
    }
    // A thread for each fixture: one after another, they took longer than
    // any other test in the workspace.
    thread::scope(|s| {
        let threads: Vec<_> = (0..fixtures.ds.images.len())
            .map(|k| {
                let (fixtures, golden) = (&fixtures, &golden);
                s.spawn(move || difference(fixtures, k, golden, update))
            })
            .collect();
        threads
            .into_iter()
            .map(|t| {
                t.join()
                    .unwrap_or_else(|_| Err("a fixture's thread panicked".into()))
            })
            .collect()
    })
}

/// Where fixture `k`'s detections first differ from its golden file, as a
/// line, or nothing. With `update`, it writes the file again instead.
fn difference(fixtures: &Loaded, k: usize, golden: &Path, update: bool) -> Result<String, String> {
    let name = &fixtures.ds.images[k].file_name;
    let got = run::golden(fixtures, k, &Config::default())?;
    let path = golden.join(name.replace(".png", ".txt"));
    if update {
        fs::write(&path, &got).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(String::new());
    }
    // Git may check text out with CRLF on Windows.
    let want = fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    if want == got {
        return Ok(String::new());
    }
    let line = want
        .lines()
        .zip(got.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| want.lines().count().min(got.lines().count()));
    Ok(format!(
        "{name}: from line {}: want {:?}, got {:?} (HOOTKEY_UPDATE_GOLDEN=1 writes it again)\n",
        line + 1,
        want.lines().nth(line),
        got.lines().nth(line)
    ))
}
