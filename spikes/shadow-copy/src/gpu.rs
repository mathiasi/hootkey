// SPDX-License-Identifier: GPL-3.0-or-later
//! DXGI and Direct3D 11 helpers: outputs, devices, duplications, textures,
//! the device lock, and GPU timestamps.

use std::time::Instant;

use serde::Serialize;
use windows::Win32::Foundation::{E_POINTER, HMODULE, S_OK};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_QUERY_DATA_TIMESTAMP_DISJOINT, D3D11_QUERY_DESC,
    D3D11_QUERY_TIMESTAMP, D3D11_QUERY_TIMESTAMP_DISJOINT, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Query,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutput5, IDXGIOutputDuplication,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::core::{Error, Interface, Result};

/// A rectangle in a monitor's own physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn area(&self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }

    pub fn as_box(&self) -> D3D11_BOX {
        D3D11_BOX {
            left: self.x,
            top: self.y,
            front: 0,
            right: self.x + self.w,
            bottom: self.y + self.h,
            back: 1,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct OutputInfo {
    /// `DISPLAYn`.
    pub name: String,
    pub gpu: String,
    pub vendor: &'static str,
    pub adapter: u32,
    pub output: u32,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub scale: f64,
    pub primary: bool,
    /// The user-mode driver's version.
    pub driver: String,
}

/// Every output attached to the desktop, with its adapter and scale.
pub fn outputs() -> Result<Vec<OutputInfo>> {
    // SAFETY: DXGI enumeration on objects we own; loops end at the first error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut found = Vec::new();
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let desc = adapter.GetDesc1()?;
            let gpu = wide(&desc.Description);
            let vendor = match desc.VendorId {
                0x10DE => "nvidia",
                0x8086 => "intel",
                0x1002 => "amd",
                _ => "other",
            };
            let driver = adapter
                .CheckInterfaceSupport(&IDXGIDevice::IID)
                .map(|v| {
                    let v = v as u64;
                    format!(
                        "{}.{}.{}.{}",
                        v >> 48,
                        (v >> 32) & 0xFFFF,
                        (v >> 16) & 0xFFFF,
                        v & 0xFFFF
                    )
                })
                .unwrap_or_default();
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                let d = output.GetDesc()?;
                if d.AttachedToDesktop.as_bool() {
                    let r = d.DesktopCoordinates;
                    let (mut dx, mut dy) = (96, 96);
                    let _ = GetDpiForMonitor(d.Monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
                    let name = wide(&d.DeviceName);
                    found.push(OutputInfo {
                        name: name.trim_start_matches(r"\\.\").to_string(),
                        gpu: gpu.clone(),
                        vendor,
                        adapter: a,
                        output: o,
                        x: r.left,
                        y: r.top,
                        w: (r.right - r.left) as u32,
                        h: (r.bottom - r.top) as u32,
                        scale: f64::from(dx) / 96.0,
                        primary: r.left == 0 && r.top == 0,
                        driver: driver.clone(),
                    });
                }
                o += 1;
            }
            a += 1;
        }
        Ok(found)
    }
}

pub fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

pub fn adapter(index: u32) -> Result<IDXGIAdapter1> {
    // SAFETY: plain DXGI calls.
    unsafe { CreateDXGIFactory1::<IDXGIFactory1>()?.EnumAdapters1(index) }
}

pub fn dxgi_output(info: &OutputInfo) -> Result<(IDXGIAdapter1, IDXGIOutput)> {
    let adapter = adapter(info.adapter)?;
    // SAFETY: plain enumeration.
    let output = unsafe { adapter.EnumOutputs(info.output) }?;
    Ok((adapter, output))
}

/// A device and its immediate context. Direct3D 11 devices are free-threaded;
/// the context is used by one thread at a time, or under the device lock.
#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
}

// SAFETY: see `Gpu`. Every use of `ctx` from more than one thread goes through
// `Lock` with multithread protection on (`protect`).
unsafe impl Send for Gpu {}
// SAFETY: as above.
unsafe impl Sync for Gpu {}

/// Moves a COM object to another thread. Used for objects that one thread
/// owns from then on (a duplication, a texture), or that are thread-safe.
pub struct SendBox<T>(pub T);
// SAFETY: see the type's comment; each use says which case it is.
unsafe impl<T> Send for SendBox<T> {}

pub fn create_device(adapter: &IDXGIAdapter1) -> Result<Gpu> {
    let (mut device, mut ctx) = (None, None);
    // SAFETY: a live adapter; the out-pointers outlive the call.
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
    Ok(Gpu {
        device: device.ok_or(Error::from(E_POINTER))?,
        ctx: ctx.ok_or(Error::from(E_POINTER))?,
    })
}

/// Turns multithread protection on and returns the device's lock.
pub fn protect(gpu: &Gpu) -> Result<ID3D11Multithread> {
    let mt: ID3D11Multithread = gpu.ctx.cast()?;
    // SAFETY: plain call on a live interface.
    unsafe {
        let _ = mt.SetMultithreadProtected(true);
    }
    Ok(mt)
}

/// Holds the device lock until dropped.
pub struct Lock<'a>(&'a ID3D11Multithread);

impl<'a> Lock<'a> {
    pub fn enter(mt: &'a ID3D11Multithread) -> Self {
        // SAFETY: paired with Leave in Drop, on the same thread.
        unsafe { mt.Enter() };
        Self(mt)
    }
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        // SAFETY: entered in `enter` on this thread.
        unsafe { self.0.Leave() };
    }
}

pub fn duplicate(output: &IDXGIOutput, device: &ID3D11Device) -> Result<IDXGIOutputDuplication> {
    // SAFETY: DXGI calls with live objects.
    unsafe {
        match output.cast::<IDXGIOutput5>() {
            Ok(o5) => match o5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) {
                Ok(dup) => Ok(dup),
                Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(device),
            },
            Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(device),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TexKind {
    /// GPU only: a shadow copy read by the same device.
    Plain,
    /// GPU only, shareable with another device through a keyed mutex.
    Shared,
    /// CPU-readable.
    Staging,
}

pub fn texture(device: &ID3D11Device, w: u32, h: u32, kind: TexKind) -> Result<ID3D11Texture2D> {
    let (usage, bind, cpu, misc) = match kind {
        TexKind::Plain => (D3D11_USAGE_DEFAULT, 0, 0, 0),
        // The combination Direct3D 11.1 guarantees can be shared.
        TexKind::Shared => (
            D3D11_USAGE_DEFAULT,
            (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            0,
            D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
        ),
        TexKind::Staging => (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0),
    };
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
        Usage: usage,
        BindFlags: bind,
        CPUAccessFlags: cpu,
        MiscFlags: misc,
    };
    let mut tex = None;
    // SAFETY: a valid description; the out-pointer outlives the call.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.ok_or(Error::from(E_POINTER))
}

pub fn texture_size(tex: &ID3D11Texture2D) -> (u32, u32) {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: desc is a valid out-pointer.
    unsafe { tex.GetDesc(&mut desc) };
    (desc.Width, desc.Height)
}

/// GPU time of a few commands, read back a few frames later without waiting.
pub struct GpuTimer {
    slots: Vec<Slot>,
    next: usize,
}

struct Slot {
    disjoint: ID3D11Query,
    begin: ID3D11Query,
    end: ID3D11Query,
    busy: bool,
    tag: u64,
}

impl GpuTimer {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let make = |kind| -> Result<ID3D11Query> {
            let mut q = None;
            let desc = D3D11_QUERY_DESC {
                Query: kind,
                MiscFlags: 0,
            };
            // SAFETY: a valid description and out-pointer.
            unsafe { device.CreateQuery(&desc, Some(&mut q))? };
            q.ok_or(Error::from(E_POINTER))
        };
        let slots = (0..8)
            .map(|_| {
                Ok(Slot {
                    disjoint: make(D3D11_QUERY_TIMESTAMP_DISJOINT)?,
                    begin: make(D3D11_QUERY_TIMESTAMP)?,
                    end: make(D3D11_QUERY_TIMESTAMP)?,
                    busy: false,
                    tag: 0,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { slots, next: 0 })
    }

    /// Starts timing; returns the slot to `stop`, or None when all are busy.
    pub fn start(&mut self, ctx: &ID3D11DeviceContext, tag: u64) -> Option<usize> {
        let i = self.next;
        let s = &mut self.slots[i];
        if s.busy {
            return None;
        }
        // SAFETY: queries of this context's device.
        unsafe {
            ctx.Begin(&s.disjoint);
            ctx.End(&s.begin);
        }
        s.busy = true;
        s.tag = tag;
        self.next = (i + 1) % self.slots.len();
        Some(i)
    }

    pub fn stop(&mut self, ctx: &ID3D11DeviceContext, slot: usize) {
        let s = &self.slots[slot];
        // SAFETY: queries of this context's device, begun in `start`.
        unsafe {
            ctx.End(&s.end);
            ctx.End(&s.disjoint);
        }
    }

    /// Results that are ready, as (tag, µs).
    pub fn poll(&mut self, ctx: &ID3D11DeviceContext) -> Vec<(u64, f32)> {
        let mut done = Vec::new();
        for s in &mut self.slots {
            if !s.busy {
                continue;
            }
            let mut dj = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
            let (mut t0, mut t1) = (0u64, 0u64);
            if get_data(ctx, &s.disjoint, &mut dj)
                && get_data(ctx, &s.begin, &mut t0)
                && get_data(ctx, &s.end, &mut t1)
            {
                s.busy = false;
                if !dj.Disjoint.as_bool() && dj.Frequency > 0 {
                    let us = (t1.wrapping_sub(t0)) as f64 * 1e6 / dj.Frequency as f64;
                    done.push((s.tag, us as f32));
                }
            }
        }
        done
    }
}

/// `GetData` without flushing; true only when the result is ready (S_OK, not
/// S_FALSE, which the `windows` crate's wrapper also returns as Ok).
fn get_data<T>(ctx: &ID3D11DeviceContext, q: &ID3D11Query, out: &mut T) -> bool {
    const DONOTFLUSH: u32 = 1;
    // SAFETY: calling the context's own GetData through its vtable with a live
    // query and an out-buffer of the query's data size.
    let hr = unsafe {
        (Interface::vtable(ctx).GetData)(
            Interface::as_raw(ctx),
            Interface::as_raw(q),
            (out as *mut T).cast(),
            size_of::<T>() as u32,
            DONOTFLUSH,
        )
    };
    hr == S_OK
}

/// Microseconds since `t`.
pub fn us(t: Instant) -> f32 {
    t.elapsed().as_secs_f32() * 1e6
}
