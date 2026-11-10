// SPDX-License-Identifier: GPL-3.0-or-later
//! `bench`: what moving pixels costs, independent of screen activity.
//!
//! - GPU → CPU on each adapter: copy a texture to staging, map, read every byte.
//! - GPU A → CPU → GPU B: the same readback on A, upload into a texture on B,
//!   then wait until B has finished. This is how frames from the Intel-driven
//!   laptop panel would reach inference on the NVIDIA GPU.

use std::time::Instant;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SUBRESOURCE_DATA,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows::core::{Error, Result};

use crate::gpu;
use crate::record::wide;

/// A 256-logical-px tile at 150%, and the two monitor sizes on the dev machine.
const SIZES: [(&str, u32, u32); 3] = [
    ("384×384 tile", 384, 384),
    ("2560×1440 frame", 2560, 1440),
    ("2560×1600 frame", 2560, 1600),
];

struct Gpu {
    name: String,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
}

pub fn run(iterations: usize) -> std::result::Result<(), String> {
    let gpus = adapters().map_err(|e| format!("enumerating adapters: {e}"))?;
    if gpus.is_empty() {
        return Err("no hardware adapters".into());
    }
    let iterations = iterations.max(10);
    println!("{iterations} iterations per row, after 5 warm-up iterations.\n");
    println!("| Path | Size | p50 | p95 | Throughput at p50 |");
    println!("| --- | --- | --- | --- | --- |");

    for g in &gpus {
        for (label, w, h) in SIZES {
            let samples =
                readback(g, w, h, iterations).map_err(|e| format!("{} readback: {e}", g.name))?;
            row(&format!("{} → CPU", short(&g.name)), label, w, h, samples);
        }
    }
    for a in &gpus {
        for b in gpus.iter().filter(|b| b.name != a.name) {
            for (label, w, h) in SIZES {
                let samples = cross(a, b, w, h, iterations)
                    .map_err(|e| format!("{} → {}: {e}", a.name, b.name))?;
                row(
                    &format!("{} → CPU → {}", short(&a.name), short(&b.name)),
                    label,
                    w,
                    h,
                    samples,
                );
            }
        }
    }
    Ok(())
}

fn short(name: &str) -> &str {
    if name.contains("NVIDIA") {
        "NVIDIA"
    } else if name.contains("Intel") {
        "Intel"
    } else {
        name
    }
}

fn row(path: &str, label: &str, w: u32, h: u32, mut us: Vec<f64>) {
    us.sort_by(f64::total_cmp);
    let p = |q: f64| us[((q * us.len() as f64).ceil() as usize).clamp(1, us.len()) - 1];
    let (p50, p95) = (p(0.50), p(0.95));
    let gbps = f64::from(w) * f64::from(h) * 4.0 / (p50 / 1e6) / 1e9;
    println!(
        "| {path} | {label} | {:.2} ms | {:.2} ms | {gbps:.1} GB/s |",
        p50 / 1000.0,
        p95 / 1000.0
    );
}

fn adapters() -> Result<Vec<Gpu>> {
    let mut gpus = Vec::new();
    // SAFETY: DXGI enumeration; the loop ends on the first error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let desc = adapter.GetDesc1()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let (device, ctx) = gpu::create_device(&adapter)?;
            gpus.push(Gpu {
                name: wide(&desc.Description),
                device,
                ctx,
            });
        }
    }
    Ok(gpus)
}

/// A GPU texture of `w`x`h` BGRA pixels filled with a pattern.
fn source(
    device: &ID3D11Device,
    w: u32,
    h: u32,
) -> Result<(ID3D11Texture2D, D3D11_TEXTURE2D_DESC)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let pixels: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    // SAFETY: desc and init are valid; pixels outlives the call.
    unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))? };
    Ok((
        tex.ok_or(Error::from(windows::Win32::Foundation::E_POINTER))?,
        desc,
    ))
}

fn readback(g: &Gpu, w: u32, h: u32, iterations: usize) -> Result<Vec<f64>> {
    let (src, desc) = source(&g.device, w, h)?;
    let staging = gpu::staging_like(&g.device, &desc)?;
    let mut us = Vec::with_capacity(iterations);
    for i in 0..iterations + 5 {
        let t = Instant::now();
        gpu::read_full(&g.ctx, &staging, &src, w, h)?;
        if i >= 5 {
            us.push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    Ok(us)
}

fn cross(a: &Gpu, b: &Gpu, w: u32, h: u32, iterations: usize) -> Result<Vec<f64>> {
    let (src, desc) = source(&a.device, w, h)?;
    let staging = gpu::staging_like(&a.device, &desc)?;
    let (dst, _) = source(&b.device, w, h)?;
    let mut us = Vec::with_capacity(iterations);
    for i in 0..iterations + 5 {
        let t = Instant::now();
        // SAFETY: src/staging belong to a's device, dst to b's; same size and format.
        // The mapped pointer is only used before Unmap.
        unsafe {
            a.ctx.CopyResource(&staging, &src);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            a.ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            b.ctx
                .UpdateSubresource(&dst, 0, None, mapped.pData, mapped.RowPitch, 0);
            a.ctx.Unmap(&staging, 0);
        }
        gpu::wait_idle(&b.device, &b.ctx)?;
        if i >= 5 {
            us.push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    Ok(us)
}
