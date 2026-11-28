// SPDX-License-Identifier: GPL-3.0-or-later
//! One Hootkey at a time on the Mac, and `hootkey quit`.
//!
//! - A Hootkey that starts takes a write lock on `hootkey.pid` and holds it
//!   for the whole run. If another one holds it, this one quits, as on
//!   Windows. The file also holds the process ID, for people to read.
//! - `hootkey quit` asks the system which process holds the lock
//!   (`F_GETLK`) and sends it `SIGTERM`. The system drops a lock when its
//!   process ends, however it ends, so an ID left behind by a crash is never
//!   signalled, even if another process has that ID now.
//!
//! The locks are `fcntl`'s, since only those say who holds them. They
//! belong to the process: a second lock in the same process always
//! succeeds, and closing any handle to the file in the process drops the
//! lock. Nothing else in Hootkey opens the file.
//!
//! Unix, so that it is tested on Linux too; only the Mac uses it.

#![allow(unsafe_code, reason = "fcntl(2) locks and kill(2)")]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// Held while this is the only Hootkey running. Dropping it, or the process
/// ending, lets the next one start.
#[derive(Debug)]
pub struct Instance {
    _file: File,
}

/// Takes the lock and writes this process's ID. `Ok(None)` if another
/// Hootkey holds the lock.
pub fn take(path: &Path) -> io::Result<Option<Instance>> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    if !try_lock(&file)? {
        return Ok(None);
    }
    file.set_len(0)?;
    writeln!(file, "{}", std::process::id())?;
    Ok(Some(Instance { _file: file }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quit {
    /// No Hootkey holds the lock.
    NotRunning,
    /// The Hootkey with this ID was sent `SIGTERM` and let go of the lock
    /// in time.
    Ended(u32),
    /// The Hootkey with this ID was sent `SIGTERM` but still holds the lock.
    StillRunning(u32),
}

/// How often [`quit_running`] looks whether the lock is free yet.
const POLL: Duration = Duration::from_millis(20);

/// Sends `SIGTERM` to the Hootkey that holds the lock, then waits up to
/// `wait` for it to let go.
pub fn quit_running(path: &Path, wait: Duration) -> io::Result<Quit> {
    // Read and write, since a lock that is asked about must be one the
    // handle could take.
    let file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Quit::NotRunning),
        Err(e) => return Err(e),
    };
    let Some(pid) = holder(&file)? else {
        return Ok(Quit::NotRunning);
    };
    // SAFETY: plain call. `holder` only returns IDs above 0, so this names
    // one process, never a process group or every process.
    if unsafe { libc::kill(pid, libc::SIGTERM) } == -1 {
        let e = io::Error::last_os_error();
        // ESRCH: it ended in the meantime.
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e);
        }
    }
    let id = pid.unsigned_abs();
    let deadline = Instant::now() + wait;
    loop {
        if holder(&file)? != Some(pid) {
            return Ok(Quit::Ended(id));
        }
        if Instant::now() >= deadline {
            return Ok(Quit::StillRunning(id));
        }
        thread::sleep(POLL);
    }
}

/// `F_WRLCK` and `F_UNLCK` are `c_int` on Linux and `c_short` on macOS.
#[allow(clippy::unnecessary_cast, reason = "a no-op on macOS only")]
const WRITE: libc::c_short = libc::F_WRLCK as libc::c_short;
#[allow(clippy::unnecessary_cast, reason = "a no-op on macOS only")]
const UNLOCKED: libc::c_short = libc::F_UNLCK as libc::c_short;

/// A write lock on the whole file.
fn whole_file() -> libc::flock {
    // SAFETY: `flock` is plain integers, and zero is valid for each: from
    // the start, to the end (a length of 0 means to the end).
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = WRITE;
    lock.l_whence = libc::SEEK_SET as libc::c_short;
    lock
}

/// Takes the lock if no other process holds it.
fn try_lock(file: &File) -> io::Result<bool> {
    let lock = whole_file();
    // SAFETY: `file` is open for writing, and `lock` is a valid `flock`
    // that outlives the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &raw const lock) } == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::EACCES | libc::EAGAIN) => Ok(false),
        _ => Err(e),
    }
}

/// The ID of the other process that holds the lock, if one does. A lock
/// this process holds isn't reported: that's `fcntl`'s rule.
fn holder(file: &File) -> io::Result<Option<libc::pid_t>> {
    let mut lock = whole_file();
    // SAFETY: `file` is open, and `lock` is a valid `flock` for the call to
    // fill in, which outlives it.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &raw mut lock) } == -1 {
        return Err(io::Error::last_os_error());
    }
    if lock.l_type == UNLOCKED {
        return Ok(None);
    }
    if lock.l_pid <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the lock is held, but the system gives no process ID",
        ));
    }
    Ok(Some(lock.l_pid))
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::{Child, Command, ExitStatus, Stdio};

    use super::*;

    /// A folder of its own for one test.
    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hootkey-instance-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Tells [`hold_the_lock`] which file to lock.
    const HOLD: &str = "HOOTKEY_TEST_HOLD";

    /// Not a test of its own: [`Holder`] runs this test binary again with
    /// only this, to hold the lock in another process until it is sent
    /// `SIGTERM`.
    #[test]
    #[ignore = "run by the other tests, in a process of its own"]
    fn hold_the_lock() {
        let Some(path) = std::env::var_os(HOLD) else {
            return;
        };
        // SIGTERM's default action, in case the parent ignored it: an
        // ignored signal stays ignored across exec.
        // SAFETY: plain call, restoring the default action.
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_DFL) };
        let _instance = take(Path::new(&path)).unwrap().unwrap();
        thread::sleep(Duration::from_secs(30));
    }

    /// Another process holding the lock. Killed when dropped.
    struct Holder(Child);

    impl Holder {
        fn spawn(path: &Path) -> Self {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "instance::tests::hold_the_lock",
                    "--ignored",
                    "--quiet",
                ])
                .env(HOLD, path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Self(child)
        }

        /// The holder's ID, once the system reports one and it is in the
        /// file, within 10 s.
        fn wait_until_held(&self, path: &Path) -> u32 {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let held = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                    .ok()
                    .and_then(|f| holder(&f).unwrap())
                    .map(libc::pid_t::unsigned_abs);
                let written = fs::read_to_string(path).unwrap_or_default();
                if let Some(pid) = held.filter(|pid| written == format!("{pid}\n")) {
                    return pid;
                }
                assert!(Instant::now() < deadline, "the other process never held it");
                thread::sleep(POLL);
            }
        }

        fn wait(&mut self) -> ExitStatus {
            self.0.wait().unwrap()
        }
    }

    impl Drop for Holder {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn take_writes_this_process_id_over_an_old_one() {
        let path = temp("take").join("folder").join("hootkey.pid");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "1234567890\n").unwrap();
        let instance = take(&path).unwrap();
        assert!(instance.is_some());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!("{}\n", std::process::id())
        );
        drop(instance);
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn take_makes_the_folder() {
        let dir = temp("folder");
        let path = dir.join("Application Support").join("hootkey.pid");
        assert!(take(&path).unwrap().is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_runs_without_a_file_or_a_lock() {
        let dir = temp("none");
        let path = dir.join("hootkey.pid");
        assert_eq!(
            quit_running(&path, Duration::ZERO).unwrap(),
            Quit::NotRunning
        );
        // An ID left by a run that crashed: no lock, so never signalled.
        fs::write(&path, "1\n").unwrap();
        assert_eq!(
            quit_running(&path, Duration::ZERO).unwrap(),
            Quit::NotRunning
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quit_ends_the_hootkey_that_holds_the_lock() {
        let dir = temp("quit");
        let path = dir.join("hootkey.pid");
        let mut other = Holder::spawn(&path);
        let pid = other.wait_until_held(&path);
        assert_eq!(pid, other.0.id());

        assert!(
            take(&path).unwrap().is_none(),
            "a second Hootkey is refused"
        );

        let quit = quit_running(&path, Duration::from_secs(5)).unwrap();
        assert_eq!(quit, Quit::Ended(pid));
        assert_eq!(other.wait().signal(), Some(libc::SIGTERM));

        assert_eq!(
            quit_running(&path, Duration::ZERO).unwrap(),
            Quit::NotRunning
        );
        assert!(take(&path).unwrap().is_some(), "the next one starts");
        let _ = fs::remove_dir_all(&dir);
    }
}
