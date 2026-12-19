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
//! A GPU reset or a new driver loses the device, and every frame fails from
//! then on. The render thread notices at its next frame, or when another app
//! comes to the front ([`WinOverlay::raise_if_covered`]). It makes a new
//! device with all that was on it and draws the frame again, with waits in
//! between if that fails too ([`Rebuilds`]). Readers get the new device from
//! [`CurrentDevice`]. A frame that couldn't be drawn is logged, by its error
//! code alone, and its show is sent as not drawn ([`Presented::drawn`]).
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
use std::time::Instant;

use hootkey_core::{GlobalPoint, Monitor, MonitorId, PhysicalKey, Point, Timestamp};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter1;
use windows::core::HRESULT;
use windows_numerics::Vector2;

use crate::recovery::{Failures, Rebuilds};
use crate::{
    Hint, OverlayError, OverlayRenderer, Presented, SHADOW_BLUR, SHADOW_OFFSET, label_origin,
};
pub use gpu::OverlayDevice;
use gpu::{Brush, Canvas, GpuError, Layout, Text, outputs};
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
    /// Lose the device, as a GPU reset would.
    #[cfg(feature = "device-loss")]
    LoseDevice,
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

/// How often a render thread let a lost device go, and the device it has
/// now, if any.
#[derive(Default)]
struct Devices {
    let_go: u64,
    now: Option<gpu::Device>,
}

type Losses = Arc<Mutex<Devices>>;

/// One more for each loss, from the loss on: the render thread needn't have
/// noticed it yet.
fn count_losses(losses: &Losses) -> u64 {
    let d = losses.lock().unwrap_or_else(PoisonError::into_inner);
    d.let_go + u64::from(d.now.as_ref().is_some_and(|d| d.lost().is_some()))
}

/// A monitor's [`OverlayDevice`] as it is now: after a GPU reset the overlay
/// makes another, and one kept from before can only fail.
#[derive(Clone, Debug)]
pub struct CurrentDevice(Arc<Mutex<OverlayDevice>>);

impl CurrentDevice {
    fn new(d: OverlayDevice) -> Self {
        Self(Arc::new(Mutex::new(d)))
    }

    /// Ask again for each read. Right after a loss it is still the lost one.
    pub fn get(&self) -> OverlayDevice {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, d: OverlayDevice) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = d;
    }
}

struct OverlayThread {
    monitor: MonitorId,
    tid: u32,
    commands: Sender<Command>,
    handle: JoinHandle<()>,
    device: Option<CurrentDevice>,
    drawn: Drawn,
    losses: Losses,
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
    /// to the compositor or couldn't be drawn.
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
    pub fn device(&self, monitor: MonitorId) -> Option<CurrentDevice> {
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
    /// next show. Suspended ones stay where they are. One whose device was
    /// lost makes a new one, so that the next show needn't.
    pub fn raise_if_covered(&self) {
        for t in &self.threads {
            t.send(Command::Raise);
        }
    }

    /// A number that grows when any overlay loses its device, and with it
    /// what was on screen. A render thread notices that only at its next
    /// frame, and then draws the same again: compare this before and after
    /// to know that a dot stayed up in between.
    pub fn losses(&self) -> u64 {
        self.threads.iter().map(|t| count_losses(&t.losses)).sum()
    }

    /// Loses every overlay's device, as a GPU reset would, and nothing
    /// outside this program: to see them come back.
    #[cfg(feature = "device-loss")]
    pub fn lose_devices(&self) {
        for t in &self.threads {
            t.send(Command::LoseDevice);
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
            let (drawn, losses) = (Drawn::default(), Losses::default());
            let options = Options {
                style,
                marker,
                readable: self.readable,
                drawn: Arc::clone(&drawn),
                losses: Arc::clone(&losses),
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
                losses,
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

/// How a render thread draws, and where it says which dot it drew and which
/// device it has.
struct Options {
    style: Style,
    marker: bool,
    readable: bool,
    drawn: Drawn,
    losses: Losses,
}

/// The thread's id, and its device if the overlay is readable.
type Ready = Result<(u32, Option<CurrentDevice>), OverlayError>;

/// Finds the GPU of the monitor with its top-left corner there.
type FindAdapter = fn((i32, i32)) -> Result<IDXGIAdapter1, GpuError>;
/// [`Canvas::new`], or one that stands in for it.
type MakeCanvas = fn(&Window, &IDXGIAdapter1, (u32, u32), bool) -> Result<Canvas, GpuError>;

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
    let renderer = gpu::adapter(adapter)
        .map_err(Into::into)
        .and_then(|a| Renderer::new(m, &a, gpu::adapter_at, options));
    let mut r = match renderer {
        Ok(r) => r,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    // Prewarm while the window is still hidden: lay out and draw the warm-up
    // texts (or at least one frame), then the empty frame the always-visible
    // window shows between invokes.
    r.attempt(|r| r.warm_up(warm_up));
    r.refresh(false, presented);
    let _ = ready.send(Ok((window::thread_id(), r.shared.clone())));
    window::message_loop(|| r.apply(commands.try_iter(), presented));
}

/// The canvas and the brushes made on it: what goes with a lost device, and
/// is made again.
struct Drawing {
    canvas: Canvas,
    fill: Brush,
    border: Brush,
    ink: Brush,
    typed_ink: Brush,
    /// Filled under the label, a keyline's width larger all round (D-056).
    keyline: Option<Brush>,
    /// Rings of the shadow, the widest first.
    shadow: Option<[Brush; SHADOW_RINGS]>,
    /// The measuring marker's even and odd brushes, when it is on.
    markers: Option<[Brush; 2]>,
    /// Calibration's, made when they are first needed.
    solid: Option<Solid>,
}

impl Drawing {
    fn new(canvas: Canvas, style: &Style, marker: bool) -> Result<Self, GpuError> {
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
            markers,
            solid: None,
            canvas,
        })
    }
}

struct Renderer {
    // Dropped first, so the window is gone before what it shows.
    window: Window,
    /// What draws, or why it couldn't be made again after a loss.
    drawing: Result<Drawing, GpuError>,
    monitor: MonitorId,
    origin: (i32, i32),
    size: (u32, u32),
    scale: f32,
    style: Style,
    marker: bool,
    find_adapter: FindAdapter,
    /// The canvas's device for readers, if the overlay is readable.
    shared: Option<CurrentDevice>,
    rebuilds: Rebuilds,
    failures: Failures,
    text: Text,
    /// Calibration's text, made when it is first needed.
    captions: Option<Text>,
    hints: Vec<Hint>,
    typed: Vec<PhysicalKey>,
    /// Calibration's dot, if any, and its caption, or a note.
    target: Option<(Option<Point>, String)>,
    /// The [`Command::Target`] that set `target`.
    request: u64,
    /// The dot on screen and when it first was, for
    /// [`OverlayRenderer::target_drawn`].
    drawn: Drawn,
    losses: Losses,
    shown: bool,
    suspended: bool,
    /// Shows so far, for the marker's colour and [`Presented::show`].
    shows: u64,
}

impl Renderer {
    fn new(
        m: &Monitor,
        adapter: &IDXGIAdapter1,
        find_adapter: FindAdapter,
        options: Options,
    ) -> Result<Self, OverlayError> {
        let Options {
            style,
            marker,
            readable,
            drawn,
            losses,
        } = options;
        let (size, scale) = (m.size_px, m.scale);
        let window = Window::new(m)?;
        let canvas = Canvas::new(&window, adapter, size, readable)?;
        losses.lock().unwrap_or_else(PoisonError::into_inner).now = Some(canvas.device().clone());
        Ok(Self {
            shared: canvas.shared().map(CurrentDevice::new),
            drawing: Ok(Drawing::new(canvas, &style, marker)?),
            window,
            monitor: m.id,
            origin: (m.origin.x as i32, m.origin.y as i32),
            size,
            scale,
            style,
            marker,
            find_adapter,
            rebuilds: Rebuilds::default(),
            failures: Failures::default(),
            text: Text::new(style.font_size * scale, style.font)?,
            captions: None,
            hints: Vec::new(),
            typed: Vec::new(),
            target: None,
            request: 0,
            drawn,
            losses,
            shown: false,
            suspended: false,
            shows: 0,
        })
    }

    /// Why the device was lost, if it was, or why there has been none since.
    fn lost(&self) -> Option<HRESULT> {
        match &self.drawing {
            Ok(d) => d.canvas.device().lost(),
            Err(e) => Some(e.code),
        }
    }

    /// Runs `draw`, and if the device was lost, once more on a new one. False
    /// if the frame didn't reach the compositor, which the log then says.
    fn attempt(&mut self, draw: impl Fn(&mut Self) -> Result<(), GpuError>) -> bool {
        let Err(mut e) = draw(self) else {
            return true;
        };
        let hex = |code: HRESULT| format!("{:#010x}", code.0);
        let (now, reason) = (Instant::now(), self.lost());
        let mut rebuild = None;
        if (reason.is_some() || e.is_lost()) && self.rebuilds.due(now) {
            match self.rebuild(Canvas::new) {
                Ok(()) => {
                    tracing::warn!(
                        monitor = self.monitor.0,
                        call = e.call,
                        code = hex(e.code),
                        reason = reason.map(hex),
                        ms = now.elapsed().as_millis() as u64,
                        "the overlay's device was lost; made a new one"
                    );
                    match draw(self) {
                        Ok(()) => return true,
                        Err(again) => e = again,
                    }
                }
                Err(e) => rebuild = Some(format!("{}: {}", e.call, hex(e.code))),
            }
        }
        if let Some(frames) = self.failures.count(now) {
            tracing::warn!(
                monitor = self.monitor.0,
                frames,
                call = e.call,
                code = hex(e.code),
                reason = reason.map(hex),
                rebuild,
                "the overlay couldn't draw"
            );
        }
        false
    }

    /// Makes the device again with `canvas`, and all that was on it. Text
    /// lasts.
    fn rebuild(&mut self, canvas: MakeCanvas) -> Result<(), GpuError> {
        // The old canvas goes first, as a window takes only one, and what it
        // showed goes with it.
        self.drawing = Err(GpuError {
            call: "rebuilding",
            code: HRESULT(0),
        });
        self.clear_drawn();
        {
            let mut devices = self.losses.lock().unwrap_or_else(PoisonError::into_inner);
            devices.let_go += 1;
            devices.now = None;
        }
        let made = (self.find_adapter)(self.origin)
            .and_then(|a| canvas(&self.window, &a, self.size, self.shared.is_some()))
            .and_then(|c| Drawing::new(c, &self.style, self.marker));
        if let Ok(d) = &made {
            let now = Some(d.canvas.device().clone());
            self.losses
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .now = now;
            if let (Some(shared), Some(device)) = (&self.shared, d.canvas.shared()) {
                shared.set(device);
            }
        }
        let result = made.as_ref().map(|_| ()).map_err(|e| *e);
        self.drawing = made;
        result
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
                #[cfg(feature = "device-loss")]
                Command::LoseDevice => {
                    let lost = self.rebuild(Canvas::new_then_lost);
                    tracing::warn!(monitor = self.monitor.0, ?lost, "lost the device as asked");
                    continue;
                }
            }
            dirty = true;
        }
        if dirty || (raise && self.lost().is_some()) {
            self.refresh(showed || targeted, presented);
        }
        if raise && !self.suspended {
            self.window.raise_if_covered();
        }
    }

    /// Puts the current hints, calibration's target, or nothing, on screen.
    fn refresh(&mut self, showed: bool, presented: Option<&Sender<Presented>>) {
        if let Some((at, text)) = self.target.clone() {
            if self.attempt(|r| r.render_target(at, &text)) {
                if showed {
                    self.window.raise_if_covered();
                }
                self.set_window_shown(true);
                self.drew(at);
            }
            return;
        }
        if self.hints.is_empty() {
            let cleared = self.attempt(Self::present_empty);
            // Suspended windows are really hidden between invokes. So is one
            // that couldn't be cleared, as its last hints may still be up.
            self.set_window_shown(cleared && !self.suspended);
            return;
        }
        let drawn = self.attempt(Self::render);
        if showed && let Some(tx) = presented {
            let _ = tx.send(Presented {
                monitor: self.monitor,
                at: Timestamp::now(),
                drawn,
                show: self.shows,
            });
        }
        if drawn {
            if showed {
                // After the frame: a raise before it delays it more (D-023).
                self.window.raise_if_covered();
            }
            // Render first, then show: a suspended window never shows a stale frame.
            self.set_window_shown(true);
        }
    }

    /// The current hints that still match what has been typed.
    fn render(&mut self) -> Result<(), GpuError> {
        let typed = self.typed.len();
        let items: Vec<(String, Point)> = self
            .hints
            .iter()
            .filter(|h| h.label.starts_with(&self.typed))
            .map(|h| (h.text(), h.anchor))
            .collect();
        self.draw(&items, typed, true)
    }

    /// Lays out and draws `texts` once in a grid, while the window is still
    /// hidden: the first real show then finds its layouts cached and its
    /// glyphs rasterised.
    fn warm_up(&mut self, texts: &[String]) -> Result<(), GpuError> {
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
        self.draw(&items, 0, false)
    }

    /// Draws one label per item at its anchor; the first `typed` glyphs of
    /// each get the typed ink. The marker, if it is on and `marked`, goes on
    /// top.
    fn draw(
        &mut self,
        items: &[(String, Point)],
        typed: usize,
        marked: bool,
    ) -> Result<(), GpuError> {
        let d = self.drawing.as_ref().map_err(|e| *e)?;
        let marker = d
            .markers
            .as_ref()
            .filter(|_| marked)
            .map(|m| &m[usize::from(!self.shows.is_multiple_of(2))]);
        let s = self.scale;
        let st = self.style;
        let (pad_x, pad_y, radius) = (st.pad_x * s, st.pad_y * s, st.radius * s);
        // At least a pixel, so it doesn't fade to a smear.
        let border_w = (st.border_width > 0.0).then(|| (st.border_width * s).max(1.0));
        // The border is stroked on the box's edge, half of it outside; the
        // keyline goes round that.
        let edge = border_w.unwrap_or(0.0) / 2.0 + st.keyline_width() * s;
        let labels = &mut self.text;
        d.canvas.frame(|frame| {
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
                    l.ink_first(typed as u32, &d.typed_ink);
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
                if let Some(rings) = &d.shadow {
                    // Three rings, each wider and fainter, give the blur's
                    // fall-off without an effect.
                    for (ring, at) in rings.iter().zip(SHADOW_RINGS_AT) {
                        let r = grown(&rounded, edge + at * SHADOW_BLUR * s, SHADOW_OFFSET * s);
                        frame.fill_rounded(&r, ring);
                    }
                }
                if let Some(keyline) = &d.keyline {
                    // Filled under the box, so that no gap shows between it
                    // and the border at the corners.
                    frame.fill_rounded(&grown(&rounded, edge, 0.0), keyline);
                }
                frame.fill_rounded(&rounded, &d.fill);
                if let Some(w) = border_w {
                    frame.stroke_rounded(&rounded, &d.border, w);
                }
                let text_at = Vector2 {
                    X: rect.left + pad_x,
                    Y: rect.top + pad_y,
                };
                frame.text(text_at, &layout, &d.ink);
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

    fn present_empty(&mut self) -> Result<(), GpuError> {
        let d = self.drawing.as_ref().map_err(|e| *e)?;
        d.canvas.frame(|_| {})
    }

    /// Calibration's dot at `at`, if any, with `text` in a panel under it,
    /// or above it near the monitor's bottom; without a dot, the panel at
    /// the monitor's middle. In the labels' colours, so it reads on light
    /// and dark screens alike, made opaque, with the labels' keyline round
    /// it if they have one.
    fn render_target(&mut self, at: Option<Point>, text: &str) -> Result<(), GpuError> {
        let d = self.drawing.as_mut().map_err(|e| *e)?;
        let s = self.scale;
        if self.captions.is_none() {
            self.captions = Some(Text::new(CAPTION_SIZE * s, self.style.font)?);
        }
        if d.solid.is_none() {
            let opaque = |[r, g, b, _]: [f32; 4]| [r, g, b, 1.0];
            d.solid = Some(Solid {
                fill: d.canvas.brush(opaque(self.style.fill))?,
                border: d.canvas.brush(opaque(self.style.border))?,
                ink: d.canvas.brush(opaque(self.style.ink))?,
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
            return Err(GpuError {
                call: "laying out the caption",
                code: E_FAIL,
            });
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
        d.canvas.frame(|frame| {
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
                if let Some(keyline) = &d.keyline {
                    frame.fill_rounded(&circle(dot_r + border_w + keyline_w), keyline);
                }
                if let Some(solid) = &d.solid {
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
                if let Some(keyline) = &d.keyline {
                    let edge = border_w / 2.0 + keyline_w;
                    frame.fill_rounded(&grown(&rounded, edge, 0.0), keyline);
                }
                let text_at = Vector2 {
                    X: rect.left + pad,
                    Y: rect.top + pad,
                };
                if let Some(solid) = &d.solid {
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
            losses: Losses::default(),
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

    fn software(_: (i32, i32)) -> Result<IDXGIAdapter1, GpuError> {
        Ok(gpu::software())
    }

    /// As while a driver is being replaced.
    fn no_gpu(_: (i32, i32)) -> Result<IDXGIAdapter1, GpuError> {
        Err(GpuError {
            call: "finding the monitor's output",
            code: windows::Win32::Graphics::Dxgi::DXGI_ERROR_NOT_FOUND,
        })
    }

    /// A readable overlay's renderer on the software adapter. Its window is
    /// far off every screen, so nothing of it is ever seen.
    fn renderer() -> Renderer {
        let monitor = Monitor {
            id: MonitorId(1),
            name: "test".into(),
            size_px: (200, 100),
            scale: 1.0,
            origin: GlobalPoint::new(-20_000.0, -20_000.0),
            px_per_global: 1.0,
            primary: false,
        };
        let options = Options {
            style: Style::default(),
            marker: true,
            readable: true,
            drawn: Drawn::default(),
            losses: Losses::default(),
        };
        Renderer::new(&monitor, &gpu::software(), software, options).unwrap()
    }

    fn lose(r: &mut Renderer) {
        r.rebuild(Canvas::new_pretending_lost).unwrap();
        assert!(r.lost().is_some());
    }

    /// Sends `c` as the overlay would. What became of its show, if it was one.
    fn apply(r: &mut Renderer, c: Command) -> Option<bool> {
        let (tx, rx) = channel();
        r.apply([c].into_iter(), Some(&tx));
        rx.try_iter().next().map(|p: Presented| p.drawn)
    }

    fn show(r: &mut Renderer) -> Option<bool> {
        let label = hootkey_core::Label::new(&[PhysicalKey::KeyA]).unwrap();
        let hint = Hint {
            label,
            glyphs: ['A'; hootkey_core::Label::MAX_LEN],
            anchor: Point::new(10, 10),
            target: hootkey_core::Rect::new(10, 10, 20, 20),
        };
        apply(r, Command::Show(vec![hint]))
    }

    #[test]
    fn the_next_show_after_a_loss_is_drawn_on_a_new_device_that_readers_get() {
        let mut r = renderer();
        let readers = r.shared.clone().unwrap();
        assert_eq!(show(&mut r), Some(true));
        for _ in 0..2 {
            lose(&mut r);
            let lost = readers.get().device;
            r.rebuilds = Rebuilds::default();
            assert_eq!(show(&mut r), Some(true));
            assert_eq!(r.lost(), None);
            assert!(readers.get().device != lost, "readers have the lost one");
        }
    }

    #[test]
    fn a_dot_and_a_note_are_drawn_after_a_loss() {
        let mut r = renderer();
        let mut target = |at, n| {
            lose(&mut r);
            r.rebuilds = Rebuilds::default();
            apply(&mut r, Command::Target(at, "Look here".into(), n));
            let drawn = *r.drawn.lock().unwrap();
            drawn.is_some_and(|d| d.request == n)
        };
        assert!(target(Some(Point::new(50, 20)), 1));
        assert!(target(None, 2));
    }

    #[test]
    fn a_loss_counts_once_from_when_it_happens_and_a_new_device_changes_nothing() {
        let mut r = renderer();
        let losses = Arc::clone(&r.losses);
        let dot = |n| Command::Target(Some(Point::new(50, 20)), "Look here".into(), n);
        apply(&mut r, dot(1));
        assert_eq!(count_losses(&losses), 0);

        // One for the device `lose` lets go, and one for the lost one it
        // makes, which nothing has drawn on.
        lose(&mut r);
        assert_eq!(count_losses(&losses), 2);
        apply(&mut r, dot(2));
        assert_eq!((r.lost(), count_losses(&losses)), (None, 2));

        // Without a GPU to make another on, it counts too.
        lose(&mut r);
        (r.find_adapter, r.rebuilds) = (no_gpu, Rebuilds::default());
        apply(&mut r, dot(3));
        assert!(r.lost().is_some());
        assert_eq!(count_losses(&losses), 4);
    }

    #[test]
    fn a_dot_that_went_with_its_device_no_longer_counts_as_drawn() {
        let mut r = renderer();
        let dot = |text: &str| Command::Target(Some(Point::new(50, 20)), text.into(), 1);
        apply(&mut r, dot("Look here"));
        assert!(r.drawn.lock().unwrap().is_some());
        lose(&mut r);
        r.find_adapter = no_gpu;
        apply(&mut r, dot("Now here"));
        assert!(r.drawn.lock().unwrap().is_none());
    }

    #[test]
    fn a_device_lost_between_invokes_is_made_again_when_an_app_comes_to_the_front() {
        let mut r = renderer();
        let first = r.shared.as_ref().unwrap().get().device;
        apply(&mut r, Command::Raise);
        assert!(r.shared.as_ref().unwrap().get().device == first);
        lose(&mut r);
        apply(&mut r, Command::Raise);
        assert_eq!(r.lost(), None);
    }

    #[test]
    fn without_a_gpu_a_show_is_sent_as_not_drawn_and_the_next_one_tries_again() {
        let mut r = renderer();
        assert_eq!(show(&mut r), Some(true));
        assert!(r.shown);
        lose(&mut r);
        r.find_adapter = no_gpu;
        assert_eq!(show(&mut r), Some(false));
        assert_eq!(r.lost(), Some(no_gpu((0, 0)).unwrap_err().code));
        // Nothing can clear it, so it is really hidden.
        apply(&mut r, Command::Hide);
        assert!(!r.shown);
        r.find_adapter = software;
        r.rebuilds = Rebuilds::default();
        assert_eq!(show(&mut r), Some(true));
        assert!(r.shown);
    }

    #[test]
    fn a_device_lost_again_at_once_waits_for_its_turn() {
        let mut r = renderer();
        lose(&mut r);
        // As if one had just been made, however slowly this test runs.
        let soon = Instant::now() + Rebuilds::HELD;
        assert!(r.rebuilds.due(soon));
        assert_eq!(show(&mut r), Some(false));
        assert!(r.lost().is_some());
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
