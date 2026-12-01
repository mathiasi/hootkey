// SPDX-License-Identifier: GPL-3.0-or-later
//! How long a duplication takes to open and give its first frame, on the
//! desktop and with a full-screen app of our own in front (a process of its
//! own, as a game would be). The device already exists, as it would when
//! capture closes for a full-screen app and opens again at the hotkey.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{DXGI_OUTDUPL_FRAME_INFO, IDXGIResource};
use windows::core::Interface;

use crate::gpu::{self, Gpu, OutputInfo, Rect};
use crate::stats::{Log, ms3};

#[derive(Serialize)]
struct OpenRec<'a> {
    kind: &'static str,
    monitor: &'a str,
    fullscreen: bool,
    /// `DuplicateOutput1` alone.
    dup_us: Option<f32>,
    /// From before `DuplicateOutput1` to the first frame returned.
    first_us: Option<f32>,
    /// To the first frame that carried a desktop image.
    first_image_us: Option<f32>,
    /// The first frame's `LastPresentTime` was set.
    first_presented: Option<bool>,
    first_accumulated: Option<u32>,
    first_dirty_rects: Option<u32>,
    /// A 64×64 patch in the middle of the first frame had a non-zero byte.
    first_has_pixels: Option<bool>,
    error: Option<String>,
}

#[derive(Serialize)]
struct DeviceRec<'a> {
    kind: &'static str,
    monitor: &'a str,
    create_us: f32,
}

/// The full-screen app, as a child process of this executable.
pub struct App(Child);

impl App {
    pub fn start(info: &OutputInfo) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Command::new(exe)
            .args(["fullscreen", "--monitor", &info.name])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("starting the full-screen app: {e}"))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if line.trim() != "ready" {
            let _ = child.kill();
            return Err(format!("full-screen app: {}", line.trim()));
        }
        Ok(Self(child))
    }

    /// Closes its stdin, which ends it; kills it if it doesn't end in 3 s.
    pub fn stop(mut self) {
        drop(self.0.stdin.take());
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
    }
}

pub fn open(log: &Log, info: &OutputInfo, fullscreen: bool, times: usize) -> Result<(), String> {
    let (adapter, output) = gpu::dxgi_output(info).map_err(|e| e.to_string())?;
    if !fullscreen {
        let mut created = Vec::new();
        for _ in 0..3 {
            let t = Instant::now();
            let g = gpu::create_device(&adapter).map_err(|e| e.to_string())?;
            let create_us = gpu::us(t);
            drop(g);
            created.push(create_us);
            log.write(&DeviceRec {
                kind: "device",
                monitor: &info.name,
                create_us,
            });
            thread::sleep(Duration::from_millis(200));
        }
        println!(
            "  {}: a new device takes {} ms (p50 / p95 / max, n=3)",
            info.name,
            ms3(&created)
        );
    }
    let g = gpu::create_device(&adapter).map_err(|e| e.to_string())?;
    let patch =
        gpu::texture(&g.device, 64, 64, gpu::TexKind::Staging).map_err(|e| e.to_string())?;
    let app = if fullscreen {
        let a = App::start(info)?;
        // Time for the compositor to settle on how it shows the app.
        thread::sleep(Duration::from_secs(2));
        Some(a)
    } else {
        None
    };
    let (mut dups, mut firsts, mut images, mut errors) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for _ in 0..times {
        let t = Instant::now();
        let mut rec = OpenRec {
            kind: "open",
            monitor: &info.name,
            fullscreen,
            dup_us: None,
            first_us: None,
            first_image_us: None,
            first_presented: None,
            first_accumulated: None,
            first_dirty_rects: None,
            first_has_pixels: None,
            error: None,
        };
        match gpu::duplicate(&output, &g.device) {
            Ok(dup) => {
                rec.dup_us = Some(gpu::us(t));
                while t.elapsed() < Duration::from_secs(3) && rec.first_image_us.is_none() {
                    let mut fi = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut res: Option<IDXGIResource> = None;
                    // SAFETY: the out-pointers outlive the call; no frame is held.
                    match unsafe { dup.AcquireNextFrame(500, &mut fi, &mut res) } {
                        Ok(()) => {
                            let at = gpu::us(t);
                            if rec.first_us.is_none() {
                                rec.first_us = Some(at);
                                rec.first_presented = Some(fi.LastPresentTime != 0);
                                rec.first_accumulated = Some(fi.AccumulatedFrames);
                                let mut n = 0u32;
                                if fi.TotalMetadataBufferSize > 0 {
                                    let mut rects = vec![
                                        RECT::default();
                                        fi.TotalMetadataBufferSize as usize
                                            / size_of::<RECT>()
                                            + 1
                                    ];
                                    // SAFETY: the buffer holds rects.len() RECTs.
                                    if unsafe {
                                        dup.GetFrameDirtyRects(
                                            (rects.len() * size_of::<RECT>()) as u32,
                                            rects.as_mut_ptr(),
                                            &mut n,
                                        )
                                    }
                                    .is_ok()
                                    {
                                        n /= size_of::<RECT>() as u32;
                                    }
                                }
                                rec.first_dirty_rects = Some(n);
                                rec.first_has_pixels =
                                    res.as_ref().and_then(|r| has_pixels(&g, &patch, r, info));
                            }
                            if fi.LastPresentTime != 0 {
                                rec.first_image_us = Some(at);
                            }
                            drop(res);
                            // SAFETY: a frame is held.
                            let _ = unsafe { dup.ReleaseFrame() };
                        }
                        Err(e)
                            if e.code()
                                == windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAIT_TIMEOUT => {}
                        Err(e) => {
                            rec.error = Some(format!("acquire: {e}"));
                            break;
                        }
                    }
                }
            }
            Err(e) => rec.error = Some(format!("duplicate: {e}")),
        }
        if let Some(v) = rec.dup_us {
            dups.push(v);
        }
        if let Some(v) = rec.first_us {
            firsts.push(v);
        }
        if let Some(v) = rec.first_image_us {
            images.push(v);
        }
        errors += usize::from(rec.error.is_some());
        log.write(&rec);
        thread::sleep(Duration::from_millis(300));
    }
    if let Some(a) = app {
        a.stop();
    }
    println!(
        "  | {} | {} | n={} | duplicate {} | first frame {} | first image {} | errors {} |",
        info.name,
        if fullscreen {
            "full-screen app"
        } else {
            "desktop"
        },
        times,
        ms3(&dups),
        ms3(&firsts),
        ms3(&images),
        errors
    );
    log.flush();
    Ok(())
}

/// Whether a 64×64 patch in the middle of the held frame has a non-zero
/// byte. The bytes are looked at here and dropped.
fn has_pixels(
    g: &Gpu,
    patch: &ID3D11Texture2D,
    res: &IDXGIResource,
    info: &OutputInfo,
) -> Option<bool> {
    let tex: ID3D11Texture2D = res.cast().ok()?;
    let r = Rect {
        x: info.w / 2 - 32,
        y: info.h / 2 - 32,
        w: 64,
        h: 64,
    };
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: both textures are this device's; the box lies inside the frame
    // and fits the patch; this thread is the device's only user.
    unsafe {
        g.ctx
            .CopySubresourceRegion(patch, 0, 0, 0, 0, &tex, 0, Some(&r.as_box()));
        g.ctx.Map(patch, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
        let mut any = false;
        for y in 0..64usize {
            let row = std::slice::from_raw_parts(
                (m.pData as *const u8).add(y * m.RowPitch as usize),
                256,
            );
            any |= row.iter().any(|&b| b != 0);
        }
        g.ctx.Unmap(patch, 0);
        Some(any)
    }
}
