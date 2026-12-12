// SPDX-License-Identifier: GPL-3.0-or-later
//! The Windows overlay (D-011): Spike A's native renderer, one per monitor.
//!
//! Each monitor gets a window with `WS_EX_NOREDIRECTIONBITMAP | TOPMOST |
//! TOOLWINDOW | NOACTIVATE | LAYERED | TRANSPARENT`, hosting a DirectComposition
//! flip swap chain that Direct2D and DirectWrite draw into. Its D3D11 device
//! is on the GPU that drives the monitor, and it has a render thread of its
//! own. The window stays shown; "hiding" presents an empty frame. A show
//! then raises it above anything that has come above it since, unless
//! [`WinOverlay::raise_if_covered`] already has (D-023).
//! While a full-screen app is in front on its monitor, the window is
//! suspended (really hidden), and a show then renders before showing the
//! window.
//!
//! [`WinOverlay::hider`] takes them down from another thread, as the app's
//! watchdog does when the main thread stops answering (D-073): each render
//! thread takes the hide straight from it.
//!
//! Calibration (M4) draws on the same windows: a dot with a caption under
//! it, or a note at the middle of the monitor, in the labels' font and
//! colours, made opaque, with their keyline if they have one: a style with
//! faint labels can't hide the dot. Its text and brushes are made only
//! when one is first shown.
//!
//! The process must be per-monitor DPI aware (v2) before [`monitors`] or
//! [`WinOverlay::prepare`] runs, so all sizes are physical pixels.

pub(crate) mod gpu;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use hootkey_core::{GlobalPoint, Monitor, MonitorId, PhysicalKey, Point, Timestamp};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;
use windows_numerics::Vector2;

use crate::{
    Hint, OverlayError, OverlayRenderer, Presented, SHADOW_BLUR, SHADOW_OFFSET, label_origin,
};
pub use gpu::OverlayDevice;
use gpu::{Brush, Canvas, Layout, Text, outputs};
use window::Window;
pub use window::set_dpi_aware;

pub(crate) fn os<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> OverlayError {
    move |e| OverlayError::Os(format!("{what}: {e}"))
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

pub use crate::Style;

/// The measuring marker (`hootkey --measure`): a 4 × 4 patch at (8, 8) in
/// monitor pixels. Its colour alternates between shows, so an observer can
/// tell this show's first frame from an older one (Spike A).
pub const MARKER: (i32, i32, i32) = (8, 8, 4);

/// The marker's straight RGB for show number `show`: magenta when even,
/// yellow when odd. The overlay's output isn't colour-managed.
pub fn marker_rgb(show: u64) -> [u8; 3] {
    if show.is_multiple_of(2) {
        [255, 0, 254]
    } else {
        [255, 254, 0]
    }
}

/// Per-channel tolerance when matching the marker's colour.
const MARKER_TOLERANCE: u8 = 8;

/// Which show parity's colour (`show % 2`) the marker's patch has, if
/// either: every one of its pixels, BGRA, has to be close to it.
pub fn marker_parity(bgra: &[u8]) -> Option<u64> {
    let side = MARKER.2 as usize;
    if bgra.len() != side * side * 4 {
        return None;
    }
    let close = |px: &[u8; 4], rgb: [u8; 3]| {
        px[2].abs_diff(rgb[0]) <= MARKER_TOLERANCE
            && px[1].abs_diff(rgb[1]) <= MARKER_TOLERANCE
            && px[0].abs_diff(rgb[2]) <= MARKER_TOLERANCE
    };
    [0, 1].into_iter().find(|&show| {
        let rgb = marker_rgb(show);
        bgra.as_chunks::<4>().0.iter().all(|px| close(px, rgb))
    })
}

/// `\\.\DISPLAY5` → 5, so ids match what Windows calls the displays.
fn display_number(device_name: &str) -> Option<u32> {
    let digits: String = device_name
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// The monitors attached to the desktop, in physical pixels.
pub fn monitors() -> Result<Vec<Monitor>, OverlayError> {
    let mut out = Vec::new();
    for (i, o) in outputs()?.into_iter().enumerate() {
        let r = o.desktop;
        out.push(Monitor {
            id: MonitorId(display_number(&o.device_name).unwrap_or(1000 + i as u32)),
            name: o.device_name,
            size_px: (
                u32::try_from(r.right - r.left).unwrap_or(0),
                u32::try_from(r.bottom - r.top).unwrap_or(0),
            ),
            scale: window::dpi(o.hmonitor) as f32 / 96.0,
            origin: GlobalPoint::new(f64::from(r.left), f64::from(r.top)),
            px_per_global: 1.0,
            primary: r.left == 0 && r.top == 0,
        });
    }
    Ok(out)
}

/// Window classes in front that are never a full-screen app: the desktop,
/// the taskbars and our overlays, and the shell's own windows that cover a
/// monitor for a moment, such as Alt-Tab's (M1 took Alt-Tab for one).
const NOT_AN_APP: [&str; 9] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "HootkeyOverlay",
    // Alt-Tab and Task View, by Windows version.
    "XamlExplorerHostIslandWindow",
    "ForegroundStaging",
    "MultitaskingViewFrame",
    "TaskSwitcherWnd",
];

/// Whether a window of `class` in front can be a full-screen app.
pub fn can_be_fullscreen(class: &str) -> bool {
    !NOT_AN_APP.contains(&class)
}

/// The monitor a full-screen window in front covers, if any, and the
/// window's class, for the log: the foreground window exactly covers one
/// monitor and [can be a full-screen app](can_be_fullscreen). The overlay on
/// that monitor should be suspended.
pub fn fullscreen_monitor(monitors: &[Monitor]) -> Option<(MonitorId, String)> {
    let (r, class) = window::foreground()?;
    if !can_be_fullscreen(&class) {
        return None;
    }
    monitors
        .iter()
        .find(|m| {
            let (x, y) = (m.origin.x as i32, m.origin.y as i32);
            let (w, h) = (m.size_px.0 as i32, m.size_px.1 as i32);
            (r.left, r.top, r.right, r.bottom) == (x, y, x + w, y + h)
        })
        .map(|m| (m.id, class))
}

enum Command {
    Show(Vec<Hint>),
    Filter(Vec<PhysicalKey>),
    /// Calibration's dot, if at a point, and its caption; a note without.
    /// Each has a number of its own, so a draw is known to be its.
    Target(Option<Point>, String, u64),
    Hide,
    Suspend(bool),
    Raise,
}

/// Calibration's dot or note a render thread handed to the compositor,
/// written by that thread.
#[derive(Clone, Copy)]
struct Drew {
    /// The dot's point, or None for a note.
    at: Option<Point>,
    /// The number of the [`Command::Target`] drawn.
    request: u64,
    /// When it first was.
    when: Timestamp,
}

type Drawn = Arc<Mutex<Option<Drew>>>;

struct OverlayThread {
    monitor: MonitorId,
    tid: u32,
    commands: Sender<Command>,
    handle: JoinHandle<()>,
    device: Option<OverlayDevice>,
    drawn: Drawn,
    /// Calibration's dot (at its point) or note (None) last sent to this
    /// monitor, and its number: only a draw of that number says it was
    /// drawn. A new caption for the same dot keeps the dot's number.
    sent: Option<(Option<Point>, u64)>,
}

impl OverlayThread {
    fn send(&self, c: Command) {
        let _ = self.try_send(c);
    }

    /// Sends `c` and wakes the thread for it: an error if either fails, as
    /// when the thread has gone. Sent isn't drawn: [`Drawn`] says that.
    fn try_send(&self, c: Command) -> Result<(), OverlayError> {
        self.commands
            .send(c)
            .map_err(|_| OverlayError::Os("the overlay's thread has gone".to_owned()))?;
        window::wake(self.tid).map_err(OverlayError::Os)
    }
}

/// The overlays for all monitors. Lives on the engine's thread and talks to
/// one render thread per monitor.
pub struct WinOverlay {
    style: Style,
    presented: Option<Sender<Presented>>,
    warm_up: Arc<Vec<String>>,
    marker: bool,
    readable: bool,
    threads: Vec<OverlayThread>,
    /// The last [`Command::Target`]'s number, on any monitor.
    requests: u64,
    /// Whether hints, a dot or a note were sent and not taken down since.
    shown: Arc<AtomicBool>,
}

/// Takes down what a [`WinOverlay`] shows from any thread, as
/// [`OverlayRenderer::hide_all`] does, and says whether anything is up.
/// The render threads take the hide straight from it, so it works while the
/// overlay's own thread is busy.
///
/// Good until the overlay's next [`OverlayRenderer::prepare`] or its drop,
/// which end the threads it knows: drop it first.
#[derive(Clone, Debug)]
pub struct Hider {
    shown: Arc<AtomicBool>,
    /// Each render thread's commands, and its id to wake it.
    threads: Vec<(Sender<Command>, u32)>,
}

impl Hider {
    /// Whether hints, a calibration dot or a note were sent and not taken
    /// down since.
    pub fn shown(&self) -> bool {
        self.shown.load(Ordering::Acquire)
    }

    pub fn hide(&self) {
        self.shown.store(false, Ordering::Release);
        for (commands, tid) in &self.threads {
            if commands.send(Command::Hide).is_ok() {
                let _ = window::wake(*tid);
            }
        }
    }
}

impl std::fmt::Debug for WinOverlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinOverlay")
            .field("style", &self.style)
            .field(
                "monitors",
                &self.threads.iter().map(|t| t.monitor).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl WinOverlay {
    /// `presented` gets one message per show, when the frame has been handed
    /// to the compositor.
    pub fn new(style: Style, presented: Option<Sender<Presented>>) -> Self {
        Self {
            style,
            presented,
            warm_up: Arc::new(Vec::new()),
            marker: false,
            readable: false,
            threads: Vec::new(),
            requests: 0,
            shown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// For another thread to take the hints down. Take it after
    /// [`OverlayRenderer::prepare`], which starts the render threads it
    /// reaches.
    pub fn hider(&self) -> Hider {
        Hider {
            shown: Arc::clone(&self.shown),
            threads: self
                .threads
                .iter()
                .map(|t| (t.commands.clone(), t.tid))
                .collect(),
        }
    }

    /// Paints the measuring [`MARKER`] with every show, for `hootkey
    /// --measure`, which looks for it in captured frames. Takes effect at
    /// the next [`OverlayRenderer::prepare`].
    pub fn set_marker(&mut self, on: bool) {
        self.marker = on;
    }

    /// Lets [`WinOverlay::device`] hand out each monitor's Direct3D device,
    /// to read pixels on it from another thread (D-034). Direct2D then runs
    /// multithreaded, and presents take its lock. Takes effect at the next
    /// [`OverlayRenderer::prepare`].
    pub fn set_readable(&mut self, readable: bool) {
        self.readable = readable;
    }

    /// `monitor`'s device and its lock, if the overlay is readable.
    pub fn device(&self, monitor: MonitorId) -> Option<OverlayDevice> {
        self.thread(monitor).ok()?.device.clone()
    }

    /// Label texts each render thread lays out and draws once, unseen,
    /// before its window first appears, so the first show doesn't pay for
    /// them. Takes effect at the next [`OverlayRenderer::prepare`].
    pub fn set_warm_up(&mut self, texts: Vec<String>) {
        self.warm_up = Arc::new(texts);
    }

    /// Hides the overlay on `monitor` for real while a full-screen app is in
    /// front there (`true`), or brings it back (`false`).
    pub fn set_suspended(&self, monitor: MonitorId, suspended: bool) -> Result<(), OverlayError> {
        self.thread(monitor)?.send(Command::Suspend(suspended));
        Ok(())
    }

    /// Puts each overlay that something covers back on top, ahead of the
    /// next show. Suspended ones stay where they are.
    pub fn raise_if_covered(&self) {
        for t in &self.threads {
            t.send(Command::Raise);
        }
    }

    fn thread_mut(&mut self, monitor: MonitorId) -> Result<&mut OverlayThread, OverlayError> {
        self.threads
            .iter_mut()
            .find(|t| t.monitor == monitor)
            .ok_or(OverlayError::UnknownMonitor(monitor))
    }

    fn thread(&self, monitor: MonitorId) -> Result<&OverlayThread, OverlayError> {
        self.threads
            .iter()
            .find(|t| t.monitor == monitor)
            .ok_or(OverlayError::UnknownMonitor(monitor))
    }

    fn stop(&mut self) {
        self.shown.store(false, Ordering::Release);
        for t in self.threads.drain(..) {
            // Its window goes with it.
            window::quit(t.tid);
            let _ = t.handle.join();
        }
    }
}

impl Drop for WinOverlay {
    fn drop(&mut self) {
        self.stop();
    }
}

impl OverlayRenderer for WinOverlay {
    fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), OverlayError> {
        self.stop();
        let outputs = outputs()?;
        for m in monitors {
            let adapter = outputs
                .iter()
                .find(|o| (o.desktop.left, o.desktop.top) == (m.origin.x as i32, m.origin.y as i32))
                .map(|o| o.adapter_index)
                .ok_or(OverlayError::UnknownMonitor(m.id))?;
            let (tx, rx) = channel();
            let (ready_tx, ready_rx) = channel();
            let (monitor, style, presented) = (m.clone(), self.style, self.presented.clone());
            let (warm_up, marker) = (self.warm_up.clone(), self.marker);
            let drawn = Drawn::default();
            let options = Options {
                style,
                marker,
                readable: self.readable,
                drawn: Arc::clone(&drawn),
            };
            let handle = thread::Builder::new()
                .name(format!("hootkey-overlay-{}", m.id.0))
                .spawn(move || {
                    run(
                        &monitor,
                        adapter,
                        options,
                        &warm_up,
                        &rx,
                        presented.as_ref(),
                        &ready_tx,
                    );
                })
                .map_err(|e| {
                    OverlayError::Os(format!("spawning the overlay thread for {}: {e}", m.name))
                })?;
            let (tid, device) = ready_rx
                .recv()
                .map_err(|_| OverlayError::Os(format!("overlay thread for {} died", m.name)))??;
            self.threads.push(OverlayThread {
                monitor: m.id,
                tid,
                commands: tx,
                handle,
                device,
                drawn,
                sent: None,
            });
        }
        Ok(())
    }

    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError> {
        let t = self.thread_mut(monitor)?;
        t.sent = None;
        t.send(Command::Show(hints.to_vec()));
        self.shown.store(true, Ordering::Release);
        Ok(())
    }

    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError> {
        for t in &self.threads {
            t.send(Command::Filter(typed.to_vec()));
        }
        Ok(())
    }

    fn hide_all(&mut self) {
        self.shown.store(false, Ordering::Release);
        for t in &mut self.threads {
            t.sent = None;
            t.send(Command::Hide);
        }
    }

    fn show_target(
        &mut self,
        monitor: MonitorId,
        at: Point,
        caption: &str,
    ) -> Result<(), OverlayError> {
        let next = self.requests + 1;
        let t = self.thread_mut(monitor)?;
        // The same dot, still up, keeps its number: only its caption is
        // new. A dot sent after a hide, hints or a note is a new one, even
        // at the same point, as a calibration started again is.
        let request = match t.sent {
            Some((Some(p), r)) if p == at => r,
            _ => next,
        };
        t.sent = Some((Some(at), request));
        let sent = t.try_send(Command::Target(Some(at), caption.to_owned(), request));
        self.requests = self.requests.max(request);
        self.shown.store(true, Ordering::Release);
        sent
    }

    fn show_note(&mut self, monitor: MonitorId, text: &str) -> Result<(), OverlayError> {
        self.requests += 1;
        let request = self.requests;
        let t = self.thread_mut(monitor)?;
        t.sent = Some((None, request));
        let sent = t.try_send(Command::Target(None, text.to_owned(), request));
        self.shown.store(true, Ordering::Release);
        sent
    }

    /// The dot last sent to that monitor, if it is at `at` and was drawn:
    /// an earlier dot's draw, even at the same point and finished after
    /// this one was sent, doesn't count. A new caption keeps its time.
    fn target_drawn(&self, monitor: MonitorId, at: Point) -> Option<Timestamp> {
        let t = self.thread(monitor).ok()?;
        let (Some(p), request) = t.sent? else {
            return None;
        };
        let drawn = *t.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        drawn
            .filter(|d| p == at && d.request == request)
            .map(|d| d.when)
    }

    /// The last note sent to that monitor, if drawn: an earlier note's
    /// draw there, or one its render thread finished after the last was
    /// sent, doesn't count. A note on another monitor changes nothing.
    fn note_drawn(&self, monitor: MonitorId) -> Option<Timestamp> {
        let t = self.thread(monitor).ok()?;
        let (None, request) = t.sent? else {
            return None;
        };
        let drawn = *t.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        drawn
            .filter(|d| d.at.is_none() && d.request == request)
            .map(|d| d.when)
    }
}

/// Calibration's caption and note text, in logical pixels.
const CAPTION_SIZE: f32 = 18.0;
/// The space round a caption's text, in logical pixels.
const CAPTION_PAD: f32 = 10.0;
/// From the dot's edge to its caption, in logical pixels.
const CAPTION_GAP: f32 = 16.0;
/// The dot's radius, without its ring, in logical pixels.
const DOT_RADIUS: f32 = 14.0;
/// The dark middle of the dot, for the eye to rest on.
const DOT_PUPIL: f32 = 3.0;

/// Calibration's brushes: the labels' fill, border and ink, opaque.
struct Solid {
    fill: Brush,
    border: Brush,
    ink: Brush,
}

/// How a render thread draws, and where it says which dot it drew.
struct Options {
    style: Style,
    marker: bool,
    readable: bool,
    drawn: Drawn,
}

/// The thread's id, and its device if the overlay is readable.
type Ready = Result<(u32, Option<OverlayDevice>), OverlayError>;

/// One monitor's render thread.
fn run(
    m: &Monitor,
    adapter: u32,
    options: Options,
    warm_up: &[String],
    commands: &Receiver<Command>,
    presented: Option<&Sender<Presented>>,
    ready: &Sender<Ready>,
) {
    let mut r = match Renderer::new(m, adapter, options) {
        Ok(r) => r,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    // Prewarm while the window is still hidden: lay out and draw the warm-up
    // texts (or at least one frame), then the empty frame the always-visible
    // window shows between invokes.
    let _ = r.warm_up(warm_up);
    let _ = r.present_empty();
    r.set_window_shown(true);
    let _ = ready.send(Ok((window::thread_id(), r.canvas.shared())));
    window::message_loop(|| r.apply(commands.try_iter(), m.id, presented));
}

struct Renderer {
    // Dropped first, so the window is gone before what it shows.
    window: Window,
    canvas: Canvas,
    size: (u32, u32),
    scale: f32,
    style: Style,
    fill: Brush,
    border: Brush,
    ink: Brush,
    typed_ink: Brush,
    /// Filled under the label, a keyline's width larger all round (D-056).
    keyline: Option<Brush>,
    /// Rings of the shadow, the widest first.
    shadow: Option<[Brush; SHADOW_RINGS]>,
    text: Text,
    /// Calibration's text and brushes, made when they are first needed.
    captions: Option<Text>,
    solid: Option<Solid>,
    hints: Vec<Hint>,
    typed: Vec<PhysicalKey>,
    /// Calibration's dot, if any, and its caption, or a note.
    target: Option<(Option<Point>, String)>,
    /// The [`Command::Target`] that set `target`.
    request: u64,
    /// The dot on screen and when it first was, for
    /// [`OverlayRenderer::target_drawn`].
    drawn: Drawn,
    shown: bool,
    suspended: bool,
    /// The measuring marker's even and odd brushes, when it is on.
    markers: Option<[Brush; 2]>,
    /// Shows so far, for the marker's colour and [`Presented::show`].
    shows: u64,
}

impl Renderer {
    fn new(m: &Monitor, adapter_index: u32, options: Options) -> Result<Self, OverlayError> {
        let Options {
            style,
            marker,
            readable,
            drawn,
        } = options;
        let (size, scale) = (m.size_px, m.scale);
        let window = Window::new(m)?;
        let canvas = Canvas::new(&window, adapter_index, size, readable)?;
        let marker_brush = |show: u64| {
            let [r, g, b] = marker_rgb(show).map(|c| f32::from(c) / 255.0);
            canvas.brush([r, g, b, 1.0])
        };
        let markers = if marker {
            Some([marker_brush(0)?, marker_brush(1)?])
        } else {
            None
        };
        let keyline = if style.keyline_width() > 0.0 {
            Some(canvas.brush(style.keyline)?)
        } else {
            None
        };
        let shadow = if style.has_shadow() {
            let [r, g, b, a] = style.shadow;
            let ring = |i: usize| canvas.brush([r, g, b, a * SHADOW_ALPHAS[i]]);
            Some([ring(0)?, ring(1)?, ring(2)?])
        } else {
            None
        };
        Ok(Self {
            fill: canvas.brush(style.fill)?,
            border: canvas.brush(style.border)?,
            ink: canvas.brush(style.ink)?,
            typed_ink: canvas.brush(style.typed_ink)?,
            keyline,
            shadow,
            text: Text::new(style.font_size * scale, style.font)?,
            window,
            canvas,
            size,
            scale,
            style,
            captions: None,
            solid: None,
            hints: Vec::new(),
            typed: Vec::new(),
            target: None,
            request: 0,
            drawn,
            shown: false,
            suspended: false,
            markers,
            shows: 0,
        })
    }

    /// Calibration's dot at `at`, or its note (None), was handed to the
    /// compositor: the time is kept if this request already was, as only
    /// its caption changed. Taken under the lock, so a reader that looks
    /// after its own clock reading sees every draw timed before it.
    fn drew(&self, at: Option<Point>) {
        let mut drawn = self.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        match drawn.as_ref() {
            Some(d) if d.request == self.request && d.at == at => {}
            _ => {
                *drawn = Some(Drew {
                    at,
                    request: self.request,
                    when: Timestamp::now(),
                });
            }
        }
    }

    fn clear_drawn(&self) {
        *self.drawn.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn set_window_shown(&mut self, shown: bool) {
        if self.shown != shown {
            self.window.set_shown(shown);
            self.shown = shown;
        }
    }

    /// Applies a batch of commands and renders at most once.
    fn apply(
        &mut self,
        batch: impl Iterator<Item = Command>,
        monitor: MonitorId,
        presented: Option<&Sender<Presented>>,
    ) {
        let (mut dirty, mut showed, mut raise) = (false, false, false);
        let mut targeted = false;
        for c in batch {
            match c {
                Command::Show(hints) => {
                    self.hints = hints;
                    self.typed.clear();
                    self.target = None;
                    self.clear_drawn();
                    self.shows += 1;
                    showed = true;
                }
                Command::Filter(typed) => self.typed = typed,
                Command::Target(at, text, request) => {
                    self.hints.clear();
                    self.typed.clear();
                    // Another request, a new dot or any note, is drawn
                    // afresh: until it is, nothing says it was. A new
                    // caption for the same dot has its number, and keeps
                    // its time.
                    if self.target.is_none() || self.request != request {
                        self.clear_drawn();
                    }
                    self.target = Some((at, text));
                    self.request = request;
                    targeted = true;
                }
                Command::Hide => {
                    self.hints.clear();
                    self.target = None;
                    self.clear_drawn();
                }
                Command::Suspend(s) => self.suspended = s,
                Command::Raise => {
                    raise = true;
                    continue;
                }
            }
            dirty = true;
        }
        if dirty {
            self.refresh(showed || targeted, monitor, presented);
        }
        if raise && !self.suspended {
            self.window.raise_if_covered();
        }
    }

    /// Puts the current hints, calibration's target, or nothing, on screen.
    fn refresh(&mut self, showed: bool, monitor: MonitorId, presented: Option<&Sender<Presented>>) {
        if let Some((at, text)) = self.target.clone() {
            if self.render_target(at, &text).is_ok() {
                if showed {
                    self.window.raise_if_covered();
                }
                self.set_window_shown(true);
                self.drew(at);
            }
            return;
        }
        if self.hints.is_empty() {
            let _ = self.present_empty();
            // Suspended windows are really hidden between invokes.
            self.set_window_shown(!self.suspended);
            return;
        }
        if self.render().is_ok() {
            if showed && let Some(tx) = presented {
                let _ = tx.send(Presented {
                    monitor,
                    at: Timestamp::now(),
                    show: self.shows,
                });
            }
            if showed {
                // After the frame: a raise before it delays it more (D-023).
                self.window.raise_if_covered();
            }
            // Render first, then show: a suspended window never shows a stale frame.
            self.set_window_shown(true);
        }
    }

    /// The current hints that still match what has been typed.
    fn render(&mut self) -> Result<(), OverlayError> {
        let typed = self.typed.len();
        let items: Vec<(String, Point)> = self
            .hints
            .iter()
            .filter(|h| h.label.starts_with(&self.typed))
            .map(|h| (h.text(), h.anchor))
            .collect();
        let marker = self
            .markers
            .as_ref()
            .map(|m| m[usize::from(!self.shows.is_multiple_of(2))].clone());
        self.draw(&items, typed, marker.as_ref())
    }

    /// Lays out and draws `texts` once in a grid, while the window is still
    /// hidden: the first real show then finds its layouts cached and its
    /// glyphs rasterised.
    fn warm_up(&mut self, texts: &[String]) -> Result<(), OverlayError> {
        let cols = (self.size.0 / (40.0 * self.scale).max(1.0) as u32).max(1) as usize;
        let row_h = (24.0 * self.scale) as i32;
        let col_w = (40.0 * self.scale) as i32;
        let items: Vec<(String, Point)> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (c, r) = ((i % cols) as i32, (i / cols) as i32);
                (
                    t.clone(),
                    Point::new(c * col_w, (r * row_h) % self.size.1 as i32),
                )
            })
            .collect();
        self.draw(&items, 0, None)
    }

    /// Draws one label per item at its anchor; the first `typed` glyphs of
    /// each get the typed ink. The marker, if given, goes on top.
    fn draw(
        &mut self,
        items: &[(String, Point)],
        typed: usize,
        marker: Option<&Brush>,
    ) -> Result<(), OverlayError> {
        let s = self.scale;
        let st = self.style;
        let (pad_x, pad_y, radius) = (st.pad_x * s, st.pad_y * s, st.radius * s);
        // At least a pixel, so it doesn't fade to a smear.
        let border_w = (st.border_width > 0.0).then(|| (st.border_width * s).max(1.0));
        // The border is stroked on the box's edge, half of it outside; the
        // keyline goes round that.
        let edge = border_w.unwrap_or(0.0) / 2.0 + st.keyline_width() * s;
        let labels = &mut self.text;
        self.canvas.frame(|frame| {
            for (text, anchor) in items {
                let Some(layout) = labels.layout(text) else {
                    continue;
                };
                // The typed part gets its own ink: a fresh layout, since the
                // cached one is shared by every invoke.
                let layout = if typed == 0 {
                    layout
                } else {
                    let Some(l) = labels.own_layout(text) else {
                        continue;
                    };
                    l.ink_first(typed as u32, &self.typed_ink);
                    l
                };
                let Some((text_w, text_h)) = layout.size() else {
                    continue;
                };
                let w = text_w + 2.0 * pad_x;
                let hh = text_h + 2.0 * pad_y;
                let at = label_origin(
                    *anchor,
                    w.ceil() as u32,
                    hh.ceil() as u32,
                    self.size.0,
                    self.size.1,
                );
                let rect = D2D_RECT_F {
                    left: at.x as f32,
                    top: at.y as f32,
                    right: at.x as f32 + w,
                    bottom: at.y as f32 + hh,
                };
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                if let Some(rings) = &self.shadow {
                    // Three rings, each wider and fainter, give the blur's
                    // fall-off without an effect.
                    for (ring, at) in rings.iter().zip(SHADOW_RINGS_AT) {
                        let r = grown(&rounded, edge + at * SHADOW_BLUR * s, SHADOW_OFFSET * s);
                        frame.fill_rounded(&r, ring);
                    }
                }
                if let Some(keyline) = &self.keyline {
                    // Filled under the box, so that no gap shows between it
                    // and the border at the corners.
                    frame.fill_rounded(&grown(&rounded, edge, 0.0), keyline);
                }
                frame.fill_rounded(&rounded, &self.fill);
                if let Some(w) = border_w {
                    frame.stroke_rounded(&rounded, &self.border, w);
                }
                let text_at = Vector2 {
                    X: rect.left + pad_x,
                    Y: rect.top + pad_y,
                };
                frame.text(text_at, &layout, &self.ink);
            }
            if let Some(brush) = marker {
                let (x, y, side) = (MARKER.0 as f32, MARKER.1 as f32, MARKER.2 as f32);
                let patch = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + side,
                    bottom: y + side,
                };
                frame.fill(&patch, brush);
            }
        })
    }

    fn present_empty(&mut self) -> Result<(), OverlayError> {
        self.canvas.frame(|_| {})
    }

    /// Calibration's dot at `at`, if any, with `text` in a panel under it,
    /// or above it near the monitor's bottom; without a dot, the panel at
    /// the monitor's middle. In the labels' colours, so it reads on light
    /// and dark screens alike, made opaque, with the labels' keyline round
    /// it if they have one.
    fn render_target(&mut self, at: Option<Point>, text: &str) -> Result<(), OverlayError> {
        let s = self.scale;
        if self.captions.is_none() {
            self.captions = Some(Text::new(CAPTION_SIZE * s, self.style.font)?);
        }
        if self.solid.is_none() {
            let opaque = |[r, g, b, _]: [f32; 4]| [r, g, b, 1.0];
            self.solid = Some(Solid {
                fill: self.canvas.brush(opaque(self.style.fill))?,
                border: self.canvas.brush(opaque(self.style.border))?,
                ink: self.canvas.brush(opaque(self.style.ink))?,
            });
        }
        let keyline_w = self.style.keyline_width() * s;
        let (mw, mh) = (self.size.0 as f32, self.size.1 as f32);
        let layout = self
            .captions
            .as_ref()
            .and_then(|t| t.wrapped_layout(text, mw * 0.8));
        // A caption that can't be laid out isn't drawn without its text: a
        // dot would be taken as drawn without the words that go with it.
        if !text.is_empty() && layout.as_ref().and_then(Layout::size).is_none() {
            return Err(OverlayError::Os(
                "the caption couldn't be laid out".to_owned(),
            ));
        }
        let pad = CAPTION_PAD * s;
        let radius = self.style.radius * s;
        let border_w = (self.style.border_width * s).max(1.0);
        let dot_r = DOT_RADIUS * s;
        let gap = dot_r + border_w + CAPTION_GAP * s;
        let panel = layout
            .as_ref()
            .and_then(Layout::size)
            .map(|(w, h)| (w + 2.0 * pad, h + 2.0 * pad));
        let origin = panel.map(|(w, h)| {
            let (x, y) = match at {
                Some(p) => {
                    let below = p.y as f32 + gap;
                    let y = if below + h <= mh {
                        below
                    } else {
                        p.y as f32 - gap - h
                    };
                    (p.x as f32 - w / 2.0, y)
                }
                None => ((mw - w) / 2.0, (mh - h) / 2.0),
            };
            let size = (w.ceil() as u32, h.ceil() as u32);
            label_origin(
                Point::new(x as i32, y as i32),
                size.0,
                size.1,
                self.size.0,
                self.size.1,
            )
        });
        self.canvas.frame(|frame| {
            if let Some(p) = at {
                let circle = |r: f32| D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: p.x as f32 - r,
                        top: p.y as f32 - r,
                        right: p.x as f32 + r,
                        bottom: p.y as f32 + r,
                    },
                    radiusX: r,
                    radiusY: r,
                };
                if let Some(keyline) = &self.keyline {
                    frame.fill_rounded(&circle(dot_r + border_w + keyline_w), keyline);
                }
                if let Some(solid) = &self.solid {
                    frame.fill_rounded(&circle(dot_r + border_w), &solid.border);
                    frame.fill_rounded(&circle(dot_r), &solid.fill);
                    frame.fill_rounded(&circle(DOT_PUPIL * s), &solid.ink);
                }
            }
            if let (Some(layout), Some((w, h)), Some(o)) = (&layout, panel, origin) {
                let rect = D2D_RECT_F {
                    left: o.x as f32,
                    top: o.y as f32,
                    right: o.x as f32 + w,
                    bottom: o.y as f32 + h,
                };
                let rounded = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                if let Some(keyline) = &self.keyline {
                    let edge = border_w / 2.0 + keyline_w;
                    frame.fill_rounded(&grown(&rounded, edge, 0.0), keyline);
                }
                let text_at = Vector2 {
                    X: rect.left + pad,
                    Y: rect.top + pad,
                };
                if let Some(solid) = &self.solid {
                    frame.fill_rounded(&rounded, &solid.fill);
                    frame.stroke_rounded(&rounded, &solid.border, border_w);
                    frame.text(text_at, layout, &solid.ink);
                }
            }
        })
    }
}

/// How many rings draw a shadow.
const SHADOW_RINGS: usize = 3;
/// How far past the label's edge each ring reaches, as a share of
/// [`SHADOW_BLUR`], the widest first.
const SHADOW_RINGS_AT: [f32; SHADOW_RINGS] = [1.0, 2.0 / 3.0, 1.0 / 3.0];
/// Each ring's share of the shadow's alpha. Where they overlap they add up
/// to about what CSS's Gaussian gives halfway across each ring: 37%, 16% and
/// 5% of the alpha, from the label out.
const SHADOW_ALPHAS: [f32; SHADOW_RINGS] = [0.05, 0.12, 0.25];

/// `r` grown by `by` on every side, its corners with it, and moved `dy` down.
fn grown(r: &D2D1_ROUNDED_RECT, by: f32, dy: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: r.rect.left - by,
            top: r.rect.top - by + dy,
            right: r.rect.right + by,
            bottom: r.rect.bottom + by + dy,
        },
        radiusX: r.radiusX + by,
        radiusY: r.radiusY + by,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(rgb: [u8; 3]) -> Vec<u8> {
        let [r, g, b] = rgb;
        [b, g, r, 255].repeat(16)
    }

    #[test]
    fn the_patch_tells_even_and_odd_shows_apart() {
        assert_eq!(marker_parity(&patch(marker_rgb(4))), Some(0));
        assert_eq!(marker_parity(&patch(marker_rgb(7))), Some(1));
        assert_eq!(marker_parity(&patch([0, 0, 0])), None);
    }

    #[test]
    fn one_other_pixel_spoils_the_patch() {
        let mut p = patch(marker_rgb(0));
        p[20..24].copy_from_slice(&[0, 0, 0, 255]);
        assert_eq!(marker_parity(&p), None);
        // Nearly the right colour still counts.
        p[20..24].copy_from_slice(&[250, 4, 251, 255]);
        assert_eq!(marker_parity(&p), Some(0));
    }

    #[test]
    fn the_shells_own_windows_are_no_full_screen_app() {
        for class in [
            "XamlExplorerHostIslandWindow",
            "ForegroundStaging",
            "Progman",
        ] {
            assert!(!can_be_fullscreen(class), "{class}");
        }
        assert!(can_be_fullscreen("Chrome_WidgetWin_1"));
    }

    /// An overlay with one monitor, whose render thread is a channel the
    /// test reads. Its thread id is no thread's, so wakes fail.
    fn one_monitor() -> (WinOverlay, Receiver<Command>) {
        let mut overlay = WinOverlay::new(Style::default(), None);
        let (commands, rx) = channel();
        overlay.threads.push(OverlayThread {
            monitor: MonitorId(1),
            tid: 0,
            commands,
            handle: thread::spawn(|| {}),
            device: None,
            drawn: Drawn::default(),
            sent: None,
        });
        (overlay, rx)
    }

    #[test]
    fn the_hider_says_what_is_up_and_takes_it_down() {
        let (mut overlay, commands) = one_monitor();
        let hider = overlay.hider();
        assert!(!hider.shown());
        overlay.show(MonitorId(1), &[]).unwrap();
        assert!(hider.shown());
        hider.hide();
        assert!(!hider.shown());
        let got: Vec<Command> = commands.try_iter().collect();
        assert!(matches!(got[..], [Command::Show(_), Command::Hide]));

        overlay.show(MonitorId(1), &[]).unwrap();
        overlay.hide_all();
        assert!(!hider.shown(), "the overlay's own hide counts too");
    }

    #[test]
    fn a_patch_of_another_size_is_no_marker() {
        assert_eq!(marker_parity(&patch(marker_rgb(0))[4..]), None);
    }

    #[test]
    fn display_numbers_come_from_the_device_name() {
        assert_eq!(display_number(r"\\.\DISPLAY5"), Some(5));
        assert_eq!(display_number(r"\\.\DISPLAY12"), Some(12));
        assert_eq!(display_number("no digits"), None);
    }
}
