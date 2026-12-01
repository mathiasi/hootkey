// SPDX-License-Identifier: GPL-3.0-or-later
//! One capture thread per monitor, waiting in `AcquireNextFrame`, and a reader
//! of its pixels on another thread. Three ways to read:
//! - `Shared`: the capture thread copies each frame's dirty rects into a
//!   shadow texture on its own device and releases the frame at once. The
//!   reader uses the same device, under its multithread lock.
//! - `Own`: the same shadow copy, shared with a reader device of its own
//!   through a keyed mutex.
//! - `None`: no shadow. The reader asks the capture thread, which reads from
//!   the frame it holds when the next frame comes.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::{E_POINTER, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_ERROR_WAS_STILL_DRAWING, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, IDXGIKeyedMutex, IDXGIOutput, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::System::Threading::{GetCurrentThreadId, INFINITE};
use windows::core::{Error, Interface, Result};

use crate::gpu::{self, Gpu, GpuTimer, Lock, OutputInfo, Rect, SendBox, TexKind, us};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reading {
    None,
    Shared,
    Own,
}

impl Reading {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "none" => Self::None,
            "shared" => Self::Shared,
            "own" => Self::Own,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Shared => "shared",
            Self::Own => "own",
        }
    }
}

pub struct Setup<'a> {
    pub info: &'a OutputInfo,
    pub reading: Reading,
    /// Capture on this device instead of a new one, e.g. the overlay's.
    pub device: Option<Gpu>,
    /// For `Own`: the reader's device, instead of a new one.
    pub reader_device: Option<Gpu>,
    pub timeout_ms: u32,
}

#[derive(Default)]
pub struct State {
    pub stop: AtomicBool,
    /// True while the capture thread is inside `AcquireNextFrame`.
    pub waiting: AtomicBool,
    /// Frames with a new desktop image (or the first), copied or served.
    pub image_frames: AtomicU64,
    pub tid: AtomicU32,
    /// A tag the controller sets, copied into each frame's record.
    pub part: AtomicU8,
    slot: Mutex<Slot>,
    served: Condvar,
}

#[derive(Default)]
struct Slot {
    request: Option<(Vec<Rect>, bool)>,
    busy: bool,
    result: Option<ReadTiming>,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct ReadTiming {
    /// Waiting for the device lock or the keyed mutex; for `None`, for a frame.
    pub wait_us: f32,
    /// Copying to staging until the map succeeds: the GPU's part.
    pub gpu_us: f32,
    /// Copying the mapped rows into memory.
    pub copy_us: f32,
    pub total_us: f32,
    pub bytes: usize,
    /// The first row read was all zero bytes, as an empty texture's would be.
    pub blank: bool,
    pub served: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct FrameRec {
    pub t_ms: f32,
    pub part: u8,
    pub image: bool,
    pub rects: u32,
    pub moves: u32,
    pub dirty_px: u64,
    /// From `AcquireNextFrame` returning to `ReleaseFrame` done.
    pub handle_us: f32,
    /// Waiting for the device lock or keyed mutex before the shadow copy.
    pub lock_us: f32,
    /// GPU time of the shadow copy, when a timer slot was free.
    pub gpu_us: Option<f32>,
}

#[derive(Default)]
pub struct CaptureLog {
    pub frames: Vec<FrameRec>,
    pub timeouts: u64,
    pub errors: Vec<String>,
    pub reopens: u32,
}

pub struct Capture {
    pub state: Arc<State>,
    thread: Option<JoinHandle<CaptureLog>>,
}

impl Capture {
    /// Stops the thread; it notices within one acquire timeout.
    pub fn stop(mut self) -> CaptureLog {
        self.state.stop.store(true, Ordering::Release);
        self.thread
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub enum Reader {
    Shared {
        gpu: Gpu,
        mt: ID3D11Multithread,
        shadow: ID3D11Texture2D,
        staging: ID3D11Texture2D,
        size: (u32, u32),
    },
    Own {
        gpu: Gpu,
        shadow: ID3D11Texture2D,
        keyed: IDXGIKeyedMutex,
        staging: ID3D11Texture2D,
        size: (u32, u32),
    },
    Via {
        state: Arc<State>,
    },
}

/// What the capture thread owns.
struct Owned {
    dup: Option<IDXGIOutputDuplication>,
    output: IDXGIOutput,
    gpu: Gpu,
    mt: ID3D11Multithread,
    shadow: Option<ID3D11Texture2D>,
    keyed: Option<IDXGIKeyedMutex>,
    /// For `None`: the copy target of reads served from the held frame.
    staging: Option<ID3D11Texture2D>,
    size: (u32, u32),
    timeout_ms: u32,
}

pub fn start(s: Setup) -> Result<(Capture, Reader)> {
    let (adapter, output) = gpu::dxgi_output(s.info)?;
    let cap = match s.device {
        Some(g) => g,
        None => gpu::create_device(&adapter)?,
    };
    let mt = gpu::protect(&cap)?;
    let size = (s.info.w, s.info.h);
    let state = Arc::new(State::default());
    let (shadow, keyed, staging, reader) = match s.reading {
        Reading::Shared => {
            let shadow = gpu::texture(&cap.device, size.0, size.1, TexKind::Plain)?;
            let staging = gpu::texture(&cap.device, size.0, size.1, TexKind::Staging)?;
            let reader = Reader::Shared {
                gpu: cap.clone(),
                mt: mt.clone(),
                shadow: shadow.clone(),
                staging,
                size,
            };
            (Some(shadow), None, None, reader)
        }
        Reading::Own => {
            let shadow = gpu::texture(&cap.device, size.0, size.1, TexKind::Shared)?;
            let keyed: IDXGIKeyedMutex = shadow.cast()?;
            // SAFETY: a texture created with a keyed mutex is shareable.
            let handle = unsafe { shadow.cast::<IDXGIResource>()?.GetSharedHandle()? };
            let rgpu = match s.reader_device {
                Some(g) => g,
                None => gpu::create_device(&adapter)?,
            };
            let mut opened: Option<ID3D11Texture2D> = None;
            // SAFETY: the handle comes from a live texture on the same adapter.
            unsafe { rgpu.device.OpenSharedResource(handle, &mut opened)? };
            let rshadow = opened.ok_or(Error::from(E_POINTER))?;
            let rkeyed: IDXGIKeyedMutex = rshadow.cast()?;
            let staging = gpu::texture(&rgpu.device, size.0, size.1, TexKind::Staging)?;
            let reader = Reader::Own {
                gpu: rgpu,
                shadow: rshadow,
                keyed: rkeyed,
                staging,
                size,
            };
            (Some(shadow), Some(keyed), None, reader)
        }
        Reading::None => {
            let staging = gpu::texture(&cap.device, size.0, size.1, TexKind::Staging)?;
            let reader = Reader::Via {
                state: Arc::clone(&state),
            };
            (None, None, Some(staging), reader)
        }
    };
    let dup = gpu::duplicate(&output, &cap.device)?;
    let owned = SendBox(Owned {
        dup: Some(dup),
        output,
        gpu: cap,
        mt,
        shadow,
        keyed,
        staging,
        size,
        timeout_ms: s.timeout_ms,
    });
    let st = Arc::clone(&state);
    let name = format!("capture {}", s.info.name);
    let thread = thread::Builder::new()
        .name(name)
        .spawn(move || {
            // SAFETY of the move: from here on only this thread uses the
            // duplication and the output; the device and textures are
            // free-threaded, and the context is used under the device lock.
            let owned = owned;
            run(owned.0, &st)
        })
        .map_err(|_| Error::from(E_POINTER))?;
    let capture = Capture {
        state,
        thread: Some(thread),
    };
    // The first frame comes at once, with the whole screen.
    let until = Instant::now() + Duration::from_secs(3);
    while capture.state.image_frames.load(Ordering::Acquire) == 0 {
        if Instant::now() > until {
            // A display that is off, or another desktop, gives no frame.
            return Err(Error::new(
                DXGI_ERROR_WAIT_TIMEOUT,
                "no first frame within 3 s",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok((capture, reader))
}

fn run(mut o: Owned, state: &State) -> CaptureLog {
    // SAFETY: plain call.
    state
        .tid
        .store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    let start = Instant::now();
    let mut log = CaptureLog::default();
    let mut timer = GpuTimer::new(&o.gpu.device).ok();
    let mut dirty: Vec<RECT> = Vec::new();
    let mut moves: Vec<DXGI_OUTDUPL_MOVE_RECT> = Vec::new();
    let mut copies: Vec<Rect> = Vec::new();
    let mut out: Vec<u8> = Vec::new();
    let mut first = true;
    let mut last_error = String::new();

    while !state.stop.load(Ordering::Acquire) {
        let Some(dup) = &o.dup else {
            thread::sleep(Duration::from_millis(20));
            match gpu::duplicate(&o.output, &o.gpu.device) {
                Ok(d) => {
                    o.dup = Some(d);
                    log.reopens += 1;
                    first = true;
                }
                Err(e) => {
                    let msg = format!("reopen: {e}");
                    if msg != last_error {
                        log.errors.push(msg.clone());
                        last_error = msg;
                    }
                }
            }
            continue;
        };
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        state.waiting.store(true, Ordering::Release);
        // SAFETY: the out-pointers outlive the call; no frame is held.
        let acquired = unsafe { dup.AcquireNextFrame(o.timeout_ms, &mut info, &mut res) };
        state.waiting.store(false, Ordering::Release);
        match acquired {
            Ok(()) => {
                let t = Instant::now();
                let image = info.LastPresentTime != 0 || first;
                let (mut n_rects, mut n_moves, mut dirty_px) = (0, 0, 0);
                copies.clear();
                if image {
                    read_metadata(dup, &info, &mut moves, &mut dirty);
                    n_rects = dirty.len() as u32;
                    n_moves = moves.len() as u32;
                    // Move rects count as dirty at both ends (docs/PLAN.md).
                    for m in &moves {
                        let d = m.DestinationRect;
                        copies.push(clip(&d, o.size));
                        let (w, h) = (d.right - d.left, d.bottom - d.top);
                        let s = RECT {
                            left: m.SourcePoint.x,
                            top: m.SourcePoint.y,
                            right: m.SourcePoint.x + w,
                            bottom: m.SourcePoint.y + h,
                        };
                        copies.push(clip(&s, o.size));
                    }
                    copies.extend(dirty.iter().map(|r| clip(r, o.size)));
                    copies.retain(|r| r.w > 0 && r.h > 0);
                    dirty_px = copies.iter().map(Rect::area).sum();
                }
                let tex: Option<ID3D11Texture2D> = res.as_ref().and_then(|r| r.cast().ok());
                let tex = tex.filter(|t| gpu::texture_size(t) == o.size);
                if tex.is_none() && image && !log.errors.iter().any(|e| e == "frame size") {
                    log.errors.push("frame size".into());
                }
                let mut lock_us = 0.0;
                let index = log.frames.len() as u64;
                if let (Some(shadow), Some(tex)) = (&o.shadow, &tex) {
                    if image {
                        let t0 = Instant::now();
                        if let Some(k) = &o.keyed {
                            // SAFETY: plain call; released below.
                            let _ = unsafe { k.AcquireSync(0, INFINITE) };
                        }
                        let guard = Lock::enter(&o.mt);
                        lock_us = us(t0);
                        let ctx = &o.gpu.ctx;
                        let slot = timer.as_mut().and_then(|tm| tm.start(ctx, index));
                        // SAFETY: both textures are this device's, the same size and
                        // format; the boxes lie inside them.
                        unsafe {
                            if first || copies.is_empty() {
                                ctx.CopyResource(shadow, tex);
                            } else {
                                for r in &copies {
                                    ctx.CopySubresourceRegion(
                                        shadow,
                                        0,
                                        r.x,
                                        r.y,
                                        0,
                                        tex,
                                        0,
                                        Some(&r.as_box()),
                                    );
                                }
                            }
                        }
                        if let (Some(tm), Some(s)) = (timer.as_mut(), slot) {
                            tm.stop(ctx, s);
                        }
                        drop(guard);
                        if let Some(k) = &o.keyed {
                            // SAFETY: acquired above on this thread.
                            let _ = unsafe { k.ReleaseSync(0) };
                        }
                        state.image_frames.fetch_add(1, Ordering::AcqRel);
                    }
                } else if o.shadow.is_none() {
                    if let (Some(tex), Some(staging)) = (&tex, &o.staging) {
                        serve(&o, state, tex, staging, &mut out);
                    }
                    if image {
                        state.image_frames.fetch_add(1, Ordering::AcqRel);
                    }
                }
                drop(tex);
                drop(res);
                // SAFETY: a frame is held.
                let _ = unsafe { dup.ReleaseFrame() };
                let handle_us = us(t);
                if let Some(tm) = timer.as_mut() {
                    let _guard = Lock::enter(&o.mt);
                    for (tag, g) in tm.poll(&o.gpu.ctx) {
                        if let Some(f) = log.frames.get_mut(tag as usize) {
                            f.gpu_us = Some(g);
                        }
                    }
                }
                log.frames.push(FrameRec {
                    t_ms: start.elapsed().as_secs_f32() * 1000.0,
                    part: state.part.load(Ordering::Relaxed),
                    image,
                    rects: n_rects,
                    moves: n_moves,
                    dirty_px,
                    handle_us,
                    lock_us,
                    gpu_us: None,
                });
                first = false;
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => log.timeouts += 1,
            Err(e) => {
                log.errors.push(format!("acquire: {e}"));
                o.dup = None;
            }
        }
    }
    // A read still waiting gets an answer.
    state.served.notify_all();
    log
}

/// `None` mode: serves a pending read from the frame this thread holds.
fn serve(
    o: &Owned,
    state: &State,
    tex: &ID3D11Texture2D,
    staging: &ID3D11Texture2D,
    out: &mut Vec<u8>,
) {
    let (rects, full) = {
        let mut s = state.slot.lock().unwrap();
        match s.request.take() {
            Some(r) => {
                s.busy = true;
                r
            }
            None => return,
        }
    };
    let t = Instant::now();
    let timing = {
        let _guard = Lock::enter(&o.mt);
        issue(&o.gpu.ctx, staging, tex, &rects, full);
        // SAFETY: plain call.
        unsafe { o.gpu.ctx.Flush() };
        map_and_copy(&o.gpu.ctx, staging, &rects, full.then_some(o.size), out)
    };
    let mut r = ReadTiming {
        served: timing.is_ok(),
        ..Default::default()
    };
    if let Ok((copy_us, blank)) = timing {
        r.gpu_us = us(t) - copy_us;
        r.copy_us = copy_us;
        r.bytes = out.len();
        r.blank = blank;
    }
    let mut s = state.slot.lock().unwrap();
    s.busy = false;
    s.result = Some(r);
    state.served.notify_all();
}

fn clip(r: &RECT, (w, h): (u32, u32)) -> Rect {
    let l = r.left.clamp(0, w as i32) as u32;
    let t = r.top.clamp(0, h as i32) as u32;
    let rr = r.right.clamp(0, w as i32) as u32;
    let b = r.bottom.clamp(0, h as i32) as u32;
    Rect {
        x: l,
        y: t,
        w: rr.saturating_sub(l),
        h: b.saturating_sub(t),
    }
}

/// Queues the copies of `rects` (or all of `src`) into `dst` at the same place.
fn issue(
    ctx: &ID3D11DeviceContext,
    dst: &ID3D11Texture2D,
    src: &ID3D11Texture2D,
    rects: &[Rect],
    full: bool,
) {
    // SAFETY: both textures belong to ctx's device and match in size and
    // format; the boxes lie inside them.
    unsafe {
        if full {
            ctx.CopyResource(dst, src);
        } else {
            for r in rects {
                ctx.CopySubresourceRegion(dst, 0, r.x, r.y, 0, src, 0, Some(&r.as_box()));
            }
        }
    }
}

/// Maps `staging` once the GPU is done, without holding the device lock while
/// waiting, and copies `rects` (or the whole `full` size) into `out`, packed.
/// Returns the µs of the copy into memory, and whether the first row is blank.
fn map_and_copy(
    ctx: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    rects: &[Rect],
    full: Option<(u32, u32)>,
    out: &mut Vec<u8>,
) -> Result<(f32, bool)> {
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    loop {
        // SAFETY: a staging texture of ctx's device; m outlives the call.
        let r = unsafe {
            ctx.Map(
                staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut m),
            )
        };
        match r {
            Ok(()) => break,
            Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => thread::yield_now(),
            Err(e) => return Err(e),
        }
    }
    let t = Instant::now();
    out.clear();
    let pitch = m.RowPitch as usize;
    let base = m.pData as *const u8;
    let all = full.map(|(w, h)| Rect { x: 0, y: 0, w, h });
    let list: &[Rect] = match &all {
        Some(a) => std::slice::from_ref(a),
        None => rects,
    };
    for r in list {
        for y in r.y..r.y + r.h {
            // SAFETY: the mapped texture has the monitor's size, so row `y`
            // and columns x..x+w lie inside it; we only read.
            let row = unsafe {
                std::slice::from_raw_parts(
                    base.add(y as usize * pitch + r.x as usize * 4),
                    r.w as usize * 4,
                )
            };
            out.extend_from_slice(row);
        }
    }
    // SAFETY: mapped above.
    unsafe { ctx.Unmap(staging, 0) };
    let first_row = list.first().map_or(0, |r| r.w as usize * 4).min(out.len());
    let blank = out[..first_row].iter().all(|&b| b == 0);
    Ok((us(t), blank))
}

impl Reader {
    /// Copies `rects` (or the whole monitor, with `full`) into `out`.
    pub fn read(&self, rects: &[Rect], full: bool, out: &mut Vec<u8>) -> ReadTiming {
        let t0 = Instant::now();
        let mut r = ReadTiming::default();
        let result = match self {
            Reader::Shared {
                gpu,
                mt,
                shadow,
                staging,
                size,
            } => {
                let guard = Lock::enter(mt);
                r.wait_us = us(t0);
                issue(&gpu.ctx, staging, shadow, rects, full);
                // SAFETY: plain call.
                unsafe { gpu.ctx.Flush() };
                drop(guard);
                map_and_copy(&gpu.ctx, staging, rects, full.then_some(*size), out)
            }
            Reader::Own {
                gpu,
                shadow,
                keyed,
                staging,
                size,
            } => {
                // SAFETY: plain call; released below.
                let _ = unsafe { keyed.AcquireSync(0, INFINITE) };
                r.wait_us = us(t0);
                issue(&gpu.ctx, staging, shadow, rects, full);
                // SAFETY: acquired above on this thread.
                let _ = unsafe { keyed.ReleaseSync(0) };
                map_and_copy(&gpu.ctx, staging, rects, full.then_some(*size), out)
            }
            Reader::Via { state } => return via(state, rects, full, t0),
        };
        r.total_us = us(t0);
        if let Ok((copy_us, blank)) = result {
            r.served = true;
            r.copy_us = copy_us;
            r.gpu_us = r.total_us - r.wait_us - copy_us;
            r.bytes = out.len();
            r.blank = blank;
        }
        r
    }
}

/// `None` mode: hands the read to the capture thread and waits up to 1.5 s
/// for a frame to serve it from.
fn via(state: &State, rects: &[Rect], full: bool, t0: Instant) -> ReadTiming {
    let limit = Duration::from_millis(1500);
    let mut s = state.slot.lock().unwrap();
    s.result = None;
    s.request = Some((rects.to_vec(), full));
    loop {
        if let Some(mut r) = s.result.take() {
            r.total_us = us(t0);
            r.wait_us = r.total_us - r.gpu_us - r.copy_us;
            return r;
        }
        let left = limit.saturating_sub(t0.elapsed());
        if (left.is_zero() && !s.busy) || state.stop.load(Ordering::Acquire) {
            s.request = None;
            return ReadTiming {
                total_us: us(t0),
                ..Default::default()
            };
        }
        let wait = if left.is_zero() {
            Duration::from_millis(50)
        } else {
            left
        };
        s = state.served.wait_timeout(s, wait).unwrap().0;
    }
}

/// Fills `moves` and `dirty` for the held frame.
fn read_metadata(
    dup: &IDXGIOutputDuplication,
    info: &DXGI_OUTDUPL_FRAME_INFO,
    moves: &mut Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: &mut Vec<RECT>,
) {
    moves.clear();
    dirty.clear();
    let total = info.TotalMetadataBufferSize as usize;
    if total == 0 {
        return;
    }
    let cap = total / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1;
    moves.resize(cap, DXGI_OUTDUPL_MOVE_RECT::default());
    let mut used = 0u32;
    // SAFETY: the buffer holds `cap` elements and we pass its size in bytes.
    let ok = unsafe {
        dup.GetFrameMoveRects(
            (cap * size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32,
            moves.as_mut_ptr(),
            &mut used,
        )
    };
    if ok.is_ok() {
        moves.truncate(used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>());
    } else {
        moves.clear();
    }
    let cap = total / size_of::<RECT>() + 1;
    dirty.resize(cap, RECT::default());
    let mut used = 0u32;
    // SAFETY: the buffer holds `cap` elements and we pass its size in bytes.
    let ok = unsafe {
        dup.GetFrameDirtyRects(
            (cap * size_of::<RECT>()) as u32,
            dirty.as_mut_ptr(),
            &mut used,
        )
    };
    if ok.is_ok() {
        dirty.truncate(used as usize / size_of::<RECT>());
    } else {
        dirty.clear();
    }
}
