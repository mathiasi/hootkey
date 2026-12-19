// SPDX-License-Identifier: GPL-3.0-or-later
//! Writes a file whole or not at all: to a staging file beside it first,
//! then renamed over it, so nobody reads half a file and a write that stops
//! leaves the old one.
//!
//! - **Each write stages in a file of its own,** `<file>.<pid>-<n>.part`.
//!   Two Hootkeys can share a folder, one in each Windows session of a user,
//!   and each renames only what it wrote. The last rename wins, and either
//!   is a whole file.
//! - **A staging file is cleaned up.** One whose write or rename fails is
//!   removed at once. One left by a Hootkey stopped between the two is
//!   removed by the next write of the same file, once it is [`ABANDONED`]
//!   old. A file that is written only once has no next write, so its caller
//!   finds those with [`staged_for`], as for saved hints, or leaves them, as
//!   for the Mac's Caps Lock remap, where they are a few bytes and rare.
//!
//! It is here because the crates that write files so, the app, gaze and
//! input, share no other crate.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// How old a staging file is before it counts as left behind. A write
/// renames its file right after, so another Hootkey's is far younger.
pub const ABANDONED: Duration = Duration::from_secs(60);

/// When a file's bytes have to be on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flush {
    /// Before the rename, which waits for the disk. Then the file is whole
    /// even if the computer loses power right after, but it may be the old
    /// one, or none if there was none: the rename itself isn't waited for.
    BeforeRename,
    /// When the OS gets to it. The file is whole if Hootkey is killed, but
    /// may not be if the computer loses power.
    Later,
}

/// Writes `bytes` to the file at `path`, whose folder has to be there.
pub fn write(path: &Path, bytes: &[u8], flush: Flush) -> io::Result<()> {
    Staged::new(path, bytes, flush)?.commit()
}

/// A file written beside its place, for a caller with something to check
/// before it takes it. Dropped without [`Staged::commit`], it is removed.
/// Not to be kept: once it is [`ABANDONED`] old, another write of the same
/// file takes it for one left behind, and the commit fails.
#[derive(Debug)]
pub struct Staged<'a> {
    path: &'a Path,
    part: PathBuf,
}

impl<'a> Staged<'a> {
    pub fn new(path: &'a Path, bytes: &[u8], flush: Flush) -> io::Result<Self> {
        remove_abandoned(path);
        let staged = Self {
            path,
            part: part_for(path),
        };
        let mut file = File::create(&staged.part)?;
        file.write_all(bytes)?;
        if flush == Flush::BeforeRename {
            file.sync_all()?;
        }
        Ok(staged)
    }

    /// Renames it over the file at its path.
    pub fn commit(self) -> io::Result<()> {
        fs::rename(&self.part, self.path)
    }
}

impl Drop for Staged<'_> {
    /// Nothing is there after a rename, and the name is this write's alone.
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.part);
    }
}

/// The staging file for one write: this process's and this write's own.
fn part_for(path: &Path) -> PathBuf {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let n = WRITES.fetch_add(1, Ordering::Relaxed);
    let mut part = path.as_os_str().to_owned();
    part.push(format!(".{}-{n}.part", std::process::id()));
    PathBuf::from(part)
}

/// The name of the file that the one named `name` was staged for, if it is
/// a staging file.
pub fn staged_for(name: &str) -> Option<&str> {
    let (file, writer) = name.strip_suffix(".part")?.rsplit_once('.')?;
    let (pid, n) = writer.split_once('-')?;
    let number = |d: &str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit());
    (number(pid) && number(n)).then_some(file)
}

/// Removes the staging files for `path` that are [`ABANDONED`] old, and no
/// other file. Best effort.
fn remove_abandoned(path: &Path) {
    let (Some(dir), Some(file)) = (path.parent(), path.file_name()) else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let file = file.to_string_lossy();
    for entry in entries.flatten() {
        if staged_for(&entry.file_name().to_string_lossy()) != Some(&*file) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age >= ABANDONED);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own, removed when it ends.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("hootkey-whole-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_write_makes_the_file_and_replaces_it_and_leaves_nothing_else() {
        for flush in [Flush::BeforeRename, Flush::Later] {
            let dir = Dir::new(&format!("{flush:?}"));
            let path = dir.0.join("run.json");
            write(&path, b"a longer first one", flush).unwrap();
            write(&path, b"second", flush).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"second");
            assert_eq!(dir.names(), ["run.json"]);
        }
    }

    #[test]
    fn the_file_stays_as_it_was_until_the_commit() {
        let dir = Dir::new("staged");
        let path = dir.0.join("config.toml");
        fs::write(&path, "old").unwrap();
        let staged = Staged::new(&path, b"new", Flush::Later).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old");
        // Another write meanwhile has a staging file of its own.
        let other = Staged::new(&path, b"other", Flush::Later).unwrap();
        assert_eq!(dir.names().len(), 3);
        drop(other);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        staged.commit().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(dir.names(), ["config.toml"]);
    }

    #[test]
    fn a_write_that_fails_leaves_no_staging_file() {
        let dir = Dir::new("failed");
        // A folder in the file's place, which no rename replaces.
        let path = dir.0.join("gaze.json");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("in it"), "").unwrap();
        assert!(write(&path, b"{}", Flush::Later).is_err());
        assert_eq!(dir.names(), ["gaze.json"]);
        // And no folder to stage in.
        let nowhere = dir.0.join("none").join("gaze.json");
        assert!(write(&nowhere, b"{}", Flush::Later).is_err());
        assert_eq!(dir.names(), ["gaze.json"]);
    }

    #[test]
    fn only_old_staging_files_of_the_same_file_are_removed() {
        let dir = Dir::new("abandoned");
        let old = SystemTime::now() - ABANDONED - Duration::from_secs(1);
        let put = |name: &str, at: SystemTime| {
            let file = File::create(dir.0.join(name)).unwrap();
            file.set_modified(at).unwrap();
        };
        put("gaze.json.7-3.part", old);
        // Another Hootkey's write under way.
        put("gaze.json.4-0.part", SystemTime::now());
        let others = [
            "config.toml.7-3.part",
            "gaze.json.7-.part",
            "gaze.json.notes.part",
            "my.gaze.json.7-3.part",
        ];
        for name in others {
            put(name, old);
        }
        write(&dir.0.join("gaze.json"), b"{}", Flush::Later).unwrap();
        let mut left = [&others[..], &["gaze.json", "gaze.json.4-0.part"]].concat();
        left.sort_unstable();
        assert_eq!(dir.names(), left);
    }

    #[test]
    fn a_staging_file_says_what_it_is_for() {
        let path = Path::new("/logs/hints-5.json");
        let (one, two) = (part_for(path), part_for(path));
        assert_ne!(one, two);
        assert_eq!(one.parent(), path.parent());
        let name = one.file_name().unwrap().to_str().unwrap();
        assert_eq!(staged_for(name), Some("hints-5.json"));
        for not in [
            "hints-5.json",
            "hints-5.json.part",
            "hints-5.json.7-3.tmp",
            "hints-5.json.7.part",
            "hints-5.json.-3.part",
            "7-3.part",
        ] {
            assert_eq!(staged_for(not), None, "{not}");
        }
    }
}
