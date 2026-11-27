// SPDX-License-Identifier: GPL-3.0-or-later
//! Golden tests: the detections on every committed fixture, so a change in
//! what the detector finds shows in the diff. After a deliberate change, run
//! with `HOOTKEY_UPDATE_GOLDEN=1` to write the files again, and read the
//! diff before committing it.

use std::fs;
use std::path::Path;

use hootkey_bench::pipeline::Config;
use hootkey_bench::run;

#[test]
fn detections_on_the_fixtures_match_the_golden_files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let golden = dir.join("golden");
    let fixtures = run::load(&dir).expect("fixtures load");
    let update = std::env::var_os("HOOTKEY_UPDATE_GOLDEN").is_some();
    if update {
        fs::create_dir_all(&golden).expect("golden folder");
    }
    let mut differ = Vec::new();
    for (k, img) in fixtures.ds.images.iter().enumerate() {
        let got = run::golden(&fixtures, k, &Config::default()).expect("pipeline runs");
        let path = golden.join(img.file_name.replace(".png", ".txt"));
        if update {
            fs::write(&path, &got).expect("golden file written");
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
            differ.push(format!(
                "{}: from line {}: want {:?}, got {:?}",
                img.file_name,
                line + 1,
                want.lines().nth(line),
                got.lines().nth(line)
            ));
        }
    }
    assert!(
        differ.is_empty(),
        "detections changed (HOOTKEY_UPDATE_GOLDEN=1 writes them again):\n{}",
        differ.join("\n")
    );
}
