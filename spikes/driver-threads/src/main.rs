// SPDX-License-Identifier: GPL-3.0-or-later
//! Which device flags keep a graphics driver's threads from waking while
//! nothing is drawn. Makes one Direct3D 11 device and one composition swap
//! chain per monitor, as the overlay does, presents one empty frame, and
//! sleeps. Nothing is shown and no input is sent. Measure it from outside:
//!
//!   driver-threads.exe <none|prevent|single> <seconds> [draw] [shared|twice]
//!   scripts\idle-run.ps1 -Name driver-threads -Minutes 1
//!
//! `draw` presents 60 more frames first, 100 ms apart, since a driver may
//! start its threads only then. `shared` makes one device per GPU instead of
//! one per monitor, and `twice` two per monitor, as a capture backend with
//! devices of its own would.

use std::time::Duration;
use std::{env, process, thread};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_FLAG,
    D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
    D3D11_CREATE_DEVICE_SINGLETHREADED, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIAdapter1, IDXGIFactory2, IDXGISwapChain1,
};
use windows::core::Result;

fn device(adapter: &IDXGIAdapter1, flags: D3D11_CREATE_DEVICE_FLAG) -> Result<ID3D11Device> {
    let mut device = None;
    // SAFETY: a live adapter, and an out-pointer that outlives the call.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }?;
    Ok(device.unwrap())
}

struct Screen {
    ctx: ID3D11DeviceContext,
    target: ID3D11RenderTargetView,
    chain: IDXGISwapChain1,
    _device: ID3D11Device,
}

impl Screen {
    fn new(
        factory: &IDXGIFactory2,
        (width, height): (u32, u32),
        device: &ID3D11Device,
    ) -> Result<Self> {
        // SAFETY: plain query on a live device.
        let ctx = unsafe { device.GetImmediateContext() }?;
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
            ..Default::default()
        };
        // SAFETY: a live device and a valid description.
        let chain = unsafe { factory.CreateSwapChainForComposition(device, &desc, None) }?;
        // SAFETY: buffer 0 always exists.
        let buffer: ID3D11Texture2D = unsafe { chain.GetBuffer(0) }?;
        let mut target = None;
        // SAFETY: a texture of this device, and an out-pointer.
        unsafe { device.CreateRenderTargetView(&buffer, None, Some(&mut target)) }?;
        Ok(Self {
            ctx,
            target: target.unwrap(),
            chain,
            _device: device.clone(),
        })
    }

    fn present_empty(&self) -> Result<()> {
        // SAFETY: the target belongs to this context's device.
        unsafe { self.ctx.ClearRenderTargetView(&self.target, &[0.0; 4]) };
        // SAFETY: plain present.
        unsafe { self.chain.Present(0, DXGI_PRESENT(0)) }.ok()
    }
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let flags = match args.next().as_deref() {
        Some("none") => D3D11_CREATE_DEVICE_FLAG(0),
        Some("prevent") => D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
        Some("single") => D3D11_CREATE_DEVICE_SINGLETHREADED,
        _ => {
            eprintln!("driver-threads <none|prevent|single> <seconds> [draw] [shared|twice]");
            process::exit(2);
        }
    };
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(60);
    let rest: Vec<String> = args.collect();
    let has = |what: &str| rest.iter().any(|a| a == what);
    let (draw, shared, twice) = (has("draw"), has("shared"), has("twice"));

    // SAFETY: plain call.
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
    let mut screens = Vec::new();
    let mut devices = 0;
    for a in 0.. {
        // SAFETY: plain enumeration.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(a) }) else {
            break;
        };
        let mut common = None;
        for o in 0.. {
            // SAFETY: plain enumeration.
            let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else {
                break;
            };
            // SAFETY: plain query.
            let r = unsafe { output.GetDesc() }?.DesktopCoordinates;
            let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
            for _ in 0..if twice { 2 } else { 1 } {
                let d = match &common {
                    Some(d) if shared => ID3D11Device::clone(d),
                    _ => device(&adapter, flags)?,
                };
                screens.push(Screen::new(&factory, size, &d)?);
                devices += u32::from(!shared || common.is_none());
                common = Some(d);
            }
        }
    }
    for s in &screens {
        s.present_empty()?;
    }
    if draw {
        for _ in 0..60 {
            for s in &screens {
                s.present_empty()?;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
    println!(
        "{} swap chains, {devices} devices, idle for {seconds} s",
        screens.len()
    );
    thread::sleep(Duration::from_secs(seconds));
    Ok(())
}
