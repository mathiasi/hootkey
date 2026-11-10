// SPDX-License-Identifier: GPL-3.0-or-later
//! The `desktop-switch` scenario: what a lock screen or UAC prompt does to
//! Desktop Duplication, without needing a password or a consent click. The
//! input desktop moves to an empty desktop of our own for `hold`, then back.
//! A guard switches back even if this thread panics.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS,
    DESKTOP_SWITCHDESKTOP, HDESK, OpenInputDesktop, SwitchDesktop,
};
use windows::core::{PCWSTR, w};

pub struct Switcher {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Switcher {
    /// Switches away `times` times, one every `every`, each for `hold`.
    /// `mark` is told about each step, for the log.
    pub fn spawn(
        times: u32,
        every: Duration,
        hold: Duration,
        mark: impl Fn(String) + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::spawn(move || run(times, every, hold, &flag, &mark));
        Self { stop, thread }
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

/// Switches back to the original desktop when dropped, retrying for up to 2 s.
struct Back(HDESK);

impl Drop for Back {
    fn drop(&mut self) {
        for _ in 0..100 {
            // SAFETY: self.0 is the input desktop handle opened in `run`, still open.
            if unsafe { SwitchDesktop(self.0) }.is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn run(times: u32, every: Duration, hold: Duration, stop: &AtomicBool, mark: &dyn Fn(String)) {
    // SAFETY: plain desktop calls; both handles are closed before returning, and
    // `Back` restores the original desktop on every path out of a switch.
    unsafe {
        let original =
            match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP) {
                Ok(d) => d,
                Err(e) => return mark(format!("desktop switch setup failed: {e}")),
            };
        let access = DESKTOP_SWITCHDESKTOP.0 | DESKTOP_CREATEWINDOW.0 | DESKTOP_READOBJECTS.0;
        let blank = match CreateDesktopW(
            w!("HootkeySpikeB"),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            access,
            None,
        ) {
            Ok(d) => d,
            Err(e) => {
                let _ = CloseDesktop(original);
                return mark(format!("desktop switch setup failed: {e}"));
            }
        };

        let start = Instant::now();
        'outer: for i in 1..=times {
            while start.elapsed() < every * i {
                if stop.load(Ordering::Acquire) {
                    break 'outer;
                }
                thread::sleep(Duration::from_millis(20));
            }
            mark("switch away".into());
            if let Err(e) = SwitchDesktop(blank) {
                mark(format!("switch away failed: {e}"));
                continue;
            }
            {
                let _back = Back(original);
                thread::sleep(hold);
            }
            mark("switched back".into());
        }

        let _ = CloseDesktop(blank);
        let _ = CloseDesktop(original);
    }
}
