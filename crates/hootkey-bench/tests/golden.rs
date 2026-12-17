// SPDX-License-Identifier: GPL-3.0-or-later
//! Golden tests: the detections on every committed fixture, so a change in
//! what the detector finds shows in the diff. After a deliberate change, run
//! with `HOOTKEY_UPDATE_GOLDEN=1` to write the files again, and read the
//! diff before committing it.

use std::fs;
use std::path::Path;
use std::thread;

use hootkey_bench::pipeline::Config;
use hootkey_bench::run::{self, Loaded};

#[test]
fn detections_on_the_fixtures_match_the_golden_files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let golden = dir.join("golden");
    let fixtures = run::load(&dir).expect("fixtures load");
    let update = std::env::var_os("HOOTKEY_UPDATE_GOLDEN").is_some();
    if update {
        fs::create_dir_all(&golden).expect("golden folder");
    }
    // A thread for each fixture: one after another, they took longer than
    // any other test in the workspace.
    let differ: Vec<String> = thread::scope(|s| {
        let threads: Vec<_> = (0..fixtures.ds.images.len())
            .map(|k| {
                let (fixtures, golden) = (&fixtures, &golden);
                s.spawn(move || difference(fixtures, k, golden, update))
            })
            .collect();
        threads
            .into_iter()
            .filter_map(|t| t.join().expect("no panic").expect("fixture checked"))
            .collect()
    });
    assert!(
        differ.is_empty(),
        "detections changed (HOOTKEY_UPDATE_GOLDEN=1 writes them again):\n{}",
        differ.join("\n")
    );
}

/// Where fixture `k`'s detections first differ from its golden file, if they
/// do. With `update`, it writes the file instead.
fn difference(
    fixtures: &Loaded,
    k: usize,
    golden: &Path,
    update: bool,
) -> Result<Option<String>, String> {
    let name = &fixtures.ds.images[k].file_name;
    let got = run::golden(fixtures, k, &Config::default())?;
    let path = golden.join(name.replace(".png", ".txt"));
    if update {
        fs::write(&path, &got).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(None);
    }
    // Git may check text out with CRLF on Windows.
    let want = fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    if want == got {
        return Ok(None);
    }
    let line = want
        .lines()
        .zip(got.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| want.lines().count().min(got.lines().count()));
    Ok(Some(format!(
        "{name}: from line {}: want {:?}, got {:?}",
        line + 1,
        want.lines().nth(line),
        got.lines().nth(line)
    )))
}
