// SPDX-License-Identifier: GPL-3.0-or-later
//! `hootkey --measure`: when hints are really on screen (t2), not only
//! handed to the compositor (t1). Spike A's method: the overlay paints the
//! [`MARKER`] with each show, in a colour that alternates between shows,
//! and one Desktop Duplication thread per monitor reports the first frame
//! in which the marker shows a colour it didn't show before. The frame's
//! `LastPresentTime` is when it was put on screen.
//!
//! Only the 4 × 4 marker patch is copied out of each frame, and only when a
//! dirty rect touches it. No pixels are kept or written anywhere.

#![allow(unsafe_code, reason = "Desktop Duplication and Direct3D")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hootkey_core::{Monitor, MonitorId, Timestamp};
use windows::Win32::Foundation::{E_POINTER, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIFactory1,
    IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::Interface;

use crate::OverlayError;
use crate::win::{MARKER, marker_rgb, outputs};

/// The marker appeared on `monitor` in the colour of shows with this
/// parity, in the frame put on screen `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerSeen {
    pub monitor: MonitorId,
    /// `show % 2` of the show that painted it (see [`crate::Presented::show`]).
    pub parity: u64,
    pub at: Timestamp,
}

/// Per-channel tolerance when matching the marker's colour.
const TOLERANCE: u8 = 8;

/// QPC readings, which `LastPresentTime` is, as [`Timestamp`]s.
#[derive(Clone, Copy)]
struct Clock {
    anchor_count: i64,
    anchor: Timestamp,
    per_second: i64,
}

impl Clock {
    fn new() -> Self {
        let (mut count, mut per_second) = (0i64, 0i64);
        // SAFETY: plain calls with valid out-pointers.
        unsafe {
            let _ = QueryPerformanceFrequency(&mut per_second);
            let _ = QueryPerformanceCounter(&mut count);
        }
        Self {
            anchor_count: count,
            anchor: Timestamp::now(),
            per_second,
        }
    }

    fn at(&self, count: i64) -> Timestamp {
        Timestamp::from_counter(count, self.anchor_count, self.anchor, self.per_second)
    }
}

struct Duplication {
    dup: IDXGIOutputDuplication,
    ctx: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    _device: ID3D11Device,
}

fn open(adapter_index: u32, output_index: u32) -> windows::core::Result<Duplication> {
    // SAFETY: DXGI and D3D11 calls with valid arguments; the out-pointers
    // live for the calls, and the interfaces are owned by the result.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(adapter_index)?;
        let output = adapter.EnumOutputs(output_index)?;
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
        let device: ID3D11Device = device.ok_or(windows::core::Error::from(E_POINTER))?;
        let ctx = ctx.ok_or(windows::core::Error::from(E_POINTER))?;
        let dup = match output
            .cast::<IDXGIOutput5>()
            .and_then(|o| o.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]))
        {
            Ok(d) => d,
            Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?,
        };
        let side = MARKER.2 as u32;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: side,
            Height: side,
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
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or(windows::core::Error::from(E_POINTER))?;
        Ok(Duplication {
            dup,
            ctx,
            staging,
            _device: device,
        })
    }
}

/// True if a dirty rect touches the marker, or the frame came without any.
fn marker_dirty(d: &Duplication, info: &DXGI_OUTDUPL_FRAME_INFO, rects: &mut Vec<RECT>) -> bool {
    if info.TotalMetadataBufferSize == 0 {
        return true;
    }
    let cap = info.TotalMetadataBufferSize as usize / size_of::<RECT>() + 1;
    rects.resize(cap, RECT::default());
    let mut used = 0u32;
    // SAFETY: the buffer holds `cap` RECTs, and its size in bytes is passed.
    let got = unsafe {
        d.dup.GetFrameDirtyRects(
            (cap * size_of::<RECT>()) as u32,
            rects.as_mut_ptr(),
            &mut used,
        )
    };
    if got.is_err() {
        return true;
    }
    let (mx, my, side) = MARKER;
    rects[..(used as usize / size_of::<RECT>()).min(cap)]
        .iter()
        .any(|r| r.left < mx + side && r.right > mx && r.top < my + side && r.bottom > my)
}

/// Which show parity's colour the whole marker patch has, if either.
fn read_marker(d: &Duplication, frame: &ID3D11Texture2D) -> Option<u64> {
    let (mx, my, side) = MARKER;
    let patch = D3D11_BOX {
        left: mx as u32,
        top: my as u32,
        front: 0,
        right: (mx + side) as u32,
        bottom: (my + side) as u32,
        back: 1,
    };
    let close = |bgra: &[u8], rgb: [u8; 3]| {
        bgra[2].abs_diff(rgb[0]) <= TOLERANCE
            && bgra[1].abs_diff(rgb[1]) <= TOLERANCE
            && bgra[0].abs_diff(rgb[2]) <= TOLERANCE
    };
    let (even, odd) = (marker_rgb(0), marker_rgb(1));
    let (mut all_even, mut all_odd) = (true, true);
    // SAFETY: the box is inside the frame; the staging texture is 4 × 4
    // BGRA on the same device; the mapped rows are read before Unmap.
    unsafe {
        d.ctx
            .CopySubresourceRegion(&d.staging, 0, 0, 0, 0, frame, 0, Some(&patch));
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d.ctx
            .Map(&d.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .ok()?;
        for y in 0..side as usize {
            let row = std::slice::from_raw_parts(
                mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize),
                side as usize * 4,
            );
            for px in row.as_chunks::<4>().0 {
                all_even &= close(px, even);
                all_odd &= close(px, odd);
            }
        }
        d.ctx.Unmap(&d.staging, 0);
    }
    match (all_even, all_odd) {
        (true, _) => Some(0),
        (_, true) => Some(1),
        _ => None,
    }
}

/// Watches one monitor until `stop` is set.
fn watch(
    monitor: MonitorId,
    (adapter, output): (u32, u32),
    clock: Clock,
    stop: &AtomicBool,
    seen: &Sender<MarkerSeen>,
) {
    let mut dup: Option<Duplication> = None;
    // What the marker patch showed in the last frame that touched it.
    let mut last: Option<u64> = None;
    let mut rects = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let Some(d) = &dup else {
            // At start, and after the desktop switched (a lock, UAC):
            // duplication has to be opened again.
            dup = open(adapter, output).ok();
            if dup.is_none() {
                thread::sleep(Duration::from_millis(250));
            }
            continue;
        };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: info and resource outlive the call.
        match unsafe { d.dup.AcquireNextFrame(20, &mut info, &mut resource) } {
            Ok(()) => {
                if info.LastPresentTime != 0
                    && marker_dirty(d, &info, &mut rects)
                    && let Some(frame) = resource
                        .as_ref()
                        .and_then(|r| r.cast::<ID3D11Texture2D>().ok())
                {
                    let now = read_marker(d, &frame);
                    if let Some(parity) = now
                        && last != now
                    {
                        let _ = seen.send(MarkerSeen {
                            monitor,
                            parity,
                            at: clock.at(info.LastPresentTime),
                        });
                    }
                    last = now;
                }
                drop(resource);
                // SAFETY: a frame is held.
                let _ = unsafe { d.dup.ReleaseFrame() };
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
            Err(_) => dup = None,
        }
    }
}

/// One Desktop Duplication thread per monitor, until dropped.
pub struct MarkerObserver {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for MarkerObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkerObserver")
            .field("monitors", &self.threads.len())
            .finish()
    }
}

impl MarkerObserver {
    /// Starts watching `monitors`; every sighting goes to `seen`.
    pub fn start(monitors: &[Monitor], seen: Sender<MarkerSeen>) -> Result<Self, OverlayError> {
        let outputs = outputs()?;
        let clock = Clock::new();
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for m in monitors {
            let output = outputs
                .iter()
                .find(|o| (o.desktop.left, o.desktop.top) == (m.origin.x as i32, m.origin.y as i32))
                .map(|o| (o.adapter_index, o.output_index))
                .ok_or(OverlayError::UnknownMonitor(m.id))?;
            let (thread_stop, seen, id) = (stop.clone(), seen.clone(), m.id);
            // Open once here, so a monitor that can't be duplicated fails
            // the start rather than going quiet.
            let (ready_tx, ready_rx) = channel();
            threads.push(thread::spawn(move || {
                let _ = ready_tx.send(
                    open(output.0, output.1)
                        .map(drop)
                        .map_err(|e| e.to_string()),
                );
                watch(id, output, clock, &thread_stop, &seen);
            }));
            match ready_rx.recv() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    let observer = Self { stop, threads };
                    drop(observer);
                    return Err(OverlayError::Os(format!(
                        "Desktop Duplication on {}: {e}",
                        m.name
                    )));
                }
                Err(_) => {
                    let observer = Self { stop, threads };
                    drop(observer);
                    return Err(OverlayError::Os(format!(
                        "the observer for {} died",
                        m.name
                    )));
                }
            }
        }
        Ok(Self { stop, threads })
    }
}

impl Drop for MarkerObserver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
