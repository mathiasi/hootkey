// SPDX-License-Identifier: GPL-3.0-or-later
//! What the overlay holds on each monitor, as in `spikes/driver-threads`: a
//! Direct3D 11 device on the monitor's GPU and a composition swap chain that
//! has presented one empty frame. Nothing is shown.

use windows::Win32::Graphics::Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIFactory2, IDXGISwapChain1,
};
use windows::core::Result;

use crate::gpu::{Gpu, OutputInfo};

pub struct Screen {
    pub gpu: Gpu,
    _chain: IDXGISwapChain1,
    _target: ID3D11RenderTargetView,
}

impl Screen {
    /// A swap chain on an existing device of `info`'s GPU, and one empty frame.
    pub fn on(g: Gpu, info: &OutputInfo) -> Result<Self> {
        // SAFETY: plain call.
        let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: info.w,
            Height: info.h,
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
        let chain = unsafe { factory.CreateSwapChainForComposition(&g.device, &desc, None) }?;
        // SAFETY: buffer 0 always exists.
        let buffer: ID3D11Texture2D = unsafe { chain.GetBuffer(0) }?;
        let mut target = None;
        // SAFETY: a texture of this device, and an out-pointer.
        unsafe {
            g.device
                .CreateRenderTargetView(&buffer, None, Some(&mut target))
        }?;
        let target = target.unwrap();
        // SAFETY: the target belongs to this device; one plain present.
        unsafe {
            g.ctx.ClearRenderTargetView(&target, &[0.0; 4]);
            chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        Ok(Self {
            gpu: g,
            _chain: chain,
            _target: target,
        })
    }
}
