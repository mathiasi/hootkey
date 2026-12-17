// SPDX-License-Identifier: GPL-3.0-or-later
//! Golden tests: the detections on every committed fixture, the Mac's too,
//! so a change in what the detector finds shows in the diff. After a
//! deliberate change, run with `HOOTKEY_UPDATE_GOLDEN=1` to write the files
//! again, and read the diff before committing it.

use std::fs;
use std::path::{Path, PathBuf};

use hootkey_bench::pipeline::Config;
use hootkey_bench::{fixtures, run};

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
    let mut differ = String::new();
    for (k, img) in fixtures.ds.images.iter().enumerate() {
        let got = run::golden(&fixtures, k, &Config::default())?;
        let path = golden.join(img.file_name.replace(".png", ".txt"));
        if update {
            fs::write(&path, &got).map_err(|e| e.to_string())?;
            continue;
        }
        // Git may check text out with CRLF on Windows.
        let want = fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if want != got {
            let line = want
                .lines()
                .zip(got.lines())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| want.lines().count().min(got.lines().count()));
            differ += &format!(
                "{}: from line {}: want {:?}, got {:?} (HOOTKEY_UPDATE_GOLDEN=1 writes it again)\n",
                img.file_name,
                line + 1,
                want.lines().nth(line),
                got.lines().nth(line)
            );
        }
    }
    Ok(differ)
}
