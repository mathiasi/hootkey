// SPDX-License-Identifier: GPL-3.0-or-later
//! `run`: the marker overlay, the hook, a tray icon, and the watcher.
//!
//! - A popup is any shown, uncloaked window of another process that is in a
//!   band other than the desktop's, or that `EnumWindows` leaves out. From
//!   300 ms after it appears, and then once a second, the watcher counts
//!   how many of the markers inside it can be seen.
//! - Caps Lock (swallowed) walks every popup, and the foreground window if
//!   it is elevated or its token can't be read, with Hootkey's own query
//!   and "clickable" rule. It logs what would get hints, counts the markers
//!   inside those hints that can be seen, and outlines the hints in green
//!   for 4 s, so they can be checked by eye.
//! - `--walk-popups` also walks each popup once, 700 ms after it appears,
//!   and outlines its hints, as Caps Lock would. For popups that take the
//!   focus (Start, Search, quick settings), when no one is at the keyboard.
//! - Keys are counted per foreground executable and whether it is elevated,
//!   to show whether the hook sees keys over elevated windows at all.
//! - The tray icon logs clicks, to show whether Explorer's messages reach a
//!   uiAccess process. `--allow-messages` lets the quit, tray and
//!   TaskbarCreated messages through UIPI with `ChangeWindowMessageFilterEx`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use hootkey_a11y::clickable::{RawElement, clickable};
use hootkey_a11y::geom::ScreenRect;
use hootkey_a11y::win::inspect::{Com, WalkError, Walker};
use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetForegroundWindow, GetMessageW, IDI_APPLICATION, LoadIconW, MSG, MSGFLT_ALLOW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer, TranslateMessage, WM_APP,
    WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{BOOL, w};

use crate::desk::{self, Desk, Win};
use crate::hook::{self, KEYS, Press};
use crate::launch::{APP_CLASS, WM_APP_QUIT};
use crate::markers;
use crate::overlay::{self, Cmd, Overlay};
use crate::{log, token};

const WM_APP_TRAY: u32 = WM_APP + 3;
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// How long hints stay outlined after Caps Lock.
const OUTLINE: Duration = Duration::from_secs(4);
/// The watcher's pace, and how soon and how often a popup is sampled.
const TICK: Duration = Duration::from_millis(250);
const FIRST_SAMPLE: Duration = Duration::from_millis(300);
const RESAMPLE: Duration = Duration::from_secs(1);
/// With `--walk-popups`: when a popup is walked by itself.
const AUTO_WALK: Duration = Duration::from_millis(700);

unsafe extern "system" fn monitor_cb(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the Vec passed below, alive for the call; `r` is
    // the monitor's rectangle.
    unsafe { (*(data.0 as *mut Vec<RECT>)).push(*r) };
    BOOL(1)
}

fn monitors() -> Vec<RECT> {
    let mut v: Vec<RECT> = Vec::new();
    // SAFETY: the callback only pushes to the Vec, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(monitor_cb), LPARAM((&raw mut v) as isize)) };
    v
}

fn add_tray(hwnd: HWND) -> bool {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        // SAFETY: a stock icon.
        hIcon: unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default(),
        ..Default::default()
    };
    for (d, s) in nid.szTip.iter_mut().zip("Hootkey spike K".encode_utf16()) {
        *d = s;
    }
    // SAFETY: a filled-in NOTIFYICONDATAW for our window.
    unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool()
}

fn remove_tray(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    };
    // SAFETY: as above.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
}

unsafe extern "system" fn app_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_APP_QUIT => {
            log::line("quit_message", json!({}));
            // SAFETY: plain call.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let what = (lparam.0 as u32) & 0xFFFF;
            if [WM_LBUTTONUP, WM_RBUTTONUP, WM_CONTEXTMENU].contains(&what) {
                log::line("tray_click", json!({ "mouse_msg": format!("{what:#x}") }));
            }
            LRESULT(0)
        }
        WM_TIMER => {
            log::line("time_up", json!({}));
            // SAFETY: plain call.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            let ok = add_tray(hwnd);
            log::line("taskbar_created", json!({ "tray_added": ok }));
            LRESULT(0)
        }
        // SAFETY: the default procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn app_window(allow: bool) -> Result<HWND, String> {
    // SAFETY: registering a class and making a hidden window of it; the
    // procedure lives as long as the program.
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| format!("{:#x}", e.code().0))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(app_proc),
            hInstance: module.into(),
            lpszClassName: APP_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            APP_CLASS,
            w!("uiaccess spike app"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW {:#x}", e.code().0))?;
        if allow {
            for m in [WM_APP_QUIT, WM_APP_TRAY, TASKBAR_CREATED.load(Ordering::Relaxed)] {
                let r = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
                log::line(
                    "message_filter",
                    json!({ "msg": format!("{m:#x}"), "ok": r.is_ok() }),
                );
            }
        }
        Ok(hwnd)
    }
}

fn rect_json(r: &RECT) -> Value {
    json!([r.right - r.left, r.bottom - r.top])
}

fn win_json(w: &Win) -> Value {
    json!({
        "exe": w.exe,
        "class": w.class,
        "band": w.band,
        "band_name": w.band.map(desk::band_name),
        "in_enum": w.in_enum,
        "topmost": w.topmost,
        "size": rect_json(&w.rect),
    })
}

fn is_popup(w: &Win, own: u32) -> bool {
    w.pid != own && (w.band.is_some_and(|b| b != 1) || !w.in_enum)
}

/// Elevated, or its token can't be read from here (which, for a process
/// of the same user, means a higher integrity level).
fn maybe_elevated(t: &Value) -> bool {
    t.get("elevated").and_then(Value::as_bool) == Some(true)
        || t.get("token_error").is_some()
        || t.get("open_error").is_some()
}

fn elevation_word(t: &Value) -> &'static str {
    match t.get("elevated").and_then(Value::as_bool) {
        Some(true) => "elevated",
        Some(false) => "not_elevated",
        None => "unreadable",
    }
}

struct Popup {
    win: Win,
    first: Instant,
    last_sample: Option<Instant>,
    last: Option<(usize, usize)>,
    samples: u32,
    markers: usize,
    magenta: usize,
    walked: bool,
}

struct Worker {
    overlay: Overlay,
    monitors: Vec<RECT>,
    own: u32,
    desk: Desk,
    walker: Option<Walker>,
    popups: HashMap<isize, Popup>,
    /// Key presses by foreground executable and elevation.
    keys: BTreeMap<String, u64>,
    keys_seen: u64,
    tokens: HashMap<u32, Value>,
    presses: u32,
    walk_popups: bool,
}

impl Worker {
    fn token(&mut self, pid: u32) -> Value {
        self.tokens.entry(pid).or_insert_with(|| token::of_pid(pid)).clone()
    }

    fn baseline(&self) {
        for (i, m) in self.monitors.iter().enumerate() {
            let points = markers::centres_in(&self.monitors, m);
            let r = markers::seen(&points);
            log::line(
                "baseline",
                json!({
                    "monitor": i,
                    "size": rect_json(m),
                    "markers": r.as_ref().ok().map(|x| x.0),
                    "magenta": r.as_ref().ok().map(|x| x.1),
                    "error": r.err(),
                }),
            );
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        // Keys since the last tick, put down to the foreground app.
        let keys = KEYS.load(Ordering::Relaxed);
        let delta = keys - self.keys_seen;
        self.keys_seen = keys;
        if delta > 0 {
            // SAFETY: plain call.
            let fg = unsafe { GetForegroundWindow() };
            let pid = desk::pid_of(fg);
            let exe = self.desk.exe(pid);
            let t = self.token(pid);
            *self
                .keys
                .entry(format!("{exe} {}", elevation_word(&t)))
                .or_default() += delta;
        }

        let wins = self.desk.all_seen();
        let mut present = HashSet::new();
        let mut to_walk: Vec<Win> = Vec::new();
        for w in wins.into_iter().filter(|w| is_popup(w, self.own)) {
            let key = w.hwnd.0 as isize;
            present.insert(key);
            let p = self.popups.entry(key).or_insert_with(|| {
                log::line("popup_seen", win_json(&w));
                Popup {
                    win: w.clone(),
                    first: now,
                    last_sample: None,
                    last: None,
                    samples: 0,
                    markers: 0,
                    magenta: 0,
                    walked: false,
                }
            });
            p.win = w;
            if self.walk_popups && !p.walked && now.duration_since(p.first) >= AUTO_WALK {
                p.walked = true;
                to_walk.push(p.win.clone());
            }
            let due = now.duration_since(p.first) >= FIRST_SAMPLE
                && p.last_sample.is_none_or(|t| now.duration_since(t) >= RESAMPLE);
            if !due {
                continue;
            }
            p.last_sample = Some(now);
            let points = markers::centres_in(&self.monitors, &p.win.rect);
            match markers::seen(&points) {
                Ok((total, magenta)) => {
                    p.samples += 1;
                    p.markers += total;
                    p.magenta += magenta;
                    if p.last != Some((total, magenta)) {
                        let mut v = win_json(&p.win);
                        if let Some(o) = v.as_object_mut() {
                            o.insert("age_ms".into(), json!(now.duration_since(p.first).as_millis() as u64));
                            o.insert("markers".into(), json!(total));
                            o.insert("magenta".into(), json!(magenta));
                        }
                        log::line("popup_sample", v);
                    }
                    p.last = Some((total, magenta));
                }
                Err(e) => log::line("sample_error", json!({ "error": e })),
            }
        }
        if !to_walk.is_empty() {
            let mut outlines = Vec::new();
            for w in &to_walk {
                let (mut v, rects) = self.walk(w);
                if let Some(o) = v.as_object_mut() {
                    o.insert("auto".into(), json!(true));
                }
                log::line("walk", v);
                outlines.extend(rects);
            }
            self.overlay.send(Cmd::Raise);
            self.overlay.send(Cmd::Outline(outlines, OUTLINE));
        }
        let gone: Vec<isize> = self
            .popups
            .keys()
            .filter(|k| !present.contains(k))
            .copied()
            .collect();
        for k in gone {
            if let Some(p) = self.popups.remove(&k) {
                let mut v = win_json(&p.win);
                if let Some(o) = v.as_object_mut() {
                    o.insert("shown_ms".into(), json!(now.duration_since(p.first).as_millis() as u64));
                    o.insert("samples".into(), json!(p.samples));
                    o.insert("markers".into(), json!(p.markers));
                    o.insert("magenta".into(), json!(p.magenta));
                }
                log::line("popup_gone", v);
            }
        }
    }

    fn walk(&self, w: &Win) -> (Value, Vec<RECT>) {
        let Some(walker) = &self.walker else {
            return (json!({ "error": "no walker" }), Vec::new());
        };
        let started = Instant::now();
        let walked = walker.walk(w.hwnd.0 as isize);
        let walk_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut v = win_json(w);
        let o = v.as_object_mut().expect("an object");
        o.insert("walk_ms".into(), json!((walk_ms * 10.0).round() / 10.0));
        let typed: Vec<(RawElement, i32)> = match walked {
            Ok(r) => r,
            Err(WalkError::Timeout) => {
                o.insert("error".into(), json!("timeout"));
                return (v, Vec::new());
            }
            Err(WalkError::Failed(e)) => {
                o.insert("error".into(), json!(e));
                return (v, Vec::new());
            }
        };
        let raw: Vec<RawElement> = typed.iter().map(|(e, _)| *e).collect();
        let window = ScreenRect::new(w.rect.left, w.rect.top, w.rect.right, w.rect.bottom);
        let items = clickable(&raw, window);
        // Every element by UIA control type ID, and how many have an action
        // of their own: what a popup offers beyond what gets hints.
        let mut types: BTreeMap<String, u32> = BTreeMap::new();
        for (_, t) in &typed {
            *types.entry(t.to_string()).or_default() += 1;
        }
        let with_action = raw.iter().filter(|e| e.has_action).count();
        // The elements smaller than half the window (so not its root or a
        // backdrop), their sizes, and how many markers inside them show:
        // whether the overlay is above the popup where its content is.
        let half = window.area() / 2;
        let parts: Vec<RECT> = raw
            .iter()
            .filter(|e| e.bounds.area() > 0 && e.bounds.area() < half)
            .map(|e| RECT {
                left: e.bounds.left,
                top: e.bounds.top,
                right: e.bounds.right,
                bottom: e.bounds.bottom,
            })
            .collect();
        let mut part_points: Vec<(i32, i32)> = parts
            .iter()
            .flat_map(|r| markers::centres_in(&self.monitors, r))
            .collect();
        part_points.sort_unstable();
        part_points.dedup();
        let part_seen = markers::seen(&part_points);
        let mut roles: BTreeMap<String, u32> = BTreeMap::new();
        for i in &items {
            *roles.entry(format!("{:?}", i.role)).or_default() += 1;
        }
        let rects: Vec<RECT> = items
            .iter()
            .map(|i| RECT {
                left: i.bounds.left,
                top: i.bounds.top,
                right: i.bounds.right,
                bottom: i.bounds.bottom,
            })
            .collect();
        // The markers that lie inside a hint's element: whether the
        // overlay is above the popup where the hints would be.
        let mut points: Vec<(i32, i32)> = rects
            .iter()
            .flat_map(|r| markers::centres_in(&self.monitors, r))
            .collect();
        points.sort_unstable();
        points.dedup();
        let seen = markers::seen(&points);
        let sizes: Vec<Value> = rects.iter().take(40).map(rect_json).collect();
        o.insert("elements".into(), json!(raw.len()));
        o.insert("items".into(), json!(items.len()));
        o.insert("roles".into(), json!(roles));
        o.insert("item_sizes".into(), json!(sizes));
        o.insert("markers_in_items".into(), json!(seen.as_ref().ok().map(|s| s.0)));
        o.insert("magenta_in_items".into(), json!(seen.as_ref().ok().map(|s| s.1)));
        o.insert("types".into(), json!(types));
        o.insert("with_action".into(), json!(with_action));
        o.insert(
            "part_sizes".into(),
            json!(parts.iter().take(40).map(rect_json).collect::<Vec<_>>()),
        );
        o.insert("markers_in_parts".into(), json!(part_seen.as_ref().ok().map(|s| s.0)));
        o.insert("magenta_in_parts".into(), json!(part_seen.as_ref().ok().map(|s| s.1)));
        (v, rects)
    }

    fn press(&mut self, p: Press) {
        self.presses += 1;
        let hook_to_here = p.at.elapsed();
        self.overlay.send(Cmd::Raise);
        let fg = HWND(p.foreground as *mut c_void);
        let fg_pid = desk::pid_of(fg);
        let fg_token = token::of_pid(fg_pid);
        let started = Instant::now();
        let handles = desk::handles();
        let find_us = started.elapsed().as_micros() as u64;
        let enumerated = desk::enum_set();
        let fg_win = self.desk.window(fg, &enumerated);
        let wins: Vec<Win> = handles
            .iter()
            .filter(|&&h| desk::visible(h) && !desk::cloaked(h))
            .map(|&h| self.desk.window(h, &enumerated))
            .filter(Win::seen)
            .collect();
        let mut targets: Vec<Win> = wins.iter().filter(|w| is_popup(w, self.own)).cloned().collect();
        let fg_walked = maybe_elevated(&fg_token) && !targets.iter().any(|w| w.hwnd == fg);
        if fg_walked {
            targets.push(fg_win.clone());
        }
        let mut outlines = Vec::new();
        let mut items = 0u64;
        for w in &targets {
            let (v, rects) = self.walk(w);
            items += rects.len() as u64;
            outlines.extend(rects);
            log::line("walk", v);
        }
        self.overlay.send(Cmd::Outline(outlines, OUTLINE));
        log::line(
            "hotkey",
            json!({
                "n": self.presses,
                "injected": p.injected,
                "foreground": win_json(&fg_win),
                "foreground_token": fg_token,
                "foreground_walked": fg_walked,
                "hook_to_worker_ms": hook_to_here.as_secs_f64() * 1000.0,
                "findwindowex_us": find_us,
                "top_level_windows": handles.len(),
                "enum_windows": enumerated.len(),
                "seen_windows": wins.len(),
                "walked": targets.len(),
                "items": items,
                "handled_ms": started.elapsed().as_millis() as u64,
            }),
        );
    }

    fn summary(&self) {
        log::line(
            "keys",
            json!({ "by_foreground": self.keys, "total": self.keys_seen, "hotkeys": self.presses }),
        );
    }
}

fn work(
    rx: Receiver<Press>,
    overlay: Overlay,
    monitors: Vec<RECT>,
    walk_popups: bool,
    stop: Arc<AtomicBool>,
    done: std::sync::mpsc::Sender<()>,
) {
    let mut w = Worker {
        overlay,
        monitors,
        own: std::process::id(),
        desk: Desk::new(),
        walker: None,
        popups: HashMap::new(),
        keys: BTreeMap::new(),
        keys_seen: KEYS.load(Ordering::Relaxed),
        tokens: HashMap::new(),
        presses: 0,
        walk_popups,
    };
    let com = Com::start();
    if let Err(e) = &com {
        log::line("com_error", json!({ "error": e }));
    }
    match Walker::new(Duration::from_secs(2), Duration::from_secs(2)) {
        Ok(walker) => w.walker = Some(walker),
        Err(e) => log::line("walker_error", json!({ "error": e })),
    }
    thread::sleep(Duration::from_millis(700));
    w.baseline();
    let mut last_tick = Instant::now();
    let mut last_summary = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match rx.recv_timeout(TICK) {
            Ok(p) => w.press(p),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if last_tick.elapsed() >= TICK {
            last_tick = Instant::now();
            w.tick();
        }
        if last_summary.elapsed() >= Duration::from_secs(60) {
            last_summary = Instant::now();
            w.summary();
        }
    }
    w.baseline();
    w.summary();
    drop(w.walker.take());
    drop(com);
    let _ = done.send(());
}

pub fn run(name: &'static str, args: &[String]) -> ExitCode {
    let seconds: u32 = args
        .iter()
        .position(|a| a == "--seconds")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(600);
    let allow = args.iter().any(|a| a == "--allow-messages");
    let walk_popups = args.iter().any(|a| a == "--walk-popups");
    let path = log::open(name, "run");
    log::line(
        "start",
        json!({
            "program": name,
            "token": token::this_process(),
            "seconds": seconds,
            "allow_messages": allow,
            "walk_popups": walk_popups,
            "log": path.map(|p| p.file_name().map(|f| f.to_string_lossy().to_string())),
        }),
    );
    let monitors = monitors();
    let app = match app_window(allow) {
        Ok(h) => h,
        Err(e) => {
            log::line("app_window_error", json!({ "error": e }));
            return ExitCode::FAILURE;
        }
    };
    let tray = add_tray(app);
    let (overlay, errors) = match overlay::start(monitors.clone()) {
        Ok(o) => o,
        Err(e) => {
            log::line("overlay_error", json!({ "error": e }));
            remove_tray(app);
            return ExitCode::FAILURE;
        }
    };
    let bands = |o: &Overlay| {
        json!({
            "markers": o.windows.iter().map(|&h| desk::band(HWND(h as *mut c_void))).collect::<Vec<_>>(),
            "hootkey_style": o.hootkey_style.map(|h| desk::band(HWND(h as *mut c_void))),
            "app_window": desk::band(app),
        })
    };
    log::line(
        "overlay",
        json!({
            "monitors": monitors.iter().map(rect_json).collect::<Vec<_>>(),
            "bands": bands(&overlay),
            "errors": errors,
            "tray_added": tray,
        }),
    );
    let windows_at_end = (overlay.windows.clone(), overlay.hootkey_style);
    let (tx, rx) = channel();
    let hooked = hook::start(tx);
    log::line("hook", json!({ "installed": hooked.is_ok(), "error": hooked.err() }));

    let stop = Arc::new(AtomicBool::new(false));
    let (done_tx, done) = channel();
    let stop2 = Arc::clone(&stop);
    let _ = thread::Builder::new()
        .name("worker".into())
        .spawn(move || work(rx, overlay, monitors, walk_popups, stop2, done_tx));

    // SAFETY: a timer on our own window, and its message loop.
    unsafe {
        SetTimer(Some(app), 1, seconds.saturating_mul(1000), None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = done.recv_timeout(Duration::from_secs(5));
    log::line(
        "end",
        json!({
            "bands": {
                "markers": windows_at_end.0.iter().map(|&h| desk::band(HWND(h as *mut c_void))).collect::<Vec<_>>(),
                "hootkey_style": windows_at_end.1.map(|h| desk::band(HWND(h as *mut c_void))),
            },
        }),
    );
    remove_tray(app);
    ExitCode::SUCCESS
}
