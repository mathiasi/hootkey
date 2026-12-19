// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing into an overlay window, behind safe functions: a Direct3D device
//! on the GPU that drives the monitor, a DirectComposition flip swap chain,
//! and Direct2D and DirectWrite on top.
//!
//! The device is lost when the GPU is reset or its driver changes: every
//! frame then fails with one of the [`LOST`] codes, until a new device is
//! made with everything on it ([`Canvas::new`]). DirectWrite's text isn't on
//! the device, so it lasts.

#![allow(
    unsafe_code,
    reason = "DXGI, Direct3D, DirectComposition, Direct2D and DirectWrite"
)]

use std::collections::HashMap;
use std::marker::PhantomData;

use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, E_POINTER, HMODULE, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE,
    D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_ROUNDED_RECT,
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1Multithread,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11Multithread,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
    DWriteCreateFactory, IDWriteFactory, IDWriteFactory5, IDWriteFontCollection1,
    IDWriteFontSetBuilder1, IDWriteInMemoryFontFileLoader, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_DRIVER_INTERNAL_ERROR, DXGI_ERROR_NOT_FOUND, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::{HRESULT, Interface, PCWSTR, w};
use windows_numerics::Vector2;

use super::wide;
use super::window::Window;
use crate::{LabelFont, OverlayError};

/// Keeps a type on the thread it was made on. The Direct2D factory is
/// single-threaded, but the `windows` crate's interfaces are `Send` and `Sync`.
type OneThread = PhantomData<*const ()>;

/// A call that failed, and its code. Small and without text, so that it can
/// be logged as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuError {
    pub call: &'static str,
    pub code: HRESULT,
}

/// The codes that say the device is gone, or that a new one is needed.
const LOST: [HRESULT; 5] = [
    D2DERR_RECREATE_TARGET,
    DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_DEVICE_HUNG,
    DXGI_ERROR_DRIVER_INTERNAL_ERROR,
];

impl GpuError {
    /// Whether only a new device can draw again.
    pub fn is_lost(&self) -> bool {
        LOST.contains(&self.code)
    }
}

impl From<GpuError> for OverlayError {
    fn from(e: GpuError) -> Self {
        let why = windows::core::Error::from_hresult(e.code);
        Self::Os(format!("{}: {why}", e.call))
    }
}

/// For `map_err`: `call` failed.
fn failed(call: &'static str) -> impl Fn(windows::core::Error) -> GpuError {
    move |e| GpuError {
        call,
        code: e.code(),
    }
}

/// Where a monitor's output is in DXGI, to put its device on the right GPU.
pub struct Output {
    pub adapter_index: u32,
    pub desktop: RECT,
    pub device_name: String,
    pub hmonitor: HMONITOR,
}

fn dxgi_factory() -> windows::core::Result<IDXGIFactory1> {
    // SAFETY: plain creation call.
    unsafe { CreateDXGIFactory1() }
}

/// The outputs attached to the desktop.
pub fn outputs() -> Result<Vec<Output>, GpuError> {
    let factory = dxgi_factory().map_err(failed("CreateDXGIFactory1"))?;
    let mut found = Vec::new();
    let mut a = 0;
    // SAFETY: plain enumeration; it fails past the last adapter.
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
        let mut o = 0;
        // SAFETY: plain enumeration; it fails past the last output.
        while let Ok(output) = unsafe { adapter.EnumOutputs(o) } {
            // SAFETY: plain query.
            if let Ok(desc) = unsafe { output.GetDesc() }
                && desc.AttachedToDesktop.as_bool()
            {
                found.push(Output {
                    adapter_index: a,
                    desktop: desc.DesktopCoordinates,
                    device_name: wide(&desc.DeviceName),
                    hmonitor: desc.Monitor,
                });
            }
            o += 1;
        }
        a += 1;
    }
    Ok(found)
}

pub fn adapter(index: u32) -> Result<IDXGIAdapter1, GpuError> {
    let factory = dxgi_factory().map_err(failed("CreateDXGIFactory1"))?;
    // SAFETY: plain enumeration.
    unsafe { factory.EnumAdapters1(index) }.map_err(failed("EnumAdapters1"))
}

/// The GPU that drives the monitor whose top-left corner is at `origin`,
/// looked up now: a new driver makes the adapters known before it stale, and
/// can number them differently.
pub fn adapter_at(origin: (i32, i32)) -> Result<IDXGIAdapter1, GpuError> {
    let output = outputs()?
        .into_iter()
        .find(|o| (o.desktop.left, o.desktop.top) == origin)
        .ok_or(GpuError {
            call: "finding the monitor's output",
            code: DXGI_ERROR_NOT_FOUND,
        })?;
    adapter(output.adapter_index)
}

/// Windows' software renderer, which every computer has.
#[cfg(test)]
pub fn software() -> IDXGIAdapter1 {
    use windows::Win32::Graphics::Dxgi::IDXGIFactory4;

    let factory: IDXGIFactory4 = dxgi_factory().unwrap().cast().unwrap();
    // SAFETY: plain query on a live factory.
    unsafe { factory.EnumWarpAdapter() }.unwrap()
}

/// A Direct3D device on that GPU.
fn d3d_device(adapter: &IDXGIAdapter1) -> windows::core::Result<ID3D11Device> {
    let mut device = None;
    // SAFETY: a live adapter, and an out-pointer that outlives the call.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }?;
    device.ok_or_else(|| E_POINTER.into())
}

/// A transparent flip swap chain, to be shown by a [`Composition`].
fn swap_chain(
    adapter: &IDXGIAdapter1,
    device: &ID3D11Device,
    (width, height): (u32, u32),
) -> Result<IDXGISwapChain1, GpuError> {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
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
    // SAFETY: plain query on a live adapter.
    let factory: IDXGIFactory2 = unsafe { adapter.GetParent() }.map_err(failed("IDXGIFactory2"))?;
    // SAFETY: a device on that adapter; the description outlives the call.
    unsafe { factory.CreateSwapChainForComposition(device, &desc, None) }
        .map_err(failed("CreateSwapChainForComposition"))
}

/// Shows a swap chain in a window, for as long as it lives.
struct Composition {
    _device: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Composition {
    fn new(dxgi: &IDXGIDevice, window: &Window, swap: &IDXGISwapChain1) -> Result<Self, GpuError> {
        // SAFETY: plain creation call on a live device.
        let device: IDCompositionDevice = unsafe { DCompositionCreateDevice(dxgi) }
            .map_err(failed("DCompositionCreateDevice"))?;
        // SAFETY: a live window of this thread.
        let target = unsafe { device.CreateTargetForHwnd(window.hwnd(), true) }
            .map_err(failed("CreateTargetForHwnd"))?;
        // SAFETY: plain creation call on a live device.
        let visual = unsafe { device.CreateVisual() }.map_err(failed("CreateVisual"))?;
        // SAFETY: live objects of one device.
        unsafe { visual.SetContent(swap) }.map_err(failed("SetContent"))?;
        // SAFETY: as above.
        unsafe { target.SetRoot(&visual) }.map_err(failed("SetRoot"))?;
        // SAFETY: as above.
        unsafe { device.Commit() }.map_err(failed("Commit"))?;
        Ok(Self {
            _device: device,
            _target: target,
            _visual: visual,
        })
    }
}

/// A Direct2D context that draws into the swap chain's back buffer.
fn device_context(
    factory: &ID2D1Factory1,
    dxgi: &IDXGIDevice,
    swap: &IDXGISwapChain1,
) -> Result<ID2D1DeviceContext, GpuError> {
    // SAFETY: plain creation call on a live device.
    let device: ID2D1Device =
        unsafe { factory.CreateDevice(dxgi) }.map_err(failed("CreateDeviceContext"))?;
    // SAFETY: as above.
    let dc = unsafe { device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
        .map_err(failed("CreateDeviceContext"))?;
    // SAFETY: a live swap chain, which always has a buffer 0.
    let surface: IDXGISurface = unsafe { swap.GetBuffer(0) }.map_err(failed("GetBuffer"))?;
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
    // SAFETY: a surface of the same device; the properties outlive the call.
    let bitmap = unsafe { dc.CreateBitmapFromDxgiSurface(&surface, Some(&props)) }
        .map_err(failed("CreateBitmapFromDxgiSurface"))?;
    // SAFETY: a target bitmap of this context.
    unsafe { dc.SetTarget(&bitmap) };
    Ok(dc)
}

fn color(c: [f32; 4]) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

/// A solid colour to draw with.
#[derive(Clone)]
pub struct Brush(ID2D1SolidColorBrush, OneThread);

/// An overlay's Direct3D device, for reading pixels on it from another
/// thread (D-034). Every use of its immediate context there must hold
/// `lock`, the Direct2D factory's, as the overlay's own drawing and
/// presents do.
#[derive(Clone)]
pub struct OverlayDevice {
    pub device: ID3D11Device,
    pub lock: ID2D1Multithread,
}

impl std::fmt::Debug for OverlayDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayDevice").finish_non_exhaustive()
    }
}

/// Holds the Direct2D factory's lock until dropped. Only a multithreaded
/// factory locks; a single-threaded one's Enter and Leave do nothing.
struct Locked<'a>(&'a ID2D1Multithread);

impl<'a> Locked<'a> {
    fn enter(lock: &'a ID2D1Multithread) -> Self {
        // SAFETY: paired with Leave in Drop, on this thread.
        unsafe { lock.Enter() };
        Self(lock)
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: entered in `enter`, on this thread.
        unsafe { self.0.Leave() };
    }
}

/// A canvas's device, to ask from any thread whether it was lost.
#[derive(Clone)]
pub struct Device {
    d3d: ID3D11Device,
    /// For tests: answers as a device does that was removed.
    #[cfg(test)]
    pretend_lost: bool,
}

impl Device {
    /// Why the device was lost, if it was. Takes no drawing to know.
    pub fn lost(&self) -> Option<HRESULT> {
        #[cfg(test)]
        if self.pretend_lost {
            return Some(DXGI_ERROR_DEVICE_REMOVED);
        }
        // SAFETY: plain query on a live device, whose own methods any thread
        // may call.
        let reason = unsafe { self.d3d.GetDeviceRemovedReason() };
        reason.err().map(|e| e.code())
    }
}

/// What one overlay window shows.
pub struct Canvas {
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext,
    device: Device,
    lock: ID2D1Multithread,
    /// Whether others may use the device too.
    shared: bool,
    _composition: Composition,
    _one_thread: OneThread,
}

impl Canvas {
    /// Fills the window, with a device of its own on the given GPU. `shared`
    /// makes Direct2D multithreaded and the device's calls locked, so that
    /// [`Canvas::shared`] can hand the device to a reader on another thread.
    ///
    /// A window takes one at a time: the last one must be dropped first.
    pub fn new(
        window: &Window,
        adapter: &IDXGIAdapter1,
        size: (u32, u32),
        shared: bool,
    ) -> Result<Self, GpuError> {
        let device = d3d_device(adapter).map_err(failed("D3D11CreateDevice"))?;
        Self::on(device, window, adapter, size, shared)
    }

    /// [`Canvas::new`] on a device already made.
    fn on(
        device: ID3D11Device,
        window: &Window,
        adapter: &IDXGIAdapter1,
        size: (u32, u32),
        shared: bool,
    ) -> Result<Self, GpuError> {
        let dxgi: IDXGIDevice = device.cast().map_err(failed("IDXGIDevice"))?;
        let kind: D2D1_FACTORY_TYPE = if shared {
            // Direct3D's own lock too, on every call of the immediate
            // context: a call that went past Direct2D's still can't run at
            // the same time as a reader's.
            let mt: ID3D11Multithread = device.cast().map_err(failed("ID3D11Multithread"))?;
            // SAFETY: plain call on a live interface; it returns the old setting.
            let _ = unsafe { mt.SetMultithreadProtected(true) };
            D2D1_FACTORY_TYPE_MULTI_THREADED
        } else {
            D2D1_FACTORY_TYPE_SINGLE_THREADED
        };
        // SAFETY: plain creation call.
        let factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(kind, None) }.map_err(failed("D2D1CreateFactory"))?;
        let lock: ID2D1Multithread = factory.cast().map_err(failed("ID2D1Multithread"))?;
        let swap = swap_chain(adapter, &device, size)?;
        let composition = Composition::new(&dxgi, window, &swap)?;
        let dc = device_context(&factory, &dxgi, &swap)?;
        Ok(Self {
            swap,
            dc,
            device: Device {
                d3d: device,
                #[cfg(test)]
                pretend_lost: false,
            },
            lock,
            shared,
            _composition: composition,
            _one_thread: PhantomData,
        })
    }

    /// The device and its lock, if it was made to be shared.
    pub fn shared(&self) -> Option<OverlayDevice> {
        self.shared.then(|| OverlayDevice {
            device: self.device.d3d.clone(),
            lock: self.lock.clone(),
        })
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    /// A brush of the given straight (not premultiplied) RGBA.
    pub fn brush(&self, rgba: [f32; 4]) -> Result<Brush, GpuError> {
        // SAFETY: the colour outlives the call.
        unsafe { self.dc.CreateSolidColorBrush(&color(rgba), None) }
            .map(|b| Brush(b, PhantomData))
            .map_err(failed("CreateSolidColorBrush"))
    }

    /// Draws one frame, on nothing, and presents it without waiting.
    pub fn frame(&self, draw: impl FnOnce(&Frame<'_>)) -> Result<(), GpuError> {
        #[cfg(test)]
        if self.device.pretend_lost {
            return Err(GpuError {
                call: "EndDraw",
                code: D2DERR_RECREATE_TARGET,
            });
        }
        // SAFETY: our own context, whose target was set when it was made.
        unsafe { self.dc.BeginDraw() };
        // SAFETY: between BeginDraw and EndDraw; the colour outlives it.
        unsafe { self.dc.Clear(Some(&color([0.0; 4]))) };
        draw(&Frame(&self.dc, PhantomData));
        // SAFETY: ends what BeginDraw began.
        unsafe { self.dc.EndDraw(None, None) }.map_err(failed("EndDraw"))?;
        // Direct2D doesn't know about the present, so it takes the lock
        // itself when the device is shared ("Multithreaded Direct2D apps").
        let _locked = Locked::enter(&self.lock);
        // SAFETY: our own swap chain.
        unsafe { self.swap.Present(0, DXGI_PRESENT(0)) }
            .ok()
            .map_err(failed("Present"))
    }
}

#[cfg(test)]
impl Canvas {
    /// [`Canvas::new`], which then answers with the codes seen from a
    /// removed device, on Intel, NVIDIA and the software renderer alike.
    pub fn new_pretending_lost(
        window: &Window,
        adapter: &IDXGIAdapter1,
        size: (u32, u32),
        shared: bool,
    ) -> Result<Self, GpuError> {
        let mut canvas = Self::new(window, adapter, size, shared)?;
        canvas.device.pretend_lost = true;
        Ok(canvas)
    }
}

/// A device that can be lost alone, as a GPU reset loses every one on that
/// GPU: Direct3D 11 on a Direct3D 12 device, which its own program may
/// remove. Nothing outside that device notices. For `hootkey lose-device`, in
/// a build with the `device-loss` feature.
///
/// Not for tests that CI runs: Windows' `d3d11on12.dll` sometimes crashes
/// when such a device is let go, about once in 100 runs of the tests on
/// Windows Server 2025 (`ResidencySet::Close`, from the device's
/// destructor). They use [`Canvas::new_pretending_lost`].
#[cfg(feature = "device-loss")]
mod loss {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D11on12::D3D11On12CreateDevice;
    use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device5};

    use super::*;

    impl Canvas {
        /// [`Canvas::new`], on a device that is then removed: the next frame
        /// fails as one does after a GPU reset.
        pub fn new_then_lost(
            window: &Window,
            adapter: &IDXGIAdapter1,
            size: (u32, u32),
            shared: bool,
        ) -> Result<Self, GpuError> {
            let mut twelve: Option<ID3D12Device5> = None;
            // SAFETY: a live adapter, and an out-pointer that outlives the call.
            unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut twelve) }
                .map_err(failed("D3D12CreateDevice"))?;
            let twelve = twelve.ok_or(GpuError {
                call: "D3D12CreateDevice",
                code: E_POINTER,
            })?;
            let (flags, mut device) = (D3D11_CREATE_DEVICE_BGRA_SUPPORT.0, None);
            // SAFETY: a live device, and an out-pointer that outlives the call.
            unsafe {
                D3D11On12CreateDevice(&twelve, flags, None, None, 0, Some(&mut device), None, None)
            }
            .map_err(failed("D3D11On12CreateDevice"))?;
            let device = device.ok_or(GpuError {
                call: "D3D11On12CreateDevice",
                code: E_POINTER,
            })?;
            let canvas = Self::on(device, window, adapter, size, shared)?;
            // SAFETY: plain call on a live device, which is ours alone.
            unsafe { twelve.RemoveDevice() };
            Ok(canvas)
        }
    }
}

/// A frame being drawn, between BeginDraw and EndDraw.
pub struct Frame<'a>(&'a ID2D1DeviceContext, OneThread);

impl Frame<'_> {
    pub fn fill(&self, rect: &D2D_RECT_F, brush: &Brush) {
        // SAFETY: drawing is open, and the rectangle outlives the call.
        unsafe { self.0.FillRectangle(rect, &brush.0) };
    }

    pub fn fill_rounded(&self, rect: &D2D1_ROUNDED_RECT, brush: &Brush) {
        // SAFETY: as above.
        unsafe { self.0.FillRoundedRectangle(rect, &brush.0) };
    }

    pub fn stroke_rounded(&self, rect: &D2D1_ROUNDED_RECT, brush: &Brush, width: f32) {
        // SAFETY: as above.
        unsafe { self.0.DrawRoundedRectangle(rect, &brush.0, width, None) };
    }

    pub fn text(&self, at: Vector2, layout: &Layout, ink: &Brush) {
        let options = D2D1_DRAW_TEXT_OPTIONS_NONE;
        // SAFETY: drawing is open, and the layout outlives the call.
        unsafe { self.0.DrawTextLayout(at, &layout.0, &ink.0, options) };
    }
}

/// A font of our own, read from memory: a collection of one family that
/// text formats can name.
struct OwnFont {
    factory: IDWriteFactory5,
    loader: IDWriteInMemoryFontFileLoader,
    collection: IDWriteFontCollection1,
    /// Its family's name, ending in a nul.
    family: Vec<u16>,
    weight: DWRITE_FONT_WEIGHT,
}

impl OwnFont {
    /// `data`, a font file, in a collection of its own (Windows 10 1703 and
    /// later). The data is copied.
    fn new(factory: &IDWriteFactory, data: &[u8]) -> windows::core::Result<Self> {
        let factory: IDWriteFactory5 = factory.cast()?;
        // SAFETY: plain creation call.
        let loader = unsafe { factory.CreateInMemoryFontFileLoader() }?;
        // SAFETY: a live loader; it is unregistered when this is dropped.
        unsafe { factory.RegisterFontFileLoader(&loader) }?;
        let own = |f: &IDWriteFactory5| -> windows::core::Result<_> {
            let len =
                u32::try_from(data.len()).map_err(|_| windows::core::Error::from(E_POINTER))?;
            // SAFETY: `data` is valid for `len` bytes during the call, and
            // with no owner given the loader copies them.
            let file = unsafe {
                loader.CreateInMemoryFontFileReference(f, data.as_ptr().cast(), len, None)
            }?;
            // SAFETY: plain creation calls on live objects.
            let builder: IDWriteFontSetBuilder1 = unsafe { f.CreateFontSetBuilder() }?.cast()?;
            // SAFETY: as above.
            unsafe { builder.AddFontFile(&file) }?;
            // SAFETY: as above.
            let set = unsafe { builder.CreateFontSet() }?;
            // SAFETY: as above.
            let collection = unsafe { f.CreateFontCollectionFromFontSet(&set) }?;
            // SAFETY: the collection has the file's one family.
            let family = unsafe { collection.GetFontFamily(0) }?;
            // SAFETY: plain getters on live objects.
            let names = unsafe { family.GetFamilyNames() }?;
            // SAFETY: as above; index 0 exists in any family's names.
            let n = unsafe { names.GetStringLength(0) }?;
            let mut name = vec![0u16; n as usize + 1];
            // SAFETY: the buffer has room for the name and its nul.
            unsafe { names.GetString(0, &mut name) }?;
            // SAFETY: as above.
            let weight = unsafe { family.GetFont(0)?.GetWeight() };
            Ok((collection, name, weight))
        };
        match own(&factory) {
            Ok((collection, family, weight)) => Ok(Self {
                factory,
                loader,
                collection,
                family,
                weight,
            }),
            Err(e) => {
                // SAFETY: registered above.
                let _ = unsafe { factory.UnregisterFontFileLoader(&loader) };
                Err(e)
            }
        }
    }
}

impl Drop for OwnFont {
    fn drop(&mut self) {
        // Text formats and layouts made with it keep its files, and so the
        // loader, alive; the factory just stops listing it.
        // SAFETY: registered in `new`.
        let _ = unsafe { self.factory.UnregisterFontFileLoader(&self.loader) };
    }
}

/// Label texts in the overlay's font.
pub struct Text {
    factory: IDWriteFactory,
    format: IDWriteTextFormat,
    /// One layout per text, made on first use.
    layouts: HashMap<String, Layout>,
    /// Dropped after the format and layouts above.
    _font: Option<OwnFont>,
}

impl Text {
    /// `size` is in pixels.
    pub fn new(size: f32, font: LabelFont) -> Result<Self, GpuError> {
        // SAFETY: plain creation call.
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(failed("DWriteCreateFactory"))?;
        let own = match font {
            LabelFont::System => None,
            LabelFont::Nunito => Some(
                OwnFont::new(&factory, crate::NUNITO_EXTRA_BOLD)
                    .map_err(failed("loading Nunito"))?,
            ),
        };
        let (family, collection, weight) = match &own {
            Some(f) => (
                PCWSTR(f.family.as_ptr()),
                Some(
                    f.collection
                        .cast()
                        .map_err(failed("IDWriteFontCollection"))?,
                ),
                f.weight,
            ),
            None => (w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_BOLD),
        };
        // SAFETY: plain creation call; the family's name lives in `own` or
        // the program, and outlives it.
        let format = unsafe {
            factory.CreateTextFormat(
                family,
                collection.as_ref(),
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )
        }
        .map_err(failed("CreateTextFormat"))?;
        Ok(Self {
            factory,
            format,
            layouts: HashMap::new(),
            _font: own,
        })
    }

    /// The layout every use of this text shares.
    pub fn layout(&mut self, text: &str) -> Option<Layout> {
        if let Some(l) = self.layouts.get(text) {
            return Some(l.clone());
        }
        let layout = self.own_layout(text)?;
        self.layouts.insert(text.to_string(), layout.clone());
        Some(layout)
    }

    /// A layout of its own, which can be inked.
    pub fn own_layout(&self, text: &str) -> Option<Layout> {
        self.layout_within(text, 1000.0, 200.0)
    }

    /// A layout of its own whose lines wrap at `width` pixels: for
    /// calibration's captions and notes.
    pub fn wrapped_layout(&self, text: &str, width: f32) -> Option<Layout> {
        self.layout_within(text, width.max(1.0), 10_000.0)
    }

    fn layout_within(&self, text: &str, width: f32, height: f32) -> Option<Layout> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a live factory and format; the text outlives the call.
        let layout = unsafe {
            self.factory
                .CreateTextLayout(&wide, &self.format, width, height)
        };
        layout.ok().map(|l| Layout(l, PhantomData))
    }
}

/// A text laid out, ready to draw.
#[derive(Clone)]
pub struct Layout(IDWriteTextLayout, OneThread);

impl Layout {
    /// Draws the first `n` characters with `ink` instead.
    pub fn ink_first(&self, n: u32, ink: &Brush) {
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: n,
        };
        // SAFETY: a live layout, which keeps the brush alive.
        let _ = unsafe { self.0.SetDrawingEffect(&ink.0, range) };
    }

    /// Width and height.
    pub fn size(&self) -> Option<(f32, f32)> {
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: a valid out-pointer.
        unsafe { self.0.GetMetrics(&mut metrics) }.ok()?;
        Some((metrics.widthIncludingTrailingWhitespace, metrics.height))
    }
}
