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
//! The process must be per-monitor DPI aware (v2) before [`monitors`] or
//! [`WinOverlay::prepare`] runs, so all sizes are physical pixels.

pub(crate) mod gpu;
mod window;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use hootkey_core::{GlobalPoint, Monitor, MonitorId, PhysicalKey, Point, Timestamp};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;
use windows_numerics::Vector2;

use crate::{Hint, OverlayError, OverlayRenderer, Presented, label_origin};
use gpu::{Brush, Canvas, Text, outputs};
use window::Window;
pub use window::set_dpi_aware;

pub(crate) fn os<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> OverlayError {
    move |e| OverlayError::Os(format!("{what}: {e}"))
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

/// How hints look. Sizes are in logical pixels and scaled per monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub font_size: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub radius: f32,
    /// Straight (not premultiplied) RGBA.
    pub fill: [f32; 4],
    pub border: [f32; 4],
    pub ink: [f32; 4],
    /// The part of a label that has already been typed.
    pub typed_ink: [f32; 4],
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font_size: 13.0,
            pad_x: 4.0,
            pad_y: 1.0,
            radius: 3.0,
            fill: [1.0, 0.85, 0.1, 1.0],
            border: [0.55, 0.42, 0.0, 1.0],
            ink: [0.1, 0.1, 0.1, 1.0],
            typed_ink: [0.55, 0.42, 0.0, 1.0],
        }
    }
}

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

/// The monitor a full-screen window in front covers, if any: the foreground
/// window exactly covers one monitor and isn't the desktop, the taskbar or
/// one of our overlays. The overlay on that monitor should be suspended.
pub fn fullscreen_monitor(monitors: &[Monitor]) -> Option<MonitorId> {
    let (r, class) = window::foreground()?;
    if matches!(
        class.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "HootkeyOverlay"
    ) {
        return None;
    }
    monitors
        .iter()
        .find(|m| {
            let (x, y) = (m.origin.x as i32, m.origin.y as i32);
            let (w, h) = (m.size_px.0 as i32, m.size_px.1 as i32);
            (r.left, r.top, r.right, r.bottom) == (x, y, x + w, y + h)
        })
        .map(|m| m.id)
}

enum Command {
    Show(Vec<Hint>),
    Filter(Vec<PhysicalKey>),
    Hide,
    Suspend(bool),
    Raise,
}

struct OverlayThread {
    monitor: MonitorId,
    tid: u32,
    commands: Sender<Command>,
    handle: JoinHandle<()>,
}

impl OverlayThread {
    fn send(&self, c: Command) {
        if self.commands.send(c).is_ok() {
            window::wake(self.tid);
        }
    }
}

/// The overlays for all monitors. Lives on the engine's thread and talks to
/// one render thread per monitor.
pub struct WinOverlay {
    style: Style,
    presented: Option<Sender<Presented>>,
    warm_up: Arc<Vec<String>>,
    marker: bool,
    threads: Vec<OverlayThread>,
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
            threads: Vec::new(),
        }
    }

    /// Paints the measuring [`MARKER`] with every show, for
    /// [`crate::measure::MarkerObserver`]. Takes effect at the next
    /// [`OverlayRenderer::prepare`].
    pub fn set_marker(&mut self, on: bool) {
        self.marker = on;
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

    fn thread(&self, monitor: MonitorId) -> Result<&OverlayThread, OverlayError> {
        self.threads
            .iter()
            .find(|t| t.monitor == monitor)
            .ok_or(OverlayError::UnknownMonitor(monitor))
    }

    fn stop(&mut self) {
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
            let handle = thread::Builder::new()
                .name(format!("hootkey-overlay-{}", m.id.0))
                .spawn(move || {
                    run(
                        &monitor,
                        adapter,
                        style,
                        marker,
                        &warm_up,
                        &rx,
                        presented.as_ref(),
                        &ready_tx,
                    );
                })
                .map_err(|e| {
                    OverlayError::Os(format!("spawning the overlay thread for {}: {e}", m.name))
                })?;
            let tid = ready_rx
                .recv()
                .map_err(|_| OverlayError::Os(format!("overlay thread for {} died", m.name)))??;
            self.threads.push(OverlayThread {
                monitor: m.id,
                tid,
                commands: tx,
                handle,
            });
        }
        Ok(())
    }

    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError> {
        self.thread(monitor)?.send(Command::Show(hints.to_vec()));
        Ok(())
    }

    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError> {
        for t in &self.threads {
            t.send(Command::Filter(typed.to_vec()));
        }
        Ok(())
    }

    fn hide_all(&mut self) {
        for t in &self.threads {
            t.send(Command::Hide);
        }
    }
}

/// One monitor's render thread.
#[expect(
    clippy::too_many_arguments,
    reason = "one call site, with plain values"
)]
fn run(
    m: &Monitor,
    adapter: u32,
    style: Style,
    marker: bool,
    warm_up: &[String],
    commands: &Receiver<Command>,
    presented: Option<&Sender<Presented>>,
    ready: &Sender<Result<u32, OverlayError>>,
) {
    let mut r = match Renderer::new(m, adapter, style, marker) {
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
    let _ = ready.send(Ok(window::thread_id()));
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
    text: Text,
    hints: Vec<Hint>,
    typed: Vec<PhysicalKey>,
    shown: bool,
    suspended: bool,
    /// The measuring marker's even and odd brushes, when it is on.
    markers: Option<[Brush; 2]>,
    /// Shows so far, for the marker's colour and [`Presented::show`].
    shows: u64,
}

impl Renderer {
    fn new(
        m: &Monitor,
        adapter_index: u32,
        style: Style,
        marker: bool,
    ) -> Result<Self, OverlayError> {
        let (size, scale) = (m.size_px, m.scale);
        let window = Window::new(m)?;
        let canvas = Canvas::new(&window, adapter_index, size)?;
        let marker_brush = |show: u64| {
            let [r, g, b] = marker_rgb(show).map(|c| f32::from(c) / 255.0);
            canvas.brush([r, g, b, 1.0])
        };
        let markers = if marker {
            Some([marker_brush(0)?, marker_brush(1)?])
        } else {
            None
        };
        Ok(Self {
            fill: canvas.brush(style.fill)?,
            border: canvas.brush(style.border)?,
            ink: canvas.brush(style.ink)?,
            typed_ink: canvas.brush(style.typed_ink)?,
            text: Text::new(style.font_size * scale)?,
            window,
            canvas,
            size,
            scale,
            style,
            hints: Vec::new(),
            typed: Vec::new(),
            shown: false,
            suspended: false,
            markers,
            shows: 0,
        })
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
        for c in batch {
            match c {
                Command::Show(hints) => {
                    self.hints = hints;
                    self.typed.clear();
                    self.shows += 1;
                    showed = true;
                }
                Command::Filter(typed) => self.typed = typed,
                Command::Hide => self.hints.clear(),
                Command::Suspend(s) => self.suspended = s,
                Command::Raise => {
                    raise = true;
                    continue;
                }
            }
            dirty = true;
        }
        if dirty {
            self.refresh(showed, monitor, presented);
        }
        if raise && !self.suspended {
            self.window.raise_if_covered();
        }
    }

    /// Puts the current hints, or none, on screen.
    fn refresh(&mut self, showed: bool, monitor: MonitorId, presented: Option<&Sender<Presented>>) {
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
                frame.fill_rounded(&rounded, &self.fill);
                frame.stroke_rounded(&rounded, &self.border, s.max(1.0));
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_numbers_come_from_the_device_name() {
        assert_eq!(display_number(r"\\.\DISPLAY5"), Some(5));
        assert_eq!(display_number(r"\\.\DISPLAY12"), Some(12));
        assert_eq!(display_number("no digits"), None);
    }
}
