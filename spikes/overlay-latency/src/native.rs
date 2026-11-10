// SPDX-License-Identifier: GPL-3.0-or-later
//! Candidate 2: a native overlay per monitor. DirectComposition hosts a flip
//! swap chain that Direct2D and DirectWrite draw into. The window is created
//! once, hidden, click-through and never activated. Its D3D11 device is on
//! the GPU that drives the monitor, so composition needs no cross-GPU copy.

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, LWA_ALPHA, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SetLayeredWindowAttributes, ShowWindow, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Interface, PCWSTR, Result, w};
use windows_numerics::Vector2;

use crate::common::{self, Hint, MARKER, Monitor};

unsafe extern "system" fn overlay_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwarding our own window's messages unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub struct NativeOverlay {
    pub hwnd: HWND,
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    fill: ID2D1SolidColorBrush,
    ink: ID2D1SolidColorBrush,
    marker: ID2D1SolidColorBrush,
    format: IDWriteTextFormat,
    /// `--text layouts`: one prebuilt layout per label instead of DrawText per hint.
    layouts: Option<std::collections::HashMap<String, IDWriteTextLayout>>,
    scale: f32,
    // Kept alive for the window's lifetime.
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

impl NativeOverlay {
    /// Creates the hidden overlay for `m`. Call on the thread that runs the
    /// message loop.
    pub fn new(m: &Monitor, cached_layouts: bool, no_transitions: bool) -> Result<Self> {
        // SAFETY: standard Win32/DXGI/D2D/DComp creation calls with valid arguments;
        // every interface is owned by the returned struct.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null())?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(overlay_proc),
                hInstance: module.into(),
                lpszClassName: w!("HootkeyNativeOverlay"),
                ..Default::default()
            };
            RegisterClassW(&class); // Fails harmlessly after the first monitor.
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                w!("HootkeyNativeOverlay"),
                w!("hootkey-overlay-native"),
                WS_POPUP,
                m.x,
                m.y,
                m.w,
                m.h,
                None,
                None,
                Some(module.into()),
                None,
            )?;
            // A layered window stays invisible until its attributes are set.
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            if no_transitions {
                // No show/hide animation: the hints should appear in one frame.
                let off = windows::core::BOOL(1);
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_TRANSITIONS_FORCEDISABLED,
                    (&raw const off).cast(),
                    size_of::<windows::core::BOOL>() as u32,
                )?;
            }

            let adapter = common::adapter(m.adapter_index)?;
            let (d3d, _) = common::device(&adapter)?;
            let dxgi: IDXGIDevice = d3d.cast()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: m.w as u32,
                Height: m.h as u32,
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
            let swap = factory.CreateSwapChainForComposition(&d3d, &desc, None)?;

            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;

            let d2d: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dc = d2d
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let surface: IDXGISurface = swap.GetBuffer(0)?;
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
            let bitmap = dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            dc.SetTarget(&bitmap);
            drop(surface);

            let fill = dc.CreateSolidColorBrush(&color(1.0, 0.85, 0.1, 1.0), None)?;
            let ink = dc.CreateSolidColorBrush(&color(0.1, 0.1, 0.1, 1.0), None)?;
            let marker = dc.CreateSolidColorBrush(&color(1.0, 0.0, 1.0, 1.0), None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0 * m.scale,
                w!("en-us"),
            )?;
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;

            let layouts = if cached_layouts {
                let (bw, bh) = (26.0 * m.scale, 18.0 * m.scale);
                let mut map = std::collections::HashMap::new();
                for label in common::all_labels() {
                    let text: Vec<u16> = label.encode_utf16().collect();
                    map.insert(label, dwrite.CreateTextLayout(&text, &format, bw, bh)?);
                }
                Some(map)
            } else {
                None
            };

            Ok(Self {
                hwnd,
                swap,
                dc,
                fill,
                ink,
                marker,
                format,
                layouts,
                scale: m.scale,
                _dcomp: dcomp,
                _target: target,
                _visual: visual,
            })
        }
    }

    /// Draws the hints and the marker for `trigger`, and presents.
    pub fn render(&self, hints: &[Hint], trigger: u64) -> Result<()> {
        let [b, g, r, _] = common::marker_bgra(trigger);
        let (bw, bh) = (26.0 * self.scale, 18.0 * self.scale);
        // SAFETY: drawing on the device context this struct owns, between BeginDraw
        // and EndDraw; the wide strings live for each DrawText call.
        unsafe {
            self.marker.SetColor(&color(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
                1.0,
            ));
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            for h in hints {
                let rect = D2D_RECT_F {
                    left: h.x,
                    top: h.y,
                    right: h.x + bw,
                    bottom: h.y + bh,
                };
                self.dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 3.0 * self.scale,
                        radiusY: 3.0 * self.scale,
                    },
                    &self.fill,
                );
                match self.layouts.as_ref().and_then(|l| l.get(&h.label)) {
                    Some(layout) => self.dc.DrawTextLayout(
                        Vector2 { X: h.x, Y: h.y },
                        layout,
                        &self.ink,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    ),
                    None => {
                        let text: Vec<u16> = h.label.encode_utf16().collect();
                        self.dc.DrawText(
                            &text,
                            &self.format,
                            &rect,
                            &self.ink,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                            DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
            }
            let (mx, my, ms) = (MARKER.0 as f32, MARKER.1 as f32, MARKER.2 as f32);
            self.dc.FillRectangle(
                &D2D_RECT_F {
                    left: mx,
                    top: my,
                    right: mx + ms,
                    bottom: my + ms,
                },
                &self.marker,
            );
            self.dc.EndDraw(None, None)?;
            self.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// Presents a fully transparent frame (for `--order always-visible`).
    pub fn clear(&self) -> Result<()> {
        // SAFETY: drawing on the device context this struct owns.
        unsafe {
            self.dc.BeginDraw();
            self.dc.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            self.dc.EndDraw(None, None)?;
            self.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    pub fn show(&self) {
        // SAFETY: our own window; SW_SHOWNOACTIVATE never takes focus.
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
    }

    pub fn hide(&self) {
        // SAFETY: our own window.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }
}
