// SPDX-License-Identifier: GPL-3.0-or-later
//! Clock, monitors and hint layout shared by the renderers and the harness.

use windows::Win32::Foundation::{E_POINTER, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::core::{Error, Result};

pub fn qpc() -> i64 {
    let mut t = 0;
    // SAFETY: the pointer is valid for the call.
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    t
}

pub fn qpc_freq() -> i64 {
    let mut f = 1;
    // SAFETY: the pointer is valid for the call.
    let _ = unsafe { QueryPerformanceFrequency(&mut f) };
    f.max(1)
}

#[derive(Clone, Debug)]
pub struct Monitor {
    pub index: usize,
    pub name: String,
    pub adapter_index: u32,
    pub output_index: u32,
    pub adapter: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub scale: f32,
}

pub fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let mut found = Vec::new();
    // SAFETY: DXGI enumeration; loops end on the first error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut a = 0;
        while let Ok(adapter) = factory.EnumAdapters1(a) {
            let adapter_name = wide(&adapter.GetDesc1()?.Description);
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                let desc = output.GetDesc()?;
                if desc.AttachedToDesktop.as_bool() {
                    let r = desc.DesktopCoordinates;
                    found.push(Monitor {
                        index: found.len(),
                        name: wide(&desc.DeviceName),
                        adapter_index: a,
                        output_index: o,
                        adapter: adapter_name.clone(),
                        x: r.left,
                        y: r.top,
                        w: r.right - r.left,
                        h: r.bottom - r.top,
                        scale: dpi_scale(desc.Monitor),
                    });
                }
                o += 1;
            }
            a += 1;
        }
    }
    Ok(found)
}

fn dpi_scale(m: HMONITOR) -> f32 {
    let (mut x, mut y) = (96, 96);
    // SAFETY: out-pointers valid for the call.
    let _ = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x as f32 / 96.0
}

pub fn adapter(index: u32) -> Result<IDXGIAdapter1> {
    // SAFETY: DXGI calls with valid arguments.
    unsafe { CreateDXGIFactory1::<IDXGIFactory1>()?.EnumAdapters1(index) }
}

pub fn device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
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

/// The marker patch every renderer draws, in overlay-local physical pixels.
/// Its colour alternates per trigger so a stale frame can't count as new.
pub const MARKER: (i32, i32, i32) = (8, 8, 4);

/// BGRA as Desktop Duplication delivers it.
pub fn marker_bgra(trigger: u64) -> [u8; 4] {
    if trigger.is_multiple_of(2) {
        [254, 0, 255, 255]
    } else {
        [0, 254, 255, 255]
    }
}

#[derive(Clone, Debug)]
pub struct Hint {
    /// Monitor-local physical pixels.
    pub x: f32,
    pub y: f32,
    pub label: String,
}

const KEYS: &[u8] = b"asdfjkl;";

/// Every label `hints` can produce (two home-row keys: 64 in all).
pub fn all_labels() -> Vec<String> {
    KEYS.iter()
        .flat_map(|&a| {
            KEYS.iter()
                .map(move |&b| [a as char, b as char].iter().collect())
        })
        .collect()
}

/// `count` hints spread over the monitor with a fixed seed, so every run and
/// renderer draws the same thing. Kept clear of the marker corner.
pub fn hints(m: &Monitor, count: usize, trigger: u64) -> Vec<Hint> {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15 ^ (m.index as u64) ^ (trigger << 32);
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    (0..count)
        .map(|i| {
            let x = 40.0 + (next() % (m.w.max(80) as u64 - 80)) as f32;
            let y = 40.0 + (next() % (m.h.max(80) as u64 - 80)) as f32;
            let label = [
                KEYS[i % KEYS.len()] as char,
                KEYS[(i / KEYS.len()) % KEYS.len()] as char,
            ]
            .iter()
            .collect();
            Hint { x, y, label }
        })
        .collect()
}
