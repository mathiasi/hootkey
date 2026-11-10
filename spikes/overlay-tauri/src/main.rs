// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike A, candidate 1: a Tauri v2 webview overlay per monitor, timed with
//! the same hook, driver, observer and report as the native overlay.
//!
//!   overlay-tauri run   [options] [--triggers 200] [--first-delay 2]
//!   overlay-tauri idle  [options] [--seconds 60]
//!   overlay-tauri check click-through|menus [options] [--notepad]
//!
//!   options: [--show tauri|win32|always-visible] [--hints 300] [--monitors all|DISPLAY5,DISPLAY1]
//!
//! `--show` picks how a trigger becomes visible:
//!   tauri           1a: Tauri's `show()` / `hide()`
//!   win32           1b: our own `ShowWindow(SW_SHOWNOACTIVATE)` / `SW_HIDE` on Tauri's HWND
//!   always-visible  1c: the window is shown once; a trigger only changes the page
//!
//! Each trigger sends the hints in one `eval`, then shows the window. t1 is
//! when the page's `requestAnimationFrame` after the update reaches Rust.

use std::process::ExitCode;

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("overlay-tauri needs Windows");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn main() -> ExitCode {
    match win::main() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
mod win {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::{Duration, Instant};

    use overlay_latency::checks;
    use overlay_latency::common::{self, Monitor};
    use overlay_latency::harness::{self, Stamp};
    use overlay_latency::input::{self, WM_APP_DONE, WM_APP_SHOW};
    use tauri::webview::PageLoadEvent;
    use tauri::{PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowRect, KillTimer, MSG,
        SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer, SetWindowPos,
        ShowWindow, TranslateMessage, WM_TIMER,
    };

    const USAGE: &str = "usage: overlay-tauri run   [options] [--triggers N] [--first-delay SECS]
       overlay-tauri idle  [options] [--seconds N]
       overlay-tauri check click-through|menus [options] [--notepad]
options: [--show tauri|win32|always-visible] [--hints N] [--monitors all|DISPLAYa,DISPLAYb]";

    #[derive(Debug)]
    enum Task {
        Run,
        Idle(u64),
        Check(String),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ShowMode {
        Tauri,
        Win32,
        AlwaysVisible,
    }

    impl ShowMode {
        fn name(self) -> &'static str {
            match self {
                Self::Tauri => "tauri-show",
                Self::Win32 => "win32-show",
                Self::AlwaysVisible => "always-visible",
            }
        }
    }

    #[derive(Debug)]
    struct Opts {
        task: Task,
        show: ShowMode,
        triggers: u64,
        first_delay: Duration,
        hints: usize,
        monitors: String,
        notepad: bool,
    }

    fn parse() -> Result<Opts, String> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let (task, rest) = match args.first().map(String::as_str) {
            Some("run") => (Task::Run, &args[1..]),
            Some("idle") => (Task::Idle(60), &args[1..]),
            Some("check") => (
                Task::Check(args.get(1).cloned().unwrap_or_default()),
                args.get(2..).ok_or(format!("check needs a name\n{USAGE}"))?,
            ),
            _ => return Err(USAGE.into()),
        };
        let mut opts = Opts {
            task,
            show: ShowMode::Win32,
            triggers: 200,
            first_delay: Duration::from_secs(2),
            hints: 300,
            monitors: "all".into(),
            notepad: false,
        };
        let mut it = rest.iter();
        while let Some(a) = it.next() {
            if a == "--notepad" {
                opts.notepad = true;
                continue;
            }
            let v = it.next().ok_or(format!("{a} needs a value\n{USAGE}"))?;
            let num = |v: &str| v.parse::<u64>().map_err(|e| format!("{a}: {e}"));
            match (a.as_str(), v.as_str()) {
                ("--show", "tauri") => opts.show = ShowMode::Tauri,
                ("--show", "win32") => opts.show = ShowMode::Win32,
                ("--show", "always-visible") => opts.show = ShowMode::AlwaysVisible,
                ("--triggers", v) => opts.triggers = num(v)?,
                ("--first-delay", v) => opts.first_delay = Duration::from_secs(num(v)?),
                ("--seconds", v) => opts.task = Task::Idle(num(v)?),
                ("--hints", v) => opts.hints = num(v)? as usize,
                ("--monitors", v) => opts.monitors = v.to_string(),
                _ => return Err(format!("bad option {a} {v}\n{USAGE}")),
            }
        }
        Ok(opts)
    }

    /// (trigger, monitor, QPC) for each page's post-update `requestAnimationFrame`.
    static PAINTED: Mutex<Vec<(u64, usize, i64)>> = Mutex::new(Vec::new());
    /// Monitors whose page has run `init`.
    static READY: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    // Async, so the command runs on Tauri's thread pool rather than queueing
    // behind the main thread.
    #[tauri::command]
    async fn painted(trigger: u64, monitor: usize) {
        let t = common::qpc();
        if let Ok(mut v) = PAINTED.lock() {
            v.push((trigger, monitor, t));
        }
    }

    #[tauri::command]
    async fn ready(monitor: usize, dpr: f64, w: f64, h: f64) {
        eprintln!(
            "page {monitor}: devicePixelRatio {dpr}, {w}x{h} CSS px = {:.0}x{:.0} px",
            w * dpr,
            h * dpr
        );
        if let Ok(mut v) = READY.lock() {
            v.push(monitor);
        }
    }

    pub fn main() -> Result<(), String> {
        let opts = parse()?;
        // SAFETY: plain call before any window exists. Tao's own call later
        // fails harmlessly because the awareness is already set.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let monitors = harness::select_monitors(&opts.monitors)?;
        let (loaded_tx, loaded_rx) = channel::<String>();

        let app = tauri::Builder::default()
            .invoke_handler(tauri::generate_handler![painted, ready])
            .setup(move |app| {
                let created = Instant::now();
                let mut overlays = Vec::new();
                for m in &monitors {
                    let tx = loaded_tx.clone();
                    let w = WebviewWindowBuilder::new(
                        app,
                        format!("m{}", m.index),
                        WebviewUrl::App("index.html".into()),
                    )
                    .title("hootkey-overlay-tauri")
                    .transparent(true)
                    .decorations(false)
                    .shadow(false)
                    .resizable(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .no_redirection_bitmap(true)
                    // wry's defaults, plus no colour management: the marker
                    // must reach the screen with its exact sRGB values.
                    .additional_browser_args(
                        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                         --force-color-profile=srgb",
                    )
                    .visible(false)
                    .focused(false)
                    .focusable(false)
                    .on_page_load(move |w, p| {
                        if matches!(p.event(), PageLoadEvent::Finished) {
                            let _ = tx.send(w.label().to_string());
                        }
                    })
                    .build()?;
                    // Builder positions are logical; set physical ones while hidden.
                    w.set_position(PhysicalPosition::new(m.x, m.y))?;
                    w.set_size(PhysicalSize::new(m.w as u32, m.h as u32))?;
                    w.set_ignore_cursor_events(true)?;
                    overlays.push((m.clone(), w));
                }
                eprintln!(
                    "windows created in {:.0} ms",
                    created.elapsed().as_secs_f64() * 1000.0
                );
                let handle = app.handle().clone();
                thread::spawn(move || {
                    let code = match control(&opts, &overlays, &loaded_rx) {
                        Ok(true) => 0,
                        Ok(false) => 2,
                        Err(e) => {
                            eprintln!("{e}");
                            1
                        }
                    };
                    handle.exit(code);
                });
                Ok(())
            })
            .build(tauri::generate_context!())
            .map_err(|e| format!("tauri: {e}"))?;
        app.run(|_, _| {});
        Ok(())
    }

    /// Checks the window covers `m` exactly, and fixes it if a DPI change moved it.
    fn place(hwnd: HWND, m: &Monitor) -> Result<(), String> {
        let mut r = RECT::default();
        // SAFETY: valid HWND and out-pointer.
        unsafe { GetWindowRect(hwnd, &mut r) }.map_err(|e| format!("GetWindowRect: {e}"))?;
        let want = (m.x, m.y, m.x + m.w, m.y + m.h);
        if (r.left, r.top, r.right, r.bottom) != want {
            eprintln!(
                "{}: window at ({}, {})-({}, {}), moving it to {want:?}",
                m.name, r.left, r.top, r.right, r.bottom
            );
            // SAFETY: valid HWND; no activation or z-order change.
            unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    m.x,
                    m.y,
                    m.w,
                    m.h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            }
            .map_err(|e| format!("SetWindowPos: {e}"))?;
        }
        Ok(())
    }

    struct Overlay<'a> {
        m: &'a Monitor,
        w: &'a WebviewWindow,
        hwnd: HWND,
    }

    /// Sends the hints for `trigger` in one eval, then shows the window as
    /// `mode` says. Returns when the eval was sent (QPC).
    fn show(o: &Overlay, mode: ShowMode, hints: usize, trigger: u64) -> Result<i64, String> {
        let started = common::qpc();
        let [b, g, r, _] = common::marker_bgra(trigger);
        let list: Vec<serde_json::Value> = common::hints(o.m, hints, trigger)
            .into_iter()
            .map(|h| serde_json::json!([h.x, h.y, h.label]))
            .collect();
        o.w.eval(format!(
            "show({trigger}, 'rgb({r}, {g}, {b})', {})",
            serde_json::Value::Array(list)
        ))
        .map_err(|e| format!("eval on {}: {e}", o.m.name))?;
        match mode {
            ShowMode::Tauri => o.w.show().map_err(|e| format!("show: {e}"))?,
            // SAFETY: Tauri's window; SW_SHOWNOACTIVATE never takes focus.
            ShowMode::Win32 => drop(unsafe { ShowWindow(o.hwnd, SW_SHOWNOACTIVATE) }),
            ShowMode::AlwaysVisible => {}
        }
        Ok(started)
    }

    fn hide(o: &Overlay, mode: ShowMode) {
        let _ = o.w.eval("hide()");
        match mode {
            ShowMode::Tauri => drop(o.w.hide()),
            // SAFETY: Tauri's window.
            ShowMode::Win32 => drop(unsafe { ShowWindow(o.hwnd, SW_HIDE) }),
            ShowMode::AlwaysVisible => {}
        }
    }

    /// The overlays as the shared checks drive them.
    struct TauriSet<'a> {
        overlays: &'a [Overlay<'a>],
        mode: ShowMode,
        hints: usize,
    }

    impl checks::Overlays for TauriSet<'_> {
        fn show(&mut self, trigger: u64) -> Result<(), String> {
            for o in self.overlays {
                show(o, self.mode, self.hints, trigger)?;
            }
            Ok(())
        }

        fn hide(&mut self) {
            for o in self.overlays {
                hide(o, self.mode);
            }
        }
    }

    /// Ok(false) when a check ran and failed.
    fn control(
        opts: &Opts,
        windows: &[(Monitor, WebviewWindow)],
        loaded: &Receiver<String>,
    ) -> Result<bool, String> {
        for _ in windows {
            loaded
                .recv_timeout(Duration::from_secs(30))
                .map_err(|_| "a page did not load within 30 s".to_string())?;
        }
        let mut overlays = Vec::new();
        for (m, w) in windows {
            let hwnd = w.hwnd().map_err(|e| format!("hwnd: {e}"))?;
            place(hwnd, m)?;
            w.eval(format!("init({}, {}, {})", m.scale, m.index, opts.hints))
                .map_err(|e| format!("init on {}: {e}", m.name))?;
            overlays.push(Overlay { m, w, hwnd });
        }
        let waited = Instant::now();
        while READY.lock().map_or(0, |v| v.len()) < overlays.len() {
            if waited.elapsed() > Duration::from_secs(30) {
                return Err("a page did not run init within 30 s".into());
            }
            thread::sleep(Duration::from_millis(20));
        }

        // Prewarm, as the native overlay's --prewarm: one full show and hide,
        // which also uses up Tauri's protected first show.
        for o in &overlays {
            show(o, opts.show, opts.hints, 0)?;
        }
        thread::sleep(Duration::from_millis(300));
        for o in &overlays {
            hide(o, opts.show);
        }
        if opts.show == ShowMode::AlwaysVisible {
            for o in &overlays {
                // SAFETY: Tauri's window; shown once, never activated.
                let _ = unsafe { ShowWindow(o.hwnd, SW_SHOWNOACTIVATE) };
            }
        }
        thread::sleep(Duration::from_millis(500));
        for o in &overlays {
            place(o.hwnd, o.m)?;
        }

        let monitors: Vec<Monitor> = windows.iter().map(|(m, _)| m.clone()).collect();
        match &opts.task {
            Task::Run => {}
            Task::Idle(seconds) => {
                eprintln!("tauri {} idle for {seconds} s", opts.show.name());
                thread::sleep(Duration::from_secs(*seconds));
                return Ok(true);
            }
            Task::Check(which) => {
                harness::print_monitors(&monitors);
                eprintln!("tauri {}", opts.show.name());
                let mut set = TauriSet {
                    overlays: &overlays,
                    mode: opts.show,
                    hints: opts.hints,
                };
                return match which.as_str() {
                    "click-through" => checks::click_through(&monitors, &mut set),
                    "menus" => checks::menus(
                        &monitors,
                        &mut set,
                        opts.notepad,
                        std::path::Path::new("spikes/overlay-latency/checks/select.html"),
                    ),
                    _ => Err(format!("unknown check {which}\n{USAGE}")),
                };
            }
        }
        let ctrl = harness::control_window()?;
        let observers = harness::spawn_observers(&monitors)?;
        harness::print_monitors(&monitors);
        let variant = opts.show.name();
        eprintln!(
            "tauri {variant}, {} triggers, {} hints per monitor",
            opts.triggers, opts.hints
        );

        let _hook = input::spawn_hook(ctrl);
        let _driver = input::spawn_driver(ctrl, opts.triggers, opts.first_delay);

        let mut t0s: Vec<i64> = Vec::new();
        let mut sent: Vec<(u64, usize, i64)> = Vec::new();
        let mut fg_before = Vec::new();
        let mut focus_changed: Vec<bool> = Vec::new();
        let mut msg = MSG::default();
        // SAFETY: this thread's message loop, for the control window made above.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.hwnd == ctrl && msg.message == WM_APP_SHOW {
                    let trigger = t0s.len() as u64 + 1;
                    t0s.push(msg.lParam.0 as i64);
                    fg_before.push(GetForegroundWindow());
                    for o in &overlays {
                        sent.push((trigger, o.m.index, show(o, opts.show, opts.hints, trigger)?));
                    }
                    SetTimer(Some(ctrl), 1, 200, None);
                    continue;
                }
                if msg.hwnd == ctrl && msg.message == WM_TIMER {
                    let _ = KillTimer(Some(ctrl), 1);
                    focus_changed.push(
                        fg_before
                            .last()
                            .is_some_and(|&b| b != GetForegroundWindow()),
                    );
                    for o in &overlays {
                        hide(o, opts.show);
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
        let painted = PAINTED.lock().map(|v| v.clone()).unwrap_or_default();
        let stamps: Vec<Stamp> = sent
            .iter()
            .filter_map(|&(trigger, monitor, started)| {
                painted
                    .iter()
                    .find(|p| p.0 == trigger && p.1 == monitor)
                    .map(|p| Stamp {
                        trigger,
                        monitor,
                        started,
                        rendered: p.2,
                        shown: p.2,
                    })
            })
            .collect();
        harness::report(
            "tauri",
            &monitors,
            variant,
            opts.hints,
            &t0s,
            &focus_changed,
            &stamps,
            &changes,
        )
        .map(|()| true)
    }
}
