// SPDX-License-Identifier: GPL-3.0-or-later
//! The commands. Each prints what it measured; none prints a typed key.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use objc2_application_services::{AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFString};
use objc2_core_graphics::{
    CGEvent, CGEventTapInformation, CGEventTapLocation, CGGetEventTapList,
    CGPreflightListenEventAccess, CGPreflightPostEventAccess, CGRequestListenEventAccess,
    CGRequestPostEventAccess,
};

use crate::Options;
use crate::carbon::{self, Layout};
use crate::clicks;
use crate::clock::{self, row};
use crate::hid;
use crate::keymap;
use crate::tap::{self, Log, Mode};
use crate::ui;

pub fn dispatch(o: &Options) -> Result<(), String> {
    match o.command.as_str() {
        "check" => check(o.prompt),
        "taps" => taps(),
        "layout" => layout(),
        "caps" => caps(o.seconds, o.swallow),
        "grab" => grab(o.seconds, o.rest.first().map_or("caps", String::as_str)),
        "remap" => remap(o.seconds),
        "caps-set" => caps_set(),
        "inject" => inject(o.count),
        "slow" => slow(o.seconds),
        "secure" => secure(o.seconds),
        "swap" => swap(o.seconds),
        "crate-grab" => crate_grab(o.seconds),
        "crate-inject" => crate_inject(o.count),
        "clicks" => {
            needs_trust()?;
            clicks::run()
        }
        "crate-clicks" => {
            needs_trust()?;
            clicks::crate_run()
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn trusted(prompt: bool) -> bool {
    // SAFETY: the key is a constant CFString and the value a CFBoolean, as
    // the call documents.
    unsafe {
        let options = CFDictionary::<CFString, CFBoolean>::from_slices(
            &[kAXTrustedCheckOptionPrompt],
            &[CFBoolean::new(prompt)],
        );
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()))
    }
}

fn needs_trust() -> Result<(), String> {
    if trusted(false) {
        Ok(())
    } else {
        Err("not trusted for Accessibility; run: mac-keys check --prompt".into())
    }
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn check(prompt: bool) -> Result<(), String> {
    if prompt {
        trusted(true);
        CGRequestPostEventAccess();
        CGRequestListenEventAccess();
    }
    println!("accessibility trusted: {}", yes(trusted(false)));
    println!(
        "may post events (Accessibility): {}",
        yes(CGPreflightPostEventAccess())
    );
    println!(
        "may listen to events (Input Monitoring): {}",
        yes(CGPreflightListenEventAccess())
    );
    Ok(())
}

fn executable(pid: i32) -> String {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let path = String::from_utf8_lossy(&buffer[..len.max(0) as usize]).into_owned();
    match path.rsplit('/').next() {
        Some(n) if !n.is_empty() => n.to_owned(),
        _ => format!("pid {pid}"),
    }
}

fn taps() -> Result<(), String> {
    let mut count = 0u32;
    // SAFETY: asks only for the count.
    unsafe { CGGetEventTapList(0, std::ptr::null_mut(), &raw mut count) };
    // SAFETY: plain data, for which zeroes are valid.
    let mut list: Vec<CGEventTapInformation> = vec![unsafe { std::mem::zeroed() }; count as usize];
    // SAFETY: there is room for `count` entries.
    unsafe { CGGetEventTapList(count, list.as_mut_ptr(), &raw mut count) };
    list.truncate(count as usize);
    println!("{} event taps", list.len());
    for t in &list {
        let keys = t.eventsOfInterest & (1 << 10) != 0;
        println!(
            "  {:24} {:12} {:11} {:8} keys: {:3}  latency min/avg/max {:.0}/{:.0}/{:.0} us",
            executable(t.tappingProcess),
            match t.tapPoint.0 {
                0 => "HID",
                1 => "session",
                2 => "annotated",
                _ => "other",
            },
            if t.options.0 == 1 {
                "listen only"
            } else {
                "active"
            },
            if t.enabled { "enabled" } else { "disabled" },
            yes(keys),
            t.minUsecLatency,
            t.avgUsecLatency,
            t.maxUsecLatency
        );
    }
    Ok(())
}

fn layout() -> Result<(), String> {
    // The input source calls abort off the main thread.
    let text = ui::on_main(|_| layout_text())??;
    print!("{text}");
    let (source, glyphs, both) = ui::on_main(|_| layout_cost(200))??;
    let us = |v: &[f64]| {
        format!(
            "p50 {:.1} / p95 {:.1} / max {:.1} µs",
            clock::pct(v, 50.0) * 1e3,
            clock::pct(v, 95.0) * 1e3,
            clock::pct(v, 100.0) * 1e3
        )
    };
    println!("what an invoke would read, 200 times on the main thread:");
    println!("  the current input source: {}", us(&source));
    println!("  the alphabet's 10 glyphs: {}", us(&glyphs));
    println!("  both:                     {}", us(&both));
    Ok(())
}

/// How long reading the layout takes, as the engine would at each hotkey:
/// the current input source, then what each key of the alphabet shows.
fn layout_cost(rounds: usize) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>), String> {
    let iso = carbon::keyboard_kind().starts_with("ISO");
    let codes: Vec<u16> = hootkey_core::DEFAULT_ALPHABET
        .iter()
        .filter_map(|key| {
            keymap::table(iso)
                .into_iter()
                .find(|(k, _)| k == key)
                .map(|(_, c)| c)
        })
        .collect();
    let ms = |from: Instant| from.elapsed().as_secs_f64() * 1e3;
    let (mut source, mut glyphs, mut both) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..rounds {
        let start = Instant::now();
        let layout = Layout::current().ok_or("no keyboard layout")?;
        source.push(ms(start));
        let read = Instant::now();
        let shown: usize = codes.iter().map(|&c| layout.glyph(c).len()).sum();
        std::hint::black_box(shown);
        glyphs.push(ms(read));
        both.push(ms(start));
    }
    Ok((source, glyphs, both))
}

fn layout_text() -> Result<String, String> {
    use std::fmt::Write;
    let kind = carbon::keyboard_kind();
    let iso = kind.starts_with("ISO");
    let layout = Layout::current().ok_or("no keyboard layout")?;
    let mut out = String::new();
    let _ = writeln!(out, "keyboard: {kind:?}; layout: {}", layout.id);
    for (key, code) in keymap::table(iso) {
        let _ = writeln!(
            out,
            "  {key:?}: kVK 0x{code:02X}, shows {:?}",
            layout.glyph(code)
        );
    }
    let _ = writeln!(
        out,
        "  the two keys ISO swaps: 0x0A (kVK_ISO_Section) shows {:?}, 0x32 (kVK_ANSI_Grave) shows {:?}",
        layout.glyph(keymap::ISO_SECTION),
        layout.glyph(keymap::ANSI_GRAVE)
    );
    let _ = writeln!(out, "  the default alphabet shows:");
    for key in hootkey_core::DEFAULT_ALPHABET {
        let code = keymap::table(iso)
            .into_iter()
            .find(|(k, _)| *k == key)
            .map(|(_, c)| c);
        let _ = writeln!(
            out,
            "    {key:?}: {:?}",
            code.map_or("?".into(), |c| layout.glyph(c).to_uppercase())
        );
    }
    Ok(out)
}

/// Caps lock's own state, sampled every 5 ms, while `f` runs.
/// When caps lock changed, and to what: as the HID system and the session
/// see it.
type CapsChanges = Vec<(u64, (bool, bool))>;

fn watch_caps<T>(f: impl FnOnce() -> T) -> (T, CapsChanges) {
    let stop = Arc::new(AtomicBool::new(false));
    let inner = stop.clone();
    let poller = thread::spawn(move || {
        let mut changes = vec![(clock::now_ns(), tap::caps_on())];
        while !inner.load(Ordering::Acquire) {
            let on = tap::caps_on();
            if changes.last().is_some_and(|c| c.1 != on) {
                changes.push((clock::now_ns(), on));
            }
            sleep(Duration::from_millis(5));
        }
        changes
    });
    let out = f();
    stop.store(true, Ordering::Release);
    (out, poller.join().unwrap_or_default())
}

fn iso() -> bool {
    ui::on_main(|_| carbon::keyboard_kind()).is_ok_and(|kind| kind.starts_with("ISO"))
}

fn summary(log: &Log) {
    println!(
        "events {}: {} key-downs, {} repeats, {} key-ups, {} modifier changes, {} media; \
         {} swallowed",
        log.events, log.downs, log.repeats, log.ups, log.flags, log.system, log.swallowed
    );
    println!(
        "event to callback ({}): {}",
        log.unit.unwrap_or("unknown unit"),
        row(&log.latency_ms)
    );
    for (why, delay) in &log.disabled {
        println!("macOS disabled the tap ({why}), with the delay at {delay} ms");
    }
}

fn caps(seconds: u64, swallow: bool) -> Result<(), String> {
    needs_trust()?;
    let mode = if swallow {
        Mode::SwallowCaps
    } else {
        Mode::Observe
    };
    let (shared, changes) = watch_caps(|| tap::start(mode, seconds, iso()).and_then(|r| r.join()));
    let shared = shared?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();
    summary(&log);
    println!(
        "\nCaps Lock events{}:",
        if swallow { ", all dropped" } else { "" }
    );
    let start = changes.first().map_or(0, |c| c.0);
    let t = |ns: u64| (ns.saturating_sub(start)) as f64 / 1e9;
    for c in &log.caps {
        // Did the system's own state change within 300 ms of the event?
        let toggled = changes
            .iter()
            .skip(1)
            .any(|(at, _)| *at + 50_000_000 >= c.at_ns && *at <= c.at_ns + 300_000_000);
        let system = c
            .system
            .map_or(String::new(), |(subtype, key, down, data)| {
                if subtype == 8 {
                    let state = if down { "down" } else { "up" };
                    format!(" (subtype 8, key type {key}, {state})")
                } else {
                    format!(" (subtype {subtype}, data1 0x{data:08X})")
                }
            });
        println!(
            "  {:6.2} s: type {}{system}{}, caps lock {} in the event, {} ms old; system state changed: {}",
            t(c.at_ns),
            c.kind,
            if c.dropped { " (dropped)" } else { "" },
            if c.on { "on" } else { "off" },
            c.latency_ms.map_or("?".into(), |l| format!("{l:.1}")),
            yes(toggled)
        );
    }
    println!(
        "system caps lock state changes: {}",
        changes.len().saturating_sub(1)
    );
    let word = |b: bool| if b { "on" } else { "off" };
    if let Some((_, (hid, session))) = changes.first() {
        println!(
            "  at the start: HID {}, session {}",
            word(*hid),
            word(*session)
        );
    }
    for (at, (hid, session)) in changes.iter().skip(1) {
        println!(
            "  {:6.2} s: HID {}, session {}",
            t(*at),
            word(*hid),
            word(*session)
        );
    }
    let caps_latency: Vec<f64> = log.caps.iter().filter_map(|c| c.latency_ms).collect();
    println!("Caps Lock event to callback: {}", row(&caps_latency));
    Ok(())
}

fn grab(seconds: u64, hotkey: &str) -> Result<(), String> {
    needs_trust()?;
    let hotkey = tap::hotkey(hotkey)?;
    println!("hotkey: {hotkey:?}");
    let iso = iso();
    let (shared, changes) =
        watch_caps(|| tap::start_with(Mode::Grab, seconds, iso, hotkey).and_then(|r| r.join()));
    let shared = shared?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();
    summary(&log);
    print_grab(&log, &changes);
    Ok(())
}

/// What a grab saw: hotkeys, label keys, the timeline, and what's left down.
fn print_grab(log: &Log, changes: &CapsChanges) {
    println!(
        "hotkeys {}, label keys reported {}, Alt/Cmd releases disguised {}",
        log.hotkeys, log.reports, log.disguises
    );
    println!("hotkey event to callback: {}", row(&log.hotkey_latency_ms));
    println!("\ntimeline (no key identities):");
    let start = log.timeline.first().map_or(0, |e| e.0);
    for (at, what, swallowed) in &log.timeline {
        println!(
            "  {:8.3} s  {what}{}",
            (at - start) as f64 / 1e9,
            if *swallowed { "  [swallowed]" } else { "" }
        );
    }
    println!(
        "system caps lock state changed {} times",
        changes.len().saturating_sub(1)
    );
    sleep(Duration::from_millis(200));
    println!("keys still down by the system's count: {:?}", tap::stuck());
}

/// A way of setting caps lock tried, whether it was accepted, and caps lock
/// after it (HID system, session).
type Try = (&'static str, Result<(), String>, (bool, bool));

/// One Shift + Caps Lock: when it was asked, caps lock before, and each way
/// tried.
struct Toggle {
    at_ns: u64,
    before: (bool, bool),
    tries: Vec<Try>,
}

/// Switches caps lock by hand, trying each way until the HID system's state
/// follows.
fn toggle(at_ns: u64) -> Toggle {
    let before = tap::caps_on();
    let want = !before.0;
    let mut tries = Vec::new();
    for way in hid::CAPS_WAYS {
        let set = hid::set_caps(way, want);
        sleep(Duration::from_millis(200));
        let after = tap::caps_on();
        tries.push((way, set, after));
        if after.0 == want {
            break;
        }
    }
    Toggle {
        at_ns,
        before,
        tries,
    }
}

/// Each way of switching caps lock by hand, on and then off again, with
/// caps lock as the HID system and the session see it after each.
fn caps_set() -> Result<(), String> {
    let word = |b: bool| if b { "on" } else { "off" };
    let start = tap::caps_on();
    println!(
        "caps lock at the start: HID {}, session {}",
        word(start.0),
        word(start.1)
    );
    for way in hid::CAPS_WAYS {
        for on in [true, false] {
            let set = hid::set_caps(way, on);
            sleep(Duration::from_millis(300));
            let (hid, session) = tap::caps_on();
            println!(
                "  {way}, {}: {}; then HID {}, session {}",
                word(on),
                match set {
                    Ok(()) => "accepted".to_string(),
                    Err(e) => format!("refused: {e}"),
                },
                word(hid),
                word(session)
            );
        }
    }
    Ok(())
}

/// Spike I, run 8: Caps Lock remapped to F18 at the HID level (`UserKeyMapping`),
/// below the layer where macOS delays it and toggles caps lock, then the
/// grab with F18 as the hotkey. Shift + Caps Lock asks for a toggle, which
/// this sets by hand. The original mapping is saved before anything changes
/// and put back at the end, by the watchdog, or by `unmap`.
fn remap(seconds: u64) -> Result<(), String> {
    needs_trust()?;
    if tap::caps_on().0 {
        return Err("caps lock is on; switch it off first".into());
    }
    let _only_run = hid::RunLock::take()?;
    // Hootkey's, held for the whole run: neither remaps while the other has.
    let remapper = hid::RemapLock::take()?;
    let (put_back, running) =
        hid::restore_abandoned(&remapper, |pid| i32::try_from(pid).is_ok_and(tap::is_spike))
            .map_err(|e| format!("couldn't look for originals to put back: {e}"))?;
    for what in put_back {
        eprintln!("an earlier run left a mapping behind; {what}");
    }
    if let Some(pid) = running.first() {
        return Err(format!(
            "another remap (process {pid}) is running; wait for it to end"
        ));
    }
    let original = hid::current()?;
    if original.has_remap() {
        return Err(format!(
            "Caps Lock is already F18 ({original}), and no original is saved; \
             put it back with hidutil first"
        ));
    }
    // F18 stands for Caps Lock during the run, so another key going to F18
    // would start grabs too.
    if let Some((src, _)) = original.0.iter().find(|&&(_, dst)| dst == hid::F18) {
        return Err(format!(
            "0x{src:X} is already mapped to F18 ({original}), which the run needs for Caps Lock"
        ));
    }
    let seconds = seconds.clamp(1, tap::MOST_SECONDS);
    // Before anything changes, so the original is on screen whatever the
    // restore file comes to.
    println!("mapping before: {original}");
    eprintln!(
        "to put it back by hand: hidutil property --set '{}'",
        original.to_json()
    );
    tap::spawn_restoring_watchdog(seconds)?;
    hid::save(&original)?;
    remapper.set_owner(&hid::run_name(std::process::id()))?;
    let remapped = hid::Remapped::new(remapper);
    let way = hid::apply(&original.merged())?;
    println!("Caps Lock remapped to F18 through {way}");
    let iso = iso();
    ui::on_main(ui::open_text)?;
    sleep(Duration::from_millis(800));
    if !ui::on_main(ui::text_has_keyboard)? {
        eprintln!("note: our text window doesn't have the keyboard; click into it first");
    }
    eprintln!(
        "for {seconds} s: Caps Lock, then two letters or Esc; Shift + Caps Lock \
         toggles caps lock"
    );
    let (out, changes) = watch_caps(|| -> Result<_, String> {
        let running = tap::start_remap(seconds, iso)?;
        let mut toggles = Vec::new();
        while !running.finished() {
            sleep(Duration::from_millis(20));
            let asked: Vec<u64> = running
                .shared
                .log
                .lock()
                .map(|l| l.toggles[toggles.len().min(l.toggles.len())..].to_vec())
                .unwrap_or_default();
            toggles.extend(asked.into_iter().map(toggle));
        }
        // Asked for between the last look and the tap's end: served late,
        // so that every request asked is in the report.
        let shared = running.join()?;
        let late: Vec<u64> = shared
            .log
            .lock()
            .map(|l| l.toggles[toggles.len().min(l.toggles.len())..].to_vec())
            .unwrap_or_default();
        toggles.extend(late.into_iter().map(toggle));
        Ok((shared, toggles))
    });
    let typed = ui::on_main(ui::text_length);
    let _ = ui::on_main(ui::close_text);
    let restored = remapped.restore();
    let (shared, toggles) = out?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();

    summary(&log);
    let plain = log.f18_downs.saturating_sub(log.toggles.len());
    println!(
        "F18: {} key-downs ({plain} plain, {} with Shift), {} repeats, {} key-ups",
        log.f18_downs,
        log.toggles.len(),
        log.f18_repeats,
        log.f18_ups
    );
    println!(
        "Caps Lock itself: {} raw presses (subtype 211), {} modifier changes",
        log.raw_caps, log.caps_flags
    );
    print_grab(&log, &changes);
    let start = changes.first().map_or(0, |c| c.0);
    let t = |ns: u64| ns.saturating_sub(start) as f64 / 1e9;
    let word = |b: bool| if b { "on" } else { "off" };
    println!("\ncaps lock changes:");
    for (at, (hid, session)) in changes.iter().skip(1) {
        let asked = toggles
            .iter()
            .any(|g| g.at_ns <= *at && *at <= g.at_ns + 1_500_000_000);
        println!(
            "  {:6.2} s: HID {}, session {}{}",
            t(*at),
            word(*hid),
            word(*session),
            if asked { ", asked" } else { ", UNASKED" }
        );
    }
    println!("\nShift + Caps Lock, by hand:");
    for g in &toggles {
        println!("  {:6.2} s: caps lock was {}", t(g.at_ns), word(g.before.0));
        for (way, set, (hid, session)) in &g.tries {
            let set = match set {
                Ok(()) => "accepted".to_string(),
                Err(e) => format!("refused: {e}"),
            };
            println!(
                "      {way}: {set}; then HID {}, session {}",
                word(*hid),
                word(*session)
            );
        }
    }
    if toggles.is_empty() {
        println!("  none");
    }
    match typed {
        Ok(n) => println!("\ncharacters that reached our window: {n} (not recorded)"),
        Err(e) => println!("\ncharacters that reached our window: unknown ({e})"),
    }
    println!(
        "mapping now: {}",
        hid::current().map_or_else(|e| e, |m| m.to_string())
    );
    // The run's numbers are printed either way; the command fails unless
    // the mapping is known to be back.
    match restored {
        Ok(Some(what)) => {
            println!("{what}");
            Ok(())
        }
        Ok(None) => Err(
            "the run's original was gone before the end, which is wrong; \
             check the mapping above, and run: mac-keys unmap"
                .into(),
        ),
        Err(e) => Err(format!(
            "COULDN'T PUT THE MAPPING BACK: {e}; run: mac-keys unmap"
        )),
    }
}

/// Presses `n` keys of the home row at the HID level.
fn press(n: usize) {
    for i in 0..n {
        let code = [0x00, 0x01, 0x02, 0x03][i % 4];
        for down in [true, false] {
            if let Some(e) = CGEvent::new_keyboard_event(None, code, down) {
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&e));
            }
        }
        sleep(Duration::from_millis(2));
    }
}

fn inject(count: usize) -> Result<(), String> {
    needs_trust()?;
    ui::on_main(ui::open_text)?;
    sleep(Duration::from_millis(800));
    if !ui::on_main(ui::text_has_keyboard)? {
        ui::on_main(ui::close_text)?;
        return Err("our text window didn't get the keyboard, so nothing was injected".into());
    }
    let running = tap::start(Mode::Forced, 50, iso())?;
    let start = Instant::now();
    let mut sent = 0;
    while sent < count {
        if !ui::on_main(ui::text_has_keyboard)? {
            println!("our window lost the keyboard after {sent} keys; stopped");
            break;
        }
        let batch = 50.min(count - sent);
        press(batch);
        sent += batch;
        sleep(Duration::from_millis(30));
        // If the tap isn't swallowing, stop before many keys go anywhere.
        let swallowed = running.shared.log.lock().map(|l| l.swallowed).unwrap_or(0);
        if sent == batch && swallowed == 0 {
            println!("nothing swallowed after the first {batch} keys; stopped");
            break;
        }
    }
    sleep(Duration::from_millis(300));
    let leaked = ui::on_main(ui::text_length)?;
    println!(
        "grabbed: {sent} keys injected in {:.1} s, {leaked} characters reached the window",
        start.elapsed().as_secs_f64()
    );
    // The control: the same with the grab over.
    running.shared.grabbed.store(false, Ordering::Release);
    let control = 20;
    if ui::on_main(ui::text_has_keyboard)? {
        press(control);
        sleep(Duration::from_millis(300));
        let got = ui::on_main(ui::text_length)? - leaked;
        println!("not grabbed: {control} keys injected, {got} characters reached the window");
    } else {
        println!("not grabbed: skipped, our window had lost the keyboard");
    }
    running.stop();
    let shared = running.join()?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();
    summary(&log);
    sleep(Duration::from_millis(200));
    println!("keys still down by the system's count: {:?}", tap::stuck());
    ui::on_main(ui::close_text)?;
    Ok(())
}

fn slow(seconds: u64) -> Result<(), String> {
    needs_trust()?;
    let shared = tap::start(Mode::Slow, seconds, iso())?.join()?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();
    summary(&log);
    if log.disabled.is_empty() {
        println!("macOS never disabled the tap");
    } else {
        println!(
            "after switching it on again: {} events arrived",
            log.after_enable
        );
    }
    Ok(())
}

fn secure(seconds: u64) -> Result<(), String> {
    needs_trust()?;
    let shared = tap::start(Mode::Secure, seconds, iso())?.join()?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();
    summary(&log);
    println!(
        "events with secure input on: {}, off: {}",
        log.secure_on, log.secure_off
    );
    Ok(())
}

/// Which codes the two keys that ISO and ANSI keyboards swap send. The keys
/// go to a text window of ours, and a passing tap keeps the code of those
/// two keys only; every other key is counted, never recorded.
fn swap(seconds: u64) -> Result<(), String> {
    needs_trust()?;
    let before = ui::on_main(|_| (carbon::keyboard_type(), carbon::keyboard_kind()))?;
    ui::on_main(ui::open_text)?;
    sleep(Duration::from_millis(800));
    if !ui::on_main(ui::text_has_keyboard)? {
        println!("note: our text window doesn't have the keyboard; click into it first");
    }
    let start = clock::now_ns();
    println!(
        "listening for {} s: press the key left of 1 a few times, then the key left of Z \
         a few times, then Esc",
        seconds.clamp(1, tap::MOST_SECONDS)
    );
    let shared = tap::start(Mode::Swap, seconds, false)?.join()?;
    ui::on_main(ui::close_text)?;
    let log = shared
        .log
        .lock()
        .map_err(|_| "the log is poisoned")?
        .clone();
    let types: Vec<i64> = log.keyboard_types.iter().map(|(k, _)| *k).collect();
    // The input source calls abort off the main thread.
    let (after, glyphs, kinds) = ui::on_main(move |_| {
        let glyphs =
            Layout::current().map(|l| (l.glyph(keymap::ISO_SECTION), l.glyph(keymap::ANSI_GRAVE)));
        let kinds: Vec<(i64, String)> = types
            .iter()
            .map(|&t| (t, carbon::layout_kind(t as i16)))
            .collect();
        (
            (carbon::keyboard_type(), carbon::keyboard_kind()),
            glyphs,
            kinds,
        )
    })?;
    println!(
        "keyboard last typed on (LMGetKbdType), before: type {} ({:?}); after: type {} ({:?})",
        before.0, before.1, after.0, after.1
    );
    for (t, n) in &log.keyboard_types {
        let kind = kinds
            .iter()
            .find(|(k, _)| k == t)
            .map_or("?", |(_, s)| s.as_str());
        println!("key-downs whose event says keyboard type {t} ({kind:?}): {n}");
    }
    let (section, grave) = glyphs.unwrap_or_default();
    let name = |code: u16| {
        if code == keymap::ISO_SECTION {
            format!("0x0A kVK_ISO_Section, which shows {section:?}")
        } else {
            format!("0x32 kVK_ANSI_Grave, which shows {grave:?}")
        }
    };
    println!("\nthe two keys, in the order pressed:");
    for (at, code, keyboard) in &log.swap {
        println!(
            "  {:6.2} s  {}  (keyboard type {keyboard})",
            at.saturating_sub(start) as f64 / 1e9,
            name(*code)
        );
    }
    if log.swap.is_empty() {
        println!("  none");
    }
    println!(
        "other key-downs, Esc included: {} (not recorded)",
        log.other_downs
    );
    Ok(())
}

/// M3 step 2: hootkey-input's own tap (`hootkey_input::mac`), by hand, with
/// ⌘⇧Space. Two label keys or Esc end a grab, as the engine would. Records
/// what kind each event was, never which key.
fn crate_grab(seconds: u64) -> Result<(), String> {
    use std::sync::mpsc::{RecvTimeoutError, channel};

    use hootkey_core::{DEFAULT_ALPHABET, PhysicalKey, Timestamp};
    use hootkey_input::mac::{self, MacKeyboard, MacLayout};
    use hootkey_input::{HookEvent, Hotkey, KeyboardGrab, KeyboardLayout};

    needs_trust()?;
    let seconds = seconds.clamp(1, tap::MOST_SECONDS);
    tap::spawn_watchdog(seconds)?;
    let mut keyboard = ui::on_main(|_| MacKeyboard::new())?.map_err(|e| e.to_string())?;
    let (tx, rx) = channel();
    keyboard
        .start(Hotkey::CMD_SHIFT_SPACE, tx)
        .map_err(|e| e.to_string())?;
    println!("hootkey-input's tap, for {seconds} s: press ⌘⇧Space, then two letters or Esc");
    let start = Instant::now();
    let mut timeline: Vec<(f64, String)> = Vec::new();
    let mut hotkey_us = Vec::new();
    let mut labels_in_grab = 0;
    let mut glyphs = None;
    let mut secure = mac::secure_input();
    while start.elapsed() < Duration::from_secs(seconds) {
        let event = rx.recv_timeout(Duration::from_millis(100));
        let t = start.elapsed().as_secs_f64();
        match event {
            Ok(HookEvent::Hotkey { at }) => {
                hotkey_us.push(Timestamp::now().duration_since(at).as_secs_f64() * 1e6);
                labels_in_grab = 0;
                timeline.push((t, "HOTKEY, grabbed".into()));
                if glyphs.is_none() {
                    let last = keyboard.last_keyboard();
                    glyphs = Some(ui::on_main(move |_| {
                        MacLayout::new(last).map(|mut layout| {
                            layout.refresh();
                            let shown: String = DEFAULT_ALPHABET
                                .iter()
                                .map(|&k| layout.label(k).unwrap_or('?'))
                                .flat_map(char::to_uppercase)
                                .collect();
                            format!("{shown} ({layout:?})")
                        })
                    })?);
                }
            }
            Ok(HookEvent::Key(k)) => {
                labels_in_grab += 1;
                let what = if k.key == PhysicalKey::Escape {
                    "Esc"
                } else {
                    "label key"
                };
                timeline.push((t, format!("{what}, modifiers {:?}", k.modifiers)));
                if k.key == PhysicalKey::Escape || labels_in_grab == 2 {
                    keyboard.set_grabbed(false);
                    timeline.push((t, "released".into()));
                }
            }
            // Nothing here reports the mouse.
            Ok(HookEvent::Mouse { .. }) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if mac::secure_input() != secure {
            secure = !secure;
            timeline.push((
                t,
                format!("secure input {}", if secure { "on" } else { "off" }),
            ));
        }
    }
    let state = keyboard.state();
    let reenabled = keyboard.reenabled();
    keyboard.stop();
    sleep(Duration::from_millis(200));
    println!("timeline (no key identities):");
    for (t, what) in &timeline {
        println!("  {t:7.3} s  {what}");
    }
    let hotkeys = timeline
        .iter()
        .filter(|(_, w)| w.starts_with("HOTKEY"))
        .count();
    println!("hotkeys {hotkeys}; hotkey to here, µs: {hotkey_us:.0?}");
    match glyphs {
        Some(Ok(g)) => println!("the alphabet shows {g}"),
        Some(Err(e)) => println!("layout: {e}"),
        None => println!("layout: not read, no hotkey"),
    }
    println!("tap: {state:?} before stopping, switched on again {reenabled} times");
    println!(
        "keys still down by the system's count: {:?}",
        mac::keys_down()
    );
    Ok(())
}

/// M3 step 2: `inject` again with hootkey-input's own tap, grabbed from the
/// start: `count` injected keys, then 20 with the grab off as the control.
fn crate_inject(count: usize) -> Result<(), String> {
    use std::sync::mpsc::channel;

    use hootkey_input::mac::{self, MacKeyboard};
    use hootkey_input::{Hotkey, KeyboardGrab};

    needs_trust()?;
    tap::spawn_watchdog(50)?;
    ui::on_main(ui::open_text)?;
    sleep(Duration::from_millis(800));
    if !ui::on_main(ui::text_has_keyboard)? {
        ui::on_main(ui::close_text)?;
        return Err("our text window didn't get the keyboard, so nothing was injected".into());
    }
    let mut keyboard = ui::on_main(|_| MacKeyboard::new())?.map_err(|e| e.to_string())?;
    let (tx, rx) = channel();
    keyboard
        .start(Hotkey::CMD_SHIFT_SPACE, tx)
        .map_err(|e| e.to_string())?;
    keyboard.set_grabbed(true);
    let start = Instant::now();
    let mut sent = 0;
    while sent < count && start.elapsed() < Duration::from_secs(40) {
        if !ui::on_main(ui::text_has_keyboard)? {
            println!("our window lost the keyboard after {sent} keys; stopped");
            break;
        }
        let batch = 50.min(count - sent);
        press(batch);
        sent += batch;
        sleep(Duration::from_millis(30));
        // If nothing is swallowed, stop before many keys go anywhere.
        if sent == batch && ui::on_main(ui::text_length)? > 0 {
            println!("keys reached the window after the first {batch}; stopped");
            break;
        }
    }
    sleep(Duration::from_millis(300));
    let leaked = ui::on_main(ui::text_length)?;
    let reported = rx.try_iter().count();
    println!(
        "grabbed: {sent} keys injected in {:.1} s, {leaked} characters reached the window, \
         {reported} key-downs reported",
        start.elapsed().as_secs_f64()
    );
    keyboard.set_grabbed(false);
    let control = 20;
    if ui::on_main(ui::text_has_keyboard)? {
        press(control);
        sleep(Duration::from_millis(300));
        let got = ui::on_main(ui::text_length)? - leaked;
        println!("not grabbed: {control} keys injected, {got} characters reached the window");
    } else {
        println!("not grabbed: skipped, our window had lost the keyboard");
    }
    let state = keyboard.state();
    keyboard.stop();
    sleep(Duration::from_millis(200));
    println!(
        "tap: {state:?} before stopping, switched on again {} times",
        keyboard.reenabled()
    );
    println!(
        "keys still down by the system's count: {:?}",
        mac::keys_down()
    );
    ui::on_main(ui::close_text)?;
    Ok(())
}
