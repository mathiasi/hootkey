// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop Duplication of one output, behind safe functions. Only the
//! marker's patch is ever copied out of a frame.

#![allow(unsafe_code, reason = "Desktop Duplication, Direct3D and QPC")]

use windows::Win32::Foundation::{E_POINTER, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{Interface, Result};

use crate::win::MARKER;
use crate::win::gpu::{adapter, d3d_device};

const SIDE: usize = MARKER.2 as usize;

/// The marker's pixels, as BGRA.
pub type Patch = [[u8; 4]; SIDE * SIDE];

/// The performance counter, and its counts per second.
pub fn counter() -> (i64, i64) {
    let (mut count, mut per_second) = (0i64, 0i64);
    // SAFETY: a valid out-pointer.
    let _ = unsafe { QueryPerformanceFrequency(&mut per_second) };
    // SAFETY: a valid out-pointer.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    (count, per_second)
}

fn duplicate(output: &IDXGIOutput, device: &ID3D11Device) -> Result<IDXGIOutputDuplication> {
    let newest = output.cast::<IDXGIOutput5>().and_then(|o| {
        // SAFETY: a live output, and a device on its adapter.
        unsafe { o.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) }
    });
    if newest.is_ok() {
        return newest;
    }
    let output: IDXGIOutput1 = output.cast()?;
    // SAFETY: as above.
    unsafe { output.DuplicateOutput(device) }
}

/// A texture of the marker's size that the CPU can read.
fn staging(device: &ID3D11Device) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: SIDE as u32,
        Height: SIDE as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: the description and the out-pointer outlive the call.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }?;
    texture.ok_or_else(|| E_POINTER.into())
}

pub struct Duplication {
    dup: IDXGIOutputDuplication,
    ctx: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    _device: ID3D11Device,
}

impl Duplication {
    pub fn open(adapter_index: u32, output_index: u32) -> Result<Self> {
        let adapter = adapter(adapter_index)?;
        // SAFETY: plain enumeration.
        let output = unsafe { adapter.EnumOutputs(output_index) }?;
        let device = d3d_device(&adapter)?;
        // SAFETY: plain query on a live device.
        let ctx = unsafe { device.GetImmediateContext() }?;
        Ok(Self {
            dup: duplicate(&output, &device)?,
            ctx,
            staging: staging(&device)?,
            _device: device,
        })
    }

    /// The next frame, or `None` if there is none within `timeout_ms`. After
    /// an error, the duplication has to be opened again.
    pub fn next_frame(&mut self, timeout_ms: u32) -> Result<Option<Frame<'_>>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: valid out-pointers. No frame is held: a `Frame` borrows
        // this, and releases itself.
        match unsafe {
            self.dup
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
        } {
            Ok(()) => Ok(Some(Frame {
                of: self,
                info,
                resource,
            })),
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// A frame of the desktop, held until it is dropped.
pub struct Frame<'a> {
    of: &'a Duplication,
    info: DXGI_OUTDUPL_FRAME_INFO,
    resource: Option<IDXGIResource>,
}

impl Frame<'_> {
    /// When the frame was put on screen, in performance counts. `None` if
    /// only the mouse pointer changed.
    pub fn presented(&self) -> Option<i64> {
        (self.info.LastPresentTime != 0).then_some(self.info.LastPresentTime)
    }

    /// What changed, or `None` if the frame doesn't say.
    pub fn dirty_rects<'r>(&self, rects: &'r mut Vec<RECT>) -> Option<&'r [RECT]> {
        if self.info.TotalMetadataBufferSize == 0 {
            return None;
        }
        let cap = self.info.TotalMetadataBufferSize as usize / size_of::<RECT>() + 1;
        rects.resize(cap, RECT::default());
        let bytes = (cap * size_of::<RECT>()) as u32;
        let (buffer, mut used) = (rects.as_mut_ptr(), 0u32);
        // SAFETY: the buffer holds `cap` RECTs, and its size in bytes is passed.
        unsafe { self.of.dup.GetFrameDirtyRects(bytes, buffer, &mut used) }.ok()?;
        rects.get(..(used as usize / size_of::<RECT>()).min(cap))
    }

    pub fn image(&self) -> Option<Image<'_>> {
        let texture = self.resource.as_ref()?.cast().ok()?;
        Some(Image {
            of: self.of,
            texture,
        })
    }
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        self.resource = None;
        // SAFETY: this frame is held.
        let _ = unsafe { self.of.dup.ReleaseFrame() };
    }
}

/// A held frame's pixels, on the GPU.
pub struct Image<'a> {
    of: &'a Duplication,
    texture: ID3D11Texture2D,
}

impl Image<'_> {
    /// Copies the marker's patch out, and nothing else.
    pub fn patch(&self) -> Option<Patch> {
        let (ctx, staging) = (&self.of.ctx, &self.of.staging);
        let (left, top) = (MARKER.0 as u32, MARKER.1 as u32);
        let area = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + SIDE as u32,
            bottom: top + SIDE as u32,
            back: 1,
        };
        let from = &self.texture;
        // SAFETY: textures of one device and format; the box is inside the
        // frame, and the staging texture is its size.
        unsafe { ctx.CopySubresourceRegion(staging, 0, 0, 0, 0, from, 0, Some(&area)) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a staging texture the CPU may read, and a valid out-pointer.
        unsafe { ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }.ok()?;
        let mut patch: Patch = [[0; 4]; SIDE * SIDE];
        for (y, row) in patch.as_chunks_mut::<SIDE>().0.iter_mut().enumerate() {
            let offset = y * mapped.RowPitch as usize;
            // SAFETY: mapped until the Unmap below, in SIDE rows that are
            // RowPitch apart and hold SIDE pixels of 4 bytes each.
            let pixels = unsafe {
                let start = mapped.pData.cast::<u8>().add(offset);
                std::slice::from_raw_parts(start.cast::<[u8; 4]>(), SIDE)
            };
            row.copy_from_slice(pixels);
        }
        // SAFETY: mapped above.
        unsafe { ctx.Unmap(staging, 0) };
        Some(patch)
    }
}
