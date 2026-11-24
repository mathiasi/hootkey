// SPDX-License-Identifier: GPL-3.0-or-later
//! The Windows overlay (D-011): Spike A's native renderer, one per monitor.
//!
//! Each monitor gets a window with `WS_EX_NOREDIRECTIONBITMAP | TOPMOST |
//! TOOLWINDOW | NOACTIVATE | LAYERED | TRANSPARENT`, hosting a DirectComposition
//! flip swap chain that Direct2D and DirectWrite draw into. Its D3D11 device
//! is on the GPU that drives the monitor, and it has a render thread of its
//! own. The window stays shown; "hiding" presents an empty frame. While a
//! full-screen app is in front on its monitor, the window is suspended
//! (really hidden), and a show then renders before showing the window.
//!
//! The process must be per-monitor DPI aware (v2) before [`monitors`] or
//! [`WinOverlay::prepare`] runs, so all sizes are physical pixels.

#![allow(
    unsafe_code,
    reason = "the overlay windows, Direct3D, Direct2D and DirectComposition"
)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use hootkey_core::{GlobalPoint, Monitor, MonitorId, PhysicalKey, Point, Timestamp};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWriteCreateFactory,
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter1, IDXGIDevice,
    IDXGIFactory1, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW,
    GetForegroundWindow, GetMessageW, GetWindowRect, LWA_ALPHA, MSG, PostThreadMessageW,
    RegisterClassW, RemovePropW, SW_HIDE, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetPropW,
    ShowWindow, TranslateMessage, WM_APP, WM_NCDESTROY, WM_QUIT, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Interface, PCWSTR, w};
use windows_numerics::Vector2;

use crate::{Hint, OverlayError, OverlayRenderer, Presented, label_origin};

/// Posted to an overlay thread when commands are waiting on its channel.
const WM_APP_COMMANDS: u32 = WM_APP + 1;
const CLASS: PCWSTR = w!("HootkeyOverlay");
/// Tells the shell that a window covering a whole monitor isn't a
/// full-screen app, and not to guess either (the remarks for
/// `ITaskbarList2::MarkFullscreenWindow`). Set before the window is shown.
const NON_RUDE: PCWSTR = w!("NonRudeHWND");

fn os<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> OverlayError {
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

/// Where a monitor's output is in DXGI, to put its device on the right GPU.
pub(crate) struct Output {
    pub(crate) adapter_index: u32,
    pub(crate) output_index: u32,
    pub(crate) desktop: RECT,
    device_name: String,
    hmonitor: HMONITOR,
}

pub(crate) fn outputs() -> Result<Vec<Output>, OverlayError> {
    let mut found = Vec::new();
    // SAFETY: DXGI enumeration; the loops end at the first error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(os("CreateDXGIFactory1"))?;
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if let Ok(desc) = output.GetDesc()
                    && desc.AttachedToDesktop.as_bool()
                {
                    found.push(Output {
                        adapter_index: a,
                        output_index: o,
                        desktop: desc.DesktopCoordinates,
                        device_name: wide(&desc.DeviceName),
                        hmonitor: desc.Monitor,
                    });
                }
                o += 1;
            }
            a += 1;
        }
    }
    Ok(found)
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
        let (mut dx, mut dy) = (96, 96);
        // SAFETY: out-pointers valid for the call.
        let _ = unsafe { GetDpiForMonitor(o.hmonitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
        let r = o.desktop;
        out.push(Monitor {
            id: MonitorId(display_number(&o.device_name).unwrap_or(1000 + i as u32)),
            name: o.device_name,
            size_px: (
                u32::try_from(r.right - r.left).unwrap_or(0),
                u32::try_from(r.bottom - r.top).unwrap_or(0),
            ),
            scale: dx as f32 / 96.0,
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
    let mut r = RECT::default();
    let mut class = [0u16; 64];
    // SAFETY: plain queries with valid out-pointers.
    let class = unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || GetWindowRect(fg, &mut r).is_err() {
            return None;
        }
        let n = GetClassNameW(fg, &mut class);
        wide(&class[..n.max(0) as usize])
    };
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
            // SAFETY: posting to that thread's queue; it drains the channel.
            let _ = unsafe { PostThreadMessageW(self.tid, WM_APP_COMMANDS, WPARAM(0), LPARAM(0)) };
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

    fn thread(&self, monitor: MonitorId) -> Result<&OverlayThread, OverlayError> {
        self.threads
            .iter()
            .find(|t| t.monitor == monitor)
            .ok_or(OverlayError::UnknownMonitor(monitor))
    }

    fn stop(&mut self) {
        for t in self.threads.drain(..) {
            // SAFETY: ends that thread's message loop; it destroys its window.
            let _ = unsafe { PostThreadMessageW(t.tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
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
            let handle = thread::spawn(move || {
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
            });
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
    // SAFETY: plain query.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));

    let mut msg = MSG::default();
    // SAFETY: this thread's message loop, for the window it owns.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_APP_COMMANDS {
                r.apply(commands.try_iter(), m.id, presented);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: our own window; its property goes before it does, and every
    // message is forwarded unchanged.
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemovePropW(hwnd, NON_RUDE);
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn color(c: [f32; 4]) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

struct Renderer {
    hwnd: HWND,
    size: (u32, u32),
    scale: f32,
    style: Style,
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    fill: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    ink: ID2D1SolidColorBrush,
    typed_ink: ID2D1SolidColorBrush,
    dwrite: IDWriteFactory,
    format: IDWriteTextFormat,
    /// One layout per label text, made on first use.
    layouts: HashMap<String, IDWriteTextLayout>,
    hints: Vec<Hint>,
    typed: Vec<PhysicalKey>,
    shown: bool,
    suspended: bool,
    /// The measuring marker's even and odd brushes, when it is on.
    markers: Option<[ID2D1SolidColorBrush; 2]>,
    /// Shows so far, for the marker's colour and [`Presented::show`].
    shows: u64,
    // Kept alive for the window's lifetime.
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: our own window, on the thread that made it.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

impl Renderer {
    fn new(
        m: &Monitor,
        adapter_index: u32,
        style: Style,
        marker: bool,
    ) -> Result<Self, OverlayError> {
        let (w, h) = m.size_px;
        let scale = m.scale;
        // SAFETY: standard Win32/DXGI/D3D/D2D/DComp creation calls with valid
        // arguments; every interface is owned by the returned struct.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).map_err(os("GetModuleHandleW"))?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(overlay_proc),
                hInstance: module.into(),
                lpszClassName: CLASS,
                ..Default::default()
            }); // Fails harmlessly after the first monitor.
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                CLASS,
                w!("hootkey hints"),
                WS_POPUP,
                m.origin.x as i32,
                m.origin.y as i32,
                w as i32,
                h as i32,
                None,
                None,
                Some(module.into()),
                None,
            )
            .map_err(os("CreateWindowExW"))?;
            // Without it, the shell may take the overlay for a full-screen
            // app, which can turn on Do Not Disturb. Hints work without it,
            // so a failure isn't worth stopping for.
            let _ = SetPropW(
                hwnd,
                NON_RUDE,
                Some(HANDLE(std::ptr::without_provenance_mut(1))),
            );
            // A layered window stays invisible until its attributes are set.
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
                .map_err(os("SetLayeredWindowAttributes"))?;
            // No fade when a suspended overlay is shown.
            let off = windows::core::BOOL(1);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                (&raw const off).cast(),
                size_of::<windows::core::BOOL>() as u32,
            );

            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(os("CreateDXGIFactory1"))?;
            let adapter: IDXGIAdapter1 = factory
                .EnumAdapters1(adapter_index)
                .map_err(os("EnumAdapters1"))?;
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .map_err(os("D3D11CreateDevice"))?;
            let d3d = device.ok_or(OverlayError::Os("D3D11CreateDevice gave no device".into()))?;
            let dxgi: IDXGIDevice = d3d.cast().map_err(os("IDXGIDevice"))?;
            let factory2: IDXGIFactory2 = adapter.GetParent().map_err(os("IDXGIFactory2"))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
                ..Default::default()
            };
            let swap = factory2
                .CreateSwapChainForComposition(&d3d, &desc, None)
                .map_err(os("CreateSwapChainForComposition"))?;

            let dcomp: IDCompositionDevice =
                DCompositionCreateDevice(&dxgi).map_err(os("DCompositionCreateDevice"))?;
            let target = dcomp
                .CreateTargetForHwnd(hwnd, true)
                .map_err(os("CreateTargetForHwnd"))?;
            let visual = dcomp.CreateVisual().map_err(os("CreateVisual"))?;
            visual.SetContent(&swap).map_err(os("SetContent"))?;
            target.SetRoot(&visual).map_err(os("SetRoot"))?;
            dcomp.Commit().map_err(os("Commit"))?;

            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(os("D2D1CreateFactory"))?;
            let dc = d2d
                .CreateDevice(&dxgi)
                .and_then(|d| d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE))
                .map_err(os("CreateDeviceContext"))?;
            let surface: IDXGISurface = swap.GetBuffer(0).map_err(os("GetBuffer"))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bitmap = dc
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))
                .map_err(os("CreateBitmapFromDxgiSurface"))?;
            dc.SetTarget(&bitmap);

            let brush = |c| {
                dc.CreateSolidColorBrush(&color(c), None)
                    .map_err(os("CreateSolidColorBrush"))
            };
            let (fill, border, ink, typed_ink) = (
                brush(style.fill)?,
                brush(style.border)?,
                brush(style.ink)?,
                brush(style.typed_ink)?,
            );
            let marker_brush = |show: u64| {
                let [r, g, b] = marker_rgb(show).map(|c| f32::from(c) / 255.0);
                brush([r, g, b, 1.0])
            };
            let markers = if marker {
                Some([marker_brush(0)?, marker_brush(1)?])
            } else {
                None
            };
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(os("DWriteCreateFactory"))?;
            let format = dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    style.font_size * scale,
                    w!("en-us"),
                )
                .map_err(os("CreateTextFormat"))?;

            Ok(Self {
                hwnd,
                size: (w, h),
                scale,
                style,
                swap,
                dc,
                fill,
                border,
                ink,
                typed_ink,
                dwrite,
                format,
                layouts: HashMap::new(),
                hints: Vec::new(),
                typed: Vec::new(),
                shown: false,
                suspended: false,
                markers,
                shows: 0,
                _dcomp: dcomp,
                _target: target,
                _visual: visual,
            })
        }
    }

    fn set_window_shown(&mut self, shown: bool) {
        if self.shown != shown {
            // SAFETY: our own window; SW_SHOWNOACTIVATE never takes focus.
            let _ =
                unsafe { ShowWindow(self.hwnd, if shown { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
            self.shown = shown;
        }
    }

    /// Applies a batch of commands and renders once.
    fn apply(
        &mut self,
        batch: impl Iterator<Item = Command>,
        monitor: MonitorId,
        presented: Option<&Sender<Presented>>,
    ) {
        let (mut dirty, mut showed) = (false, false);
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
            }
            dirty = true;
        }
        if !dirty {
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
            // Render first, then show: a suspended window never shows a stale frame.
            self.set_window_shown(true);
        }
    }

    fn layout(&mut self, text: &str) -> Option<IDWriteTextLayout> {
        if let Some(l) = self.layouts.get(text) {
            return Some(l.clone());
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a plain DirectWrite factory call with valid arguments.
        let layout = unsafe {
            self.dwrite
                .CreateTextLayout(&wide, &self.format, 1000.0, 200.0)
                .ok()?
        };
        self.layouts.insert(text.to_string(), layout.clone());
        Some(layout)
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
        marker: Option<&ID2D1SolidColorBrush>,
    ) -> Result<(), OverlayError> {
        let s = self.scale;
        let st = self.style;
        let (pad_x, pad_y, radius) = (st.pad_x * s, st.pad_y * s, st.radius * s);
        // SAFETY: drawing on the device context this struct owns, between
        // BeginDraw and EndDraw; every layout outlives its draw call.
        unsafe {
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color([0.0; 4])));
            for (text, anchor) in items {
                let Some(layout) = self.layout(text) else {
                    continue;
                };
                // The typed part gets its own ink: a fresh layout, since the
                // cached one is shared by every invoke.
                let layout = if typed == 0 {
                    layout
                } else {
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let Ok(l) = self
                        .dwrite
                        .CreateTextLayout(&wide, &self.format, 1000.0, 200.0)
                    else {
                        continue;
                    };
                    let range = DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: typed as u32,
                    };
                    let _ = l.SetDrawingEffect(&self.typed_ink, range);
                    l
                };
                let mut metrics = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut metrics).is_err() {
                    continue;
                }
                let w = metrics.widthIncludingTrailingWhitespace + 2.0 * pad_x;
                let hh = metrics.height + 2.0 * pad_y;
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
                self.dc.FillRoundedRectangle(&rounded, &self.fill);
                self.dc
                    .DrawRoundedRectangle(&rounded, &self.border, s.max(1.0), None);
                self.dc.DrawTextLayout(
                    Vector2 {
                        X: rect.left + pad_x,
                        Y: rect.top + pad_y,
                    },
                    &layout,
                    &self.ink,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
            if let Some(brush) = marker {
                let (x, y, side) = (MARKER.0 as f32, MARKER.1 as f32, MARKER.2 as f32);
                let patch = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + side,
                    bottom: y + side,
                };
                self.dc.FillRectangle(&patch, brush);
            }
            self.dc.EndDraw(None, None).map_err(os("EndDraw"))?;
            self.swap
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(os("Present"))
        }
    }

    fn present_empty(&mut self) -> Result<(), OverlayError> {
        // SAFETY: drawing on the device context this struct owns.
        unsafe {
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color([0.0; 4])));
            self.dc.EndDraw(None, None).map_err(os("EndDraw"))?;
            self.swap
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(os("Present"))
        }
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
