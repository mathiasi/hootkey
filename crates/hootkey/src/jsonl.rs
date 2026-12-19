// SPDX-License-Identifier: GPL-3.0-or-later
//! The log folder's `.jsonl` files, `invokes.jsonl` and `exits.jsonl`: whole
//! lines added at the end, and a limit on how much is kept.
//!
//! A line that would take `invokes.jsonl` past [`MAX_BYTES`] renames it to
//! `invokes.1.jsonl` first, replacing the one before, and starts a new file.
//! So what is kept is at most those two files, however old the lines are.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

/// The most a file holds, 5 MB: about 7,000 invokes on Windows.
pub const MAX_BYTES: u64 = 5_000_000;

/// The file that `path` is renamed to: `invokes.1.jsonl` for
/// `invokes.jsonl`.
pub fn older(path: &Path) -> PathBuf {
    path.with_extension("1.jsonl")
}

/// `line` with its newline, to be written in one go. In two writes, a crash
/// between them would join the next line onto this one.
pub fn whole(line: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(line.len() + 1);
    bytes.extend_from_slice(line.as_bytes());
    bytes.push(b'\n');
    bytes
}

/// Whether `adding` more bytes take a file of `len` past `max`. An empty
/// file takes any line, so one longer than `max` doesn't push out the older
/// file for nothing.
pub fn is_full(len: u64, adding: usize, max: u64) -> bool {
    len > 0 && len.saturating_add(adding as u64) > max
}

/// Renames `path` to its older file, replacing that, if `adding` more bytes
/// would take it past `max`. On an error `path` is as it was, so the caller
/// goes on adding to it. Close the file first.
pub fn rotate(path: &Path, adding: usize, max: u64) -> io::Result<()> {
    let len = match fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if is_full(len, adding, max) {
        fs::rename(path, older(path))?;
    }
    Ok(())
}

/// Opens `path` to add lines at its end. If its last line was cut short, it
/// gets its newline first, so that only that line is lost.
pub fn open(path: &Path) -> io::Result<File> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    if is_cut_short(&mut file).unwrap_or(false) {
        file.write_all(b"\n")?;
    }
    Ok(file)
}

fn is_cut_short(file: &mut File) -> io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last != *b"\n")
}

/// The lines in `files`, in that order, and the files they came from. A
/// file that isn't there is left out, unless none is. Each file's last line
/// ends in a newline, also one cut short, even inside a character.
pub fn read(files: &[PathBuf]) -> Result<(Vec<&Path>, String), String> {
    let mut found = Vec::new();
    let mut text = String::new();
    let mut missing = None;
    for path in files {
        match fs::read(path) {
            Ok(bytes) => {
                text.push_str(&String::from_utf8_lossy(&bytes));
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                found.push(path.as_path());
            }
            Err(e) => {
                let why = format!("{}: {e}", path.display());
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(why);
                }
                missing = Some(why);
            }
        }
    }
    match missing {
        Some(why) if found.is_empty() => Err(why),
        _ => Ok((found, text)),
    }
}

/// A folder of its own for one test.
#[cfg(test)]
pub fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hootkey-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_older_file_is_beside_the_file() {
        assert_eq!(
            older(Path::new("/logs/invokes.jsonl")),
            Path::new("/logs/invokes.1.jsonl")
        );
        assert_eq!(
            older(Path::new("/logs/exits.jsonl")),
            Path::new("/logs/exits.1.jsonl")
        );
    }

    #[test]
    fn a_file_is_full_when_the_line_would_pass_the_limit() {
        assert!(!is_full(90, 10, 100));
        assert!(is_full(90, 11, 100));
        assert!(!is_full(0, 101, 100), "an empty file takes any line");
    }

    #[test]
    fn a_file_that_is_not_there_has_nothing_to_rotate() {
        let dir = temp("jsonl-none");
        let path = dir.join("invokes.jsonl");
        rotate(&path, 10, 1).unwrap();
        assert!(!path.exists());
        assert!(!older(&path).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_line_cut_short_is_ended_before_the_next() {
        let dir = temp("jsonl-cut");
        let path = dir.join("invokes.jsonl");
        fs::write(&path, "one\ntw").unwrap();
        open(&path).unwrap().write_all(&whole("three")).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntw\nthree\n");
        open(&path).unwrap().write_all(&whole("four")).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "one\ntw\nthree\nfour\n",
            "a whole last line gets nothing"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_are_read_in_order_and_one_that_is_missing_is_left_out() {
        let dir = temp("jsonl-read");
        let path = dir.join("invokes.jsonl");
        let files = [older(&path), path.clone()];
        let error = read(&files).unwrap_err();
        assert!(error.contains("invokes.jsonl"), "{error}");

        fs::write(&path, "two\n").unwrap();
        assert_eq!(read(&files).unwrap(), (vec![&*path], "two\n".into()));

        fs::write(older(&path), "one\n").unwrap();
        let (found, text) = read(&files).unwrap();
        assert_eq!(found, [&*older(&path), &*path]);
        assert_eq!(text, "one\ntwo\n");

        fs::remove_file(&path).unwrap();
        assert_eq!(read(&files).unwrap().1, "one\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_cut_short_inside_a_character_is_read() {
        let dir = temp("jsonl-char");
        let path = dir.join("invokes.jsonl");
        // The first byte of "ø".
        fs::write(older(&path), b"one\ntw\xc3").unwrap();
        fs::write(&path, "three\n").unwrap();
        let (_, text) = read(&[older(&path), path]).unwrap();
        assert_eq!(text, "one\ntw\u{fffd}\nthree\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
