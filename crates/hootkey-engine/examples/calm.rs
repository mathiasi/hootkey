// SPDX-License-Identifier: GPL-3.0-or-later
//! What the calm gap (`schedule::Policy`) saves on a page that ticks for
//! nothing, and how late it makes a real change.
//!
//!   calm <off|on> <seconds> [largest calm gap in s, default the policy's]
//!
//! Runs only the accessibility provider, with the calm gap on or off: no
//! hook, no overlay, no input. `calm.html`, next to this file, has to be
//! open and in view, in a window no other window covers. The page changes
//! its buttons every 20 s of the wall clock, and this prints how long after
//! each change a snapshot has it. `scripts/calm-run.ps1` does all of that,
//! on a desktop that is never shown. The provider's own log lines, among
//! them what its worker did each minute, go to stdout too.
//!
//! Only executable names, counts and times: never titles, element names or
//! text.

#[cfg(not(windows))]
fn main() {
    eprintln!("this example needs Windows");
}

#[cfg(windows)]
fn main() {
    if let Err(e) = calm::run() {
        eprintln!("{e}");
    }
}

#[cfg(windows)]
mod calm {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use hootkey_a11y::AccessibilityProvider;
    use hootkey_a11y::schedule::Policy;
    use hootkey_a11y::win::{Config, WalkOutcome, WinA11y};
    use hootkey_core::Monitor;
    use hootkey_overlay::win::{monitors, set_dpi_aware};

    /// As in calm.html.
    const COUNTS: [usize; 4] = [10, 11, 40, 41];
    const STEP_MS: u128 = 20_000;
    const BUTTON: (f32, f32) = (61.0, 43.0);

    #[derive(Default)]
    struct PerApp {
        walks: u32,
        changed: u32,
        events: u32,
        ms: f64,
    }

    fn now_ms() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    }

    /// The page's buttons in the newest snapshots.
    fn buttons(a11y: &WinA11y, monitors: &[Monitor]) -> usize {
        let near = |got: u32, want: f32| (got as f32 - want).abs() <= 1.5;
        // No window list: no buttons seen this time.
        let Ok(composed) = a11y.compose_now() else {
            return 0;
        };
        let mut n = 0;
        for (id, snapshot) in &composed.monitors {
            let Some(m) = monitors.iter().find(|m| m.id == *id) else {
                continue;
            };
            let (w, h) = (BUTTON.0 * m.scale, BUTTON.1 * m.scale);
            n += snapshot
                .elements
                .iter()
                .filter(|e| near(e.bounds.w, w) && near(e.bounds.h, h))
                .count();
        }
        n
    }

    fn summary(what: &str, delays: &mut [f64], missed: u32) {
        delays.sort_by(f64::total_cmp);
        println!(
            "{what}: n {}, p50 {:.0} ms, max {:.0} ms, missed {missed}; all: {delays:?}",
            delays.len(),
            delays.get(delays.len() / 2).copied().unwrap_or(f64::NAN),
            delays.last().copied().unwrap_or(f64::NAN),
        );
    }

    pub fn run() -> Result<(), String> {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .init();
        set_dpi_aware();
        let mut args = std::env::args().skip(1);
        let calm = match args.next().as_deref() {
            Some("on") => true,
            Some("off") => false,
            _ => return Err("calm <off|on> <seconds> [largest calm gap in s]".into()),
        };
        let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(240);
        let cap: Option<u64> = args.next().and_then(|s| s.parse().ok());

        let monitors = monitors().map_err(|e| format!("monitors: {e}"))?;
        let mut policy = Policy::default();
        if !calm {
            policy.calm_after = u32::MAX;
        } else if let Some(cap) = cap {
            policy.max_calm_gap = Duration::from_secs(cap);
        }
        let (walks_tx, walks) = channel();
        let config = Config {
            policy,
            walks: Some(walks_tx),
            ..Config::default()
        };
        let a11y = Arc::new(WinA11y::start(&monitors, config).map_err(|e| e.to_string())?);
        let changes = a11y.subscribe();
        println!(
            "calm gap {}, at most {:?}, {seconds} s",
            if calm { "on" } else { "off" },
            policy.max_calm_gap
        );

        let end = Instant::now() + Duration::from_secs(seconds);
        // The step under way now is skipped: its change was before.
        let mut step = now_ms() / STEP_MS;
        let mut seen = true;
        let (mut small, mut large) = (Vec::new(), Vec::new());
        let (mut small_missed, mut large_missed) = (0, 0);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let event = changes.recv_timeout(left.min(Duration::from_millis(500)));
            let now = now_ms();
            if now / STEP_MS != step {
                if !seen && step % 2 == 1 {
                    small_missed += 1;
                } else if !seen {
                    large_missed += 1;
                }
                step = now / STEP_MS;
                seen = false;
            }
            match event {
                Ok(_) if !seen => {
                    let index = usize::try_from(step % 4).unwrap_or(0);
                    if buttons(&a11y, &monitors) == COUNTS[index] {
                        seen = true;
                        let delay = (now - step * STEP_MS) as f64;
                        // Into an odd step one button, into an even one many.
                        if step % 2 == 1 {
                            small.push(delay);
                        } else {
                            large.push(delay);
                        }
                    }
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("the provider stopped".into()),
            }
        }
        drop(a11y);

        summary("one button changed", &mut small, small_missed);
        summary("about thirty changed", &mut large, large_missed);
        let mut apps: BTreeMap<String, PerApp> = BTreeMap::new();
        for r in walks.try_iter() {
            let a = apps.entry(format!("{} / {}", r.exe, r.class)).or_default();
            a.walks += 1;
            a.events = a.events.saturating_add(r.events);
            a.ms += r.duration.as_secs_f64() * 1000.0;
            a.changed += u32::from(r.outcome == WalkOutcome::Ok && r.changed > 0);
        }
        println!("walks  changed  events  ms each  app");
        for (name, a) in apps {
            let each = a.ms / f64::from(a.walks.max(1));
            let (walks, changed, events) = (a.walks, a.changed, a.events);
            println!("{walks:5}  {changed:7}  {events:6}  {each:7.0}  {name}");
        }
        Ok(())
    }
}
