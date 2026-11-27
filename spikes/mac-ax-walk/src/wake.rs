// SPDX-License-Identifier: GPL-3.0-or-later
//! Switching an app's accessibility tree on with the private attributes, and
//! putting them back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2_application_services::AXError;
use objc2_core_foundation::CFString;

use crate::ax::{self, Element};
use crate::desk::{self, Window};
use crate::stats::{Log, quoted};
use crate::walk::{Variant, Walk, find, log_walk, walk};

/// Electron's own, then the one screen readers set.
const ATTRIBUTES: [&str; 2] = ["AXManualAccessibility", "AXEnhancedUserInterface"];

/// Set by a signal, so that the attributes are put back before the end.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// Puts the attribute back when dropped, so also on an early return or panic.
struct Woken {
    app: Element,
    name: &'static str,
    was: bool,
}

impl Drop for Woken {
    fn drop(&mut self) {
        let status = ax::set_bool(&self.app, &CFString::from_static_str(self.name), self.was);
        println!(
            "  {} put back to {}: {}",
            self.name,
            self.was,
            outcome(status)
        );
    }
}

fn outcome(status: AXError) -> String {
    match status {
        AXError::Success => "ok".to_owned(),
        AXError::AttributeUnsupported => "not supported".to_owned(),
        AXError(code) => format!("error {code}"),
    }
}

fn windows_of(apps: &[String]) -> Result<Vec<Window>, String> {
    if apps.is_empty() {
        return Err("name the apps with --apps".into());
    }
    let mut seen = Vec::new();
    for w in desk::windows() {
        let named = apps.iter().any(|a| w.app.contains(a.as_str()));
        // One window per app: the topmost.
        if named && w.layer == 0 && !seen.iter().any(|s: &Window| s.pid == w.pid) {
            seen.push(w);
        }
    }
    if seen.is_empty() {
        return Err("none of these apps has a window on screen".into());
    }
    Ok(seen)
}

fn one(window: &Window, what: &str, variant: Variant, round: usize, log: &mut Log) -> Option<Walk> {
    let root = find(window)?;
    let before = desk::cpu_ms(window.pid).unwrap_or(0.0);
    let w = walk(&root, window.rect, variant);
    let used = desk::cpu_ms(window.pid).unwrap_or(0.0) - before;
    log_walk(log, window, what, round, &w, used);
    println!(
        "  {what} {round}: {:.1} ms, {} elements, {} clickable by role",
        w.ms,
        w.elements,
        w.items.len()
    );
    Some(w)
}

/// The app's share of a core over 5 s.
fn idle(pid: i32) -> f64 {
    let before = desk::cpu_ms(pid).unwrap_or(0.0);
    let start = Instant::now();
    sleep(Duration::from_secs(5));
    (desk::cpu_ms(pid).unwrap_or(0.0) - before) / start.elapsed().as_secs_f64() / 10.0
}

fn same_place(window: &Window) -> bool {
    desk::windows()
        .iter()
        .any(|w| w.pid == window.pid && w.rect == window.rect)
}

pub fn run(apps: &[String], log: &mut Log) -> Result<(), String> {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler only stores to an atomic, which is allowed in
        // a signal handler.
        unsafe { libc::signal(signal, handler) };
    }
    let stopped = || STOP.load(Ordering::Relaxed);
    for window in windows_of(apps)? {
        println!("{}", window.app);
        let mut on = false;
        for round in 0..3 {
            on |= one(&window, "untouched", Variant::Multi, round, log)
                .is_some_and(|w| w.has_web_area());
        }
        // The attribute may read false while something else has the tree on,
        // and writing that false back switches it off. It did, in Claude.
        if on {
            println!("  already on: left alone");
            log.line(&format!(
                "\"app\":{},\"already_on\":true",
                quoted(&window.app)
            ));
            continue;
        }
        println!("  at rest: {:.1}% of a core", idle(window.pid));
        for name in ATTRIBUTES {
            if stopped() {
                return Err("interrupted".into());
            }
            let key = CFString::from_static_str(name);
            let app = ax::application(window.pid);
            let was = ax::attribute(&app, &key).ok().and_then(|v| ax::as_bool(&v));
            println!("  {name} was {was:?}");
            let status = ax::set_bool(&app, &key, true);
            println!("  {name} set: {}", outcome(status));
            log.line(&format!(
                "\"app\":{},\"attribute\":{},\"was\":{},\"set\":{}",
                quoted(&window.app),
                quoted(name),
                quoted(&format!("{was:?}")),
                quoted(&outcome(status))
            ));
            // Electron once reported an error although it had worked, so it
            // is put back whatever the status says.
            let woken = Woken {
                app,
                name,
                was: was.unwrap_or(false),
            };
            for round in 0..5 {
                if stopped() {
                    break;
                }
                one(&window, name, Variant::Multi, round, log);
                sleep(Duration::from_secs(1));
            }
            for round in 0..3 {
                one(&window, "visible only", Variant::Visible, round, log);
            }
            println!("  at rest: {:.1}% of a core", idle(window.pid));
            println!("  window where it was: {}", same_place(&window));
            drop(woken);
            sleep(Duration::from_secs(1));
            one(&window, "put back", Variant::Multi, 0, log);
            println!("  window where it was: {}", same_place(&window));
        }
    }
    Ok(())
}

/// Sets the attributes and leaves them: off, for after a run that was
/// killed, or Electron's own one on, for an app that had its tree on before.
pub fn leave(apps: &[String], on: bool) -> Result<(), String> {
    for window in windows_of(apps)? {
        let app = ax::application(window.pid);
        let names = if on {
            &ATTRIBUTES[..1]
        } else {
            &ATTRIBUTES[..]
        };
        for &name in names {
            let status = ax::set_bool(&app, &CFString::from_static_str(name), on);
            println!("{} {name} set to {on}: {}", window.app, outcome(status));
        }
    }
    Ok(())
}
