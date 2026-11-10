// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs one measurement: creates the overlays, the observers, the hook and
//! the driver, then reports t1/t2 per monitor.

use std::fs::{self, File};
use std::io::Write;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetMessageW,
    HWND_MESSAGE, KillTimer, MSG, PostThreadMessageW, RegisterClassW, SetTimer, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_QUIT, WM_TIMER, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::common::{self, Monitor};
use crate::input::{self, WM_APP_DONE, WM_APP_HIDE, WM_APP_SHOW};
use crate::native::NativeOverlay;
use crate::observer::{self, Change, Shows};

#[derive(Debug)]
pub struct Options {
    pub triggers: u64,
    pub hints: usize,
    pub monitors: String,
    /// Draw one hidden frame per overlay at startup.
    pub prewarm: bool,
    /// One UI thread per overlay, rendering in parallel, instead of one for all.
    pub per_monitor: bool,
    /// Prebuilt DirectWrite layouts per label instead of DrawText per hint.
    pub layouts: bool,
    pub order: Order,
    /// Turn off DWM's show/hide animation for the overlay windows.
    pub no_transitions: bool,
}

/// How a hotkey press turns into hints on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Draw and present while hidden, then `ShowWindow`.
    RenderShow,
    /// `ShowWindow`, then draw and present.
    ShowRender,
    /// The window is never hidden: present the hints, and present an empty
    /// frame to "hide" them.
    AlwaysVisible,
}

impl Order {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "render-show" => Self::RenderShow,
            "show-render" => Self::ShowRender,
            "always-visible" => Self::AlwaysVisible,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::RenderShow => "render-show",
            Self::ShowRender => "show-render",
            Self::AlwaysVisible => "always-visible",
        }
    }
}

impl Options {
    fn variant(&self) -> String {
        format!(
            "{}-{}-{}-{}{}",
            self.order.name(),
            if self.per_monitor {
                "per-monitor"
            } else {
                "single"
            },
            if self.layouts { "layouts" } else { "drawtext" },
            if self.prewarm { "prewarm" } else { "cold" },
            if self.no_transitions {
                "-notransitions"
            } else {
                ""
            },
        )
    }
}

/// When each overlay started rendering, finished, and was shown (QPC).
#[derive(Clone, Copy, Debug)]
pub struct Stamp {
    pub trigger: u64,
    pub monitor: usize,
    pub started: i64,
    pub rendered: i64,
    pub shown: i64,
}

fn show_one(
    o: &NativeOverlay,
    m: &Monitor,
    hints: usize,
    trigger: u64,
    order: Order,
) -> Result<Stamp, String> {
    let started = common::qpc();
    let draw = || {
        o.render(&common::hints(m, hints, trigger), trigger)
            .map_err(|e| format!("render on {}: {e}", m.name))
    };
    if order == Order::ShowRender {
        o.show();
    }
    draw()?;
    let rendered = common::qpc();
    if order == Order::RenderShow {
        o.show();
    }
    Ok(Stamp {
        trigger,
        monitor: m.index,
        started,
        rendered,
        shown: common::qpc(),
    })
}

fn hide_one(o: &NativeOverlay, order: Order) {
    if order == Order::AlwaysVisible {
        let _ = o.clear();
    } else {
        o.hide();
    }
}

/// After creation: prewarm if asked, and for `always-visible` show the
/// (empty) overlay once and leave it up.
fn prepare(o: &NativeOverlay, m: &Monitor, hints: usize, prewarm: bool, order: Order) {
    if prewarm {
        let _ = o.render(&common::hints(m, hints, 0), 0);
    }
    if order == Order::AlwaysVisible {
        let _ = o.clear();
        o.show();
    }
}

/// `--threads per-monitor`: the overlay lives on its own thread with its own
/// message loop. Returns that thread's id once the overlay exists.
fn spawn_overlay_thread(
    m: Monitor,
    opts: &Options,
    stamps: Sender<Stamp>,
) -> Result<(u32, thread::JoinHandle<()>), String> {
    let (ready_tx, ready_rx) = channel();
    let (hints, prewarm, layouts, order, no_tr) = (
        opts.hints,
        opts.prewarm,
        opts.layouts,
        opts.order,
        opts.no_transitions,
    );
    let handle = thread::spawn(move || {
        let o = match NativeOverlay::new(&m, layouts, no_tr) {
            Ok(o) => o,
            Err(e) => return drop(ready_tx.send(Err(format!("overlay on {}: {e}", m.name)))),
        };
        prepare(&o, &m, hints, prewarm, order);
        // SAFETY: plain query; the window above already gave this thread a queue.
        let _ = ready_tx.send(Ok(unsafe { GetCurrentThreadId() }));
        let mut msg = MSG::default();
        // SAFETY: this thread's message loop.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                match msg.message {
                    WM_APP_SHOW => {
                        if let Ok(s) = show_one(&o, &m, hints, msg.wParam.0 as u64, order) {
                            let _ = stamps.send(s);
                        }
                    }
                    WM_APP_HIDE => hide_one(&o, order),
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    });
    let tid = ready_rx
        .recv()
        .map_err(|_| "overlay thread died".to_string())??;
    Ok((tid, handle))
}

unsafe extern "system" fn ctrl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: forwarding unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// The monitors `spec` names: `all`, or a comma list of name suffixes such
/// as `DISPLAY5,DISPLAY1`.
pub fn select_monitors(spec: &str) -> Result<Vec<Monitor>, String> {
    let monitors: Vec<Monitor> = common::monitors()
        .map_err(|e| format!("monitors: {e}"))?
        .into_iter()
        .filter(|m| {
            spec == "all"
                || spec.split(',').any(|w| {
                    m.name
                        .to_ascii_uppercase()
                        .ends_with(&w.to_ascii_uppercase())
                })
        })
        .collect();
    if monitors.is_empty() {
        return Err(format!("no monitor matches {spec}"));
    }
    Ok(monitors)
}

/// A message-only window on the calling thread, for the hook and the driver
/// to post to. The caller's message loop must run on this thread.
pub fn control_window() -> Result<HWND, String> {
    // SAFETY: registering a class and creating a message-only window with valid arguments.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(ctrl_proc),
            hInstance: module.into(),
            lpszClassName: w!("HootkeySpikeACtrl"),
            ..Default::default()
        });
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("HootkeySpikeACtrl"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| format!("control window: {e}"))
    }
}

/// The running observers, one per monitor.
pub struct Observers {
    threads: Vec<(Sender<observer::Cmd>, thread::JoinHandle<()>)>,
    changes: std::sync::mpsc::Receiver<Change>,
}

/// Starts one observer per monitor and waits until each has its duplication.
pub fn spawn_observers(monitors: &[Monitor]) -> Result<Observers, String> {
    let (seen_tx, seen_rx) = channel::<Change>();
    let mut threads = Vec::new();
    for m in monitors {
        let (cmd_tx, cmd_rx) = channel();
        let (ready_tx, ready_rx) = channel();
        let handle = observer::spawn(m.clone(), cmd_rx, seen_tx.clone(), ready_tx);
        ready_rx.recv().map_err(|_| "observer died".to_string())??;
        threads.push((cmd_tx, handle));
    }
    Ok(Observers {
        threads,
        changes: seen_rx,
    })
}

impl Observers {
    /// Lets the last frames arrive, stops the observers and returns every change.
    pub fn finish(self) -> Vec<Change> {
        thread::sleep(Duration::from_millis(300));
        for (tx, h) in self.threads {
            let _ = tx.send(observer::Cmd::Stop);
            let _ = h.join();
        }
        self.changes.try_iter().collect()
    }
}

pub fn print_monitors(monitors: &[Monitor]) {
    for m in monitors {
        eprintln!(
            "{} {}x{} at ({}, {}), {:.0}% on {}",
            m.name,
            m.w,
            m.h,
            m.x,
            m.y,
            m.scale * 100.0,
            m.adapter
        );
    }
}

pub fn run(opts: &Options) -> Result<(), String> {
    // SAFETY: plain call, before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let monitors = select_monitors(&opts.monitors)?;
    let ctrl = control_window()?;

    let created = Instant::now();
    let (stamp_tx, stamp_rx) = channel::<Stamp>();
    let mut local: Vec<NativeOverlay> = Vec::new();
    let mut threads: Vec<(u32, thread::JoinHandle<()>)> = Vec::new();
    if opts.per_monitor {
        for m in &monitors {
            threads.push(spawn_overlay_thread(m.clone(), opts, stamp_tx.clone())?);
        }
    } else {
        for m in &monitors {
            let o = NativeOverlay::new(m, opts.layouts, opts.no_transitions)
                .map_err(|e| format!("overlay on {}: {e}", m.name))?;
            prepare(&o, m, opts.hints, opts.prewarm, opts.order);
            local.push(o);
        }
    }
    eprintln!(
        "overlays ready in {:.0} ms",
        created.elapsed().as_secs_f64() * 1000.0
    );

    let observers = spawn_observers(&monitors)?;
    print_monitors(&monitors);
    let variant = opts.variant();
    eprintln!(
        "native {variant}, {} triggers, {} hints per monitor",
        opts.triggers, opts.hints
    );

    let _hook = input::spawn_hook(ctrl);
    let _driver = input::spawn_driver(ctrl, opts.triggers);

    // Per trigger: t0, and the foreground window when the hints went up.
    let mut t0s: Vec<i64> = Vec::new();
    let mut fg_before = Vec::new();
    let mut focus_changed: Vec<bool> = Vec::new();
    let mut msg = MSG::default();
    // SAFETY: the standard message loop for this thread's windows.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd == ctrl && msg.message == WM_APP_SHOW {
                let trigger = t0s.len() as u64 + 1;
                t0s.push(msg.lParam.0 as i64);
                fg_before.push(GetForegroundWindow());
                for (o, m) in local.iter().zip(&monitors) {
                    let _ = stamp_tx.send(show_one(o, m, opts.hints, trigger, opts.order)?);
                }
                for (tid, _) in &threads {
                    let _ =
                        PostThreadMessageW(*tid, WM_APP_SHOW, WPARAM(trigger as usize), LPARAM(0));
                }
                SetTimer(Some(ctrl), 1, 200, None);
                continue;
            }
            if msg.hwnd == ctrl && msg.message == WM_TIMER {
                let _ = KillTimer(Some(ctrl), 1);
                // Whatever had focus when the hints went up must still have it.
                focus_changed.push(
                    fg_before
                        .last()
                        .is_some_and(|&b| b != GetForegroundWindow()),
                );
                for o in &local {
                    hide_one(o, opts.order);
                }
                for (tid, _) in &threads {
                    let _ = PostThreadMessageW(*tid, WM_APP_HIDE, WPARAM(0), LPARAM(0));
                }
                continue;
            }
            if msg.hwnd == ctrl && msg.message == WM_APP_DONE {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let changes = observers.finish();
    for (tid, h) in threads {
        // SAFETY: ends that thread's message loop.
        let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
        let _ = h.join();
    }
    drop(stamp_tx);
    let stamps: Vec<Stamp> = stamp_rx.try_iter().collect();
    report(
        "native",
        &monitors,
        &variant,
        opts.hints,
        &t0s,
        &focus_changed,
        &stamps,
        &changes,
    )
}

/// Prints the per-monitor table and writes one JSON line per trigger and
/// monitor to `spikes/overlay-latency/logs/{renderer}-{variant}-{hints}-{time}.jsonl`.
#[allow(clippy::too_many_arguments)]
pub fn report(
    renderer: &str,
    monitors: &[Monitor],
    variant: &str,
    hints: usize,
    t0s: &[i64],
    focus_changed: &[bool],
    stamps: &[Stamp],
    changes: &[Change],
) -> Result<(), String> {
    let ms = |ticks: i64| ticks as f64 * 1000.0 / common::qpc_freq() as f64;
    let dir = std::path::Path::new("spikes/overlay-latency/logs");
    let _ = fs::create_dir_all(dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("{renderer}-{variant}-{hints}-{stamp}.jsonl"));
    let mut log = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;

    let pct = |v: &mut Vec<f64>, p: f64| -> String {
        if v.is_empty() {
            return "–".into();
        }
        v.sort_by(f64::total_cmp);
        format!(
            "{:.1} ms",
            v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1]
        )
    };

    println!(
        "\n### {renderer} {variant}, {hints} hints per monitor, {} triggers\n",
        t0s.len()
    );
    println!("Trigger 1 is reported on its own (cold); the percentiles cover the rest.");
    println!(
        "Stale first: the first marker change after t0 showed the previous trigger's colour.\n"
    );
    println!(
        "| Monitor | Render p50 | t1 p50 | t1 p95 | t2 p50 | t2 p95 | t2 max | Trigger 1 t2 | Missed | Stale first | Focus changed |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut misses = Vec::new();
    for m in monitors {
        let (mut render, mut t1s, mut t2s) = (Vec::new(), Vec::new(), Vec::new());
        let (mut first, mut missed, mut stale) = (None, 0, 0);
        for (n, &t0) in t0s.iter().enumerate() {
            let trigger = n as u64 + 1;
            let st = stamps
                .iter()
                .find(|s| s.trigger == trigger && s.monitor == m.index);
            // This trigger's window: from its hotkey to the next one.
            let next = t0s.get(n + 1).copied().unwrap_or(i64::MAX);
            let window: Vec<&Change> = changes
                .iter()
                .filter(|c| c.monitor == m.index && c.present_qpc >= t0 && c.present_qpc < next)
                .collect();
            let want = Shows::Marker(trigger % 2);
            let t1 = st.map(|s| ms(s.shown - t0));
            let t2 = window
                .iter()
                .find(|c| c.shows == want)
                .map(|c| ms(c.present_qpc - t0));
            let stale_first = window
                .first()
                .is_some_and(|c| c.shows == Shows::Marker((trigger + 1) % 2));
            let seen_in_window: Vec<String> = window
                .iter()
                .map(|c| format!("{:?}@{:.0}ms", c.shows, ms(c.present_qpc - t0)))
                .collect();
            let line = serde_json::json!({
                "trigger": trigger, "monitor": m.name, "t1_ms": t1, "t2_ms": t2,
                "render_ms": st.map(|s| ms(s.rendered - s.started)),
                "focus_changed": focus_changed.get(n),
                "stale_first": stale_first,
                "changes": seen_in_window,
            });
            let _ = writeln!(log, "{line}");
            if n == 0 {
                first = t2;
                continue;
            }
            stale += usize::from(stale_first);
            if let Some(s) = st {
                render.push(ms(s.rendered - s.started));
            }
            t1s.extend(t1);
            match t2 {
                Some(v) => t2s.push(v),
                None => {
                    missed += 1;
                    misses.push(format!(
                        "{} trigger {trigger} (wanted {want:?}): changes seen {}",
                        m.name,
                        if seen_in_window.is_empty() {
                            "none".to_string()
                        } else {
                            seen_in_window.join(", ")
                        }
                    ));
                }
            }
        }
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            m.name,
            pct(&mut render, 0.50),
            pct(&mut t1s, 0.50),
            pct(&mut t1s, 0.95),
            pct(&mut t2s, 0.50),
            pct(&mut t2s, 0.95),
            pct(&mut t2s, 1.0),
            first.map_or("miss".into(), |v| format!("{v:.1} ms")),
            missed,
            stale,
            focus_changed.iter().filter(|&&c| c).count(),
        );
    }
    for line in misses {
        println!("\n{line}");
    }
    eprintln!("\nlog: {}", path.display());
    Ok(())
}
