// SPDX-License-Identifier: GPL-3.0-or-later
//! Watches one monitor with Desktop Duplication and reports every change of
//! what the marker patch shows: the even-trigger colour, the odd-trigger
//! colour, or something else. Each change carries the frame's
//! `LastPresentTime`, on the same QPC clock as the hook. Triggers are matched
//! to changes afterwards, so there is no race between arming and the frame.

use std::sync::mpsc::{Receiver, Sender};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication,
};
use windows::core::{Interface, Result};

use crate::common::{self, MARKER, Monitor};

pub enum Cmd {
    Stop,
}

/// What the marker patch shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    /// The colour of trigger `n` with `n` even (0) or odd (1).
    Marker(u64),
    Other,
}

/// The marker patch changed to `shows` in the frame presented at `present_qpc`.
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub monitor: usize,
    pub present_qpc: i64,
    pub shows: Shows,
    /// The patch's top-left pixel, BGRA, for diagnosing `Other`.
    pub px: [u8; 4],
}

struct Dup {
    dup: IDXGIOutputDuplication,
    ctx: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    _device: ID3D11Device,
}

fn open(m: &Monitor) -> Result<Dup> {
    // SAFETY: DXGI/D3D11 calls with valid arguments; out-pointers live for the calls.
    unsafe {
        let adapter = common::adapter(m.adapter_index)?;
        let output = adapter.EnumOutputs(m.output_index)?;
        let (device, ctx) = common::device(&adapter)?;
        let dup = match output
            .cast::<IDXGIOutput5>()
            .and_then(|o| o.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]))
        {
            Ok(d) => d,
            Err(_) => output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: MARKER.2 as u32,
            Height: MARKER.2 as u32,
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
        let staging = staging.ok_or(windows::core::Error::from(
            windows::Win32::Foundation::E_POINTER,
        ))?;
        Ok(Dup {
            dup,
            ctx,
            staging,
            _device: device,
        })
    }
}

/// True if any dirty rect touches the marker, or the frame came without rects.
fn marker_dirty(d: &Dup, info: &DXGI_OUTDUPL_FRAME_INFO, rects: &mut Vec<RECT>) -> bool {
    if info.TotalMetadataBufferSize == 0 {
        return true;
    }
    let cap = info.TotalMetadataBufferSize as usize / size_of::<RECT>() + 1;
    rects.resize(cap, RECT::default());
    let mut used = 0u32;
    // SAFETY: the buffer holds `cap` RECTs; we pass its size in bytes.
    if unsafe {
        d.dup.GetFrameDirtyRects(
            (cap * size_of::<RECT>()) as u32,
            rects.as_mut_ptr(),
            &mut used,
        )
    }
    .is_err()
    {
        return true;
    }
    let (mx, my, ms) = MARKER;
    rects[..used as usize / size_of::<RECT>()]
        .iter()
        .any(|r| r.left < mx + ms && r.right > mx && r.top < my + ms && r.bottom > my)
}

/// Reads the marker patch of the held frame. All 16 pixels must match a
/// marker colour (small tolerance for colour management) to count.
fn read_marker(d: &Dup, frame: &ID3D11Texture2D) -> Option<(Shows, [u8; 4])> {
    let (mx, my, ms) = MARKER;
    let bx = D3D11_BOX {
        left: mx as u32,
        top: my as u32,
        front: 0,
        right: (mx + ms) as u32,
        bottom: (my + ms) as u32,
        back: 1,
    };
    let close = |px: &[u8; 4], want: [u8; 4]| {
        px.iter()
            .zip(want)
            .take(3)
            .all(|(&a, b)| a.abs_diff(b) <= 8)
    };
    // SAFETY: the box is inside the frame; staging is 4x4 BGRA on the same device;
    // the mapped data is read only before Unmap.
    unsafe {
        d.ctx
            .CopySubresourceRegion(&d.staging, 0, 0, 0, 0, frame, 0, Some(&bx));
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        d.ctx
            .Map(&d.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .ok()?;
        let (mut even, mut odd) = (true, true);
        let mut first = [0u8; 4];
        for y in 0..ms as usize {
            let row = std::slice::from_raw_parts(
                (mapped.pData as *const u8).add(y * mapped.RowPitch as usize),
                ms as usize * 4,
            );
            for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                if x == 0 && y == 0 {
                    first = *px;
                }
                even &= close(px, common::marker_bgra(0));
                odd &= close(px, common::marker_bgra(1));
            }
        }
        d.ctx.Unmap(&d.staging, 0);
        let shows = match (even, odd) {
            (true, _) => Shows::Marker(0),
            (_, true) => Shows::Marker(1),
            _ => Shows::Other,
        };
        Some((shows, first))
    }
}

pub fn spawn(
    m: Monitor,
    cmds: Receiver<Cmd>,
    changes: Sender<Change>,
    ready: Sender<std::result::Result<(), String>>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut dup = match open(&m) {
            Ok(d) => {
                let _ = ready.send(Ok(()));
                Some(d)
            }
            Err(e) => {
                let _ = ready.send(Err(format!("{}: {e}", m.name)));
                return;
            }
        };
        // A change is a new classification, or an `Other` whose colour moved
        // by more than the tolerance (so a wrong-coloured marker shows up).
        let mut last: Option<(Shows, [u8; 4])> = None;
        let moved = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).take(3).any(|(&x, y)| x.abs_diff(y) > 8);
        let mut rects = Vec::new();
        loop {
            if let Ok(Cmd::Stop) = cmds.try_recv() {
                return;
            }
            let Some(d) = &dup else {
                dup = open(&m).ok();
                thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            // SAFETY: info and resource outlive the call.
            match unsafe { d.dup.AcquireNextFrame(5, &mut info, &mut resource) } {
                Ok(()) => {
                    if info.LastPresentTime != 0
                        && marker_dirty(d, &info, &mut rects)
                        && let Some(frame) = resource
                            .as_ref()
                            .and_then(|r| r.cast::<ID3D11Texture2D>().ok())
                        && let Some((shows, px)) = read_marker(d, &frame)
                        && last.is_none_or(|(s, p)| {
                            s != shows || (shows == Shows::Other && moved(p, px))
                        })
                    {
                        last = Some((shows, px));
                        let _ = changes.send(Change {
                            monitor: m.index,
                            present_qpc: info.LastPresentTime,
                            shows,
                            px,
                        });
                    }
                    drop(resource);
                    // SAFETY: a frame is held.
                    let _ = unsafe { d.dup.ReleaseFrame() };
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(_) => dup = None,
            }
        }
    })
}
