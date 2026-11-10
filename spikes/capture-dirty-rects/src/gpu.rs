// SPDX-License-Identifier: GPL-3.0-or-later
//! D3D11 helpers shared by the recorder's `--readback` and `bench`: device
//! creation, staging textures, and GPU → CPU reads that really touch every
//! byte, so the timings include the memory traffic detection would cause.

use windows::Win32::Foundation::{E_POINTER, HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_DESC, D3D11_QUERY_EVENT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter1;
use windows::core::{BOOL, Error, Result};

pub fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut ctx) = (None, None);
    // SAFETY: valid adapter; out-pointers live for the call.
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
            Some(&mut ctx),
        )?;
    }
    Ok((
        device.ok_or(Error::from(E_POINTER))?,
        ctx.ok_or(Error::from(E_POINTER))?,
    ))
}

pub fn texture_desc(tex: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: desc is a valid out-pointer.
    unsafe { tex.GetDesc(&mut desc) };
    desc
}

/// A CPU-readable copy target matching `like` in size and format.
pub fn staging_like(device: &ID3D11Device, like: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: like.Width,
        Height: like.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: like.Format,
        SampleDesc: like.SampleDesc,
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    // SAFETY: desc is valid; out-pointer lives for the call.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.ok_or(Error::from(E_POINTER))
}

/// Sums the BGRA bytes of `rect` 8 at a time, so every cache line is read.
fn touch(mapped: &D3D11_MAPPED_SUBRESOURCE, rect: &RECT) -> u64 {
    let (l, t, r, b) = (
        rect.left.max(0) as usize,
        rect.top.max(0) as usize,
        rect.right.max(0) as usize,
        rect.bottom.max(0) as usize,
    );
    let mut sum = 0u64;
    for y in t..b {
        // SAFETY: the mapped staging texture holds at least `b` rows of RowPitch bytes, and
        // `r` is within its width; we only read.
        let row = unsafe {
            std::slice::from_raw_parts(
                (mapped.pData as *const u8).add(y * mapped.RowPitch as usize + l * 4),
                (r - l) * 4,
            )
        };
        for chunk in row.as_chunks::<8>().0 {
            sum = sum.wrapping_add(u64::from_ne_bytes(*chunk));
        }
    }
    sum
}

/// Copies `rects` of `src` into `staging` at the same positions, maps it and
/// reads those rects. Returns a checksum so the reads can't be optimised away.
pub fn read_rects(
    ctx: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    src: &ID3D11Texture2D,
    rects: &[RECT],
) -> Result<u64> {
    // SAFETY: both textures belong to ctx's device and share size and format; the
    // boxes lie inside them (DXGI dirty rects are clipped to the output).
    unsafe {
        for r in rects {
            let bx = D3D11_BOX {
                left: r.left as u32,
                top: r.top as u32,
                front: 0,
                right: r.right as u32,
                bottom: r.bottom as u32,
                back: 1,
            };
            ctx.CopySubresourceRegion(
                staging,
                0,
                r.left as u32,
                r.top as u32,
                0,
                src,
                0,
                Some(&bx),
            );
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let sum = rects
            .iter()
            .map(|r| touch(&mapped, r))
            .fold(0u64, u64::wrapping_add);
        ctx.Unmap(staging, 0);
        Ok(sum)
    }
}

/// Copies all of `src` into `staging`, maps it and reads every byte.
pub fn read_full(
    ctx: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    src: &ID3D11Texture2D,
    w: u32,
    h: u32,
) -> Result<u64> {
    let all = RECT {
        left: 0,
        top: 0,
        right: w as i32,
        bottom: h as i32,
    };
    // SAFETY: same device, same size and format.
    unsafe {
        ctx.CopyResource(staging, src);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let sum = touch(&mapped, &all);
        ctx.Unmap(staging, 0);
        Ok(sum)
    }
}

/// Blocks until the GPU behind `ctx` has finished everything submitted so far.
pub fn wait_idle(device: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Result<()> {
    let desc = D3D11_QUERY_DESC {
        Query: D3D11_QUERY_EVENT,
        MiscFlags: 0,
    };
    let mut query = None;
    // SAFETY: desc is valid; the query outlives the polling loop; `done` is the BOOL
    // an event query writes, and stays FALSE (S_FALSE) until the GPU gets there.
    unsafe {
        device.CreateQuery(&desc, Some(&mut query))?;
        let query = query.ok_or(Error::from(E_POINTER))?;
        ctx.End(&query);
        ctx.Flush();
        let mut done = BOOL(0);
        while !done.as_bool() {
            ctx.GetData(
                &query,
                Some((&raw mut done).cast()),
                size_of::<BOOL>() as u32,
                0,
            )?;
            if !done.as_bool() {
                std::thread::yield_now();
            }
        }
    }
    Ok(())
}
