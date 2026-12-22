// SPDX-License-Identifier: GPL-3.0-or-later
//! DXGI Desktop Duplication, Direct3D 11, the device locks and QPC, behind
//! small safe functions.

#![allow(
    unsafe_code,
    reason = "DXGI Desktop Duplication, Direct3D 11, Direct2D's lock and QPC"
)]

use windows::Win32::Foundation::{
    E_ACCESSDENIED, E_POINTER, HANDLE, HMODULE, LUID, RECT, WAIT_ABANDONED, WAIT_TIMEOUT,
};
use windows::Win32::Graphics::Direct2D::ID2D1Multithread;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_ERROR_WAS_STILL_DRAWING,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT, DXGI_OUTPUT_DESC, IDXGIAdapter1, IDXGIDevice,
    IDXGIFactory1, IDXGIKeyedMutex, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{Error, Interface, Result};

use hootkey_core::space::Image;
use hootkey_core::{Monitor, Point, Rect};

use crate::rects::Move;

#[cfg(test)]
pub mod fake;

/// Which monitor an output is: its device name, and where its top-left corner
/// is on the desktop. The corner alone isn't enough, as mirrored monitors
/// share one, and while displays change another monitor can be there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    name: String,
    corner: (i32, i32),
}

impl Spot {
    pub fn of(m: &Monitor) -> Self {
        Self {
            name: m.name.clone(),
            corner: (m.origin.x as i32, m.origin.y as i32),
        }
    }

    fn listed(desc: &DXGI_OUTPUT_DESC) -> Self {
        let name = desc.DeviceName.split(|&c| c == 0).next();
        Self {
            name: String::from_utf16_lossy(name.unwrap_or_default()),
            corner: (desc.DesktopCoordinates.left, desc.DesktopCoordinates.top),
        }
    }
}

/// An output attached to the desktop, as it was when listed. When the
/// adapters change, as with a new driver, it has to be listed again.
#[derive(Clone)]
pub struct Output {
    pub adapter_index: u32,
    pub adapter: IDXGIAdapter1,
    pub output: IDXGIOutput,
    pub spot: Spot,
    /// The adapter's, if it told: no other adapter has it at the same time.
    pub luid: Option<LUID>,
    /// What listed it.
    factory: IDXGIFactory1,
}

impl Output {
    /// Whether both are on the same adapter. False if one didn't tell.
    pub fn shares_adapter(&self, other: &Self) -> bool {
        self.luid.is_some() && self.luid == other.luid
    }

    /// Whether the adapters are still those it was listed with.
    pub fn is_current(&self) -> bool {
        // SAFETY: plain query on a live factory.
        unsafe { self.factory.IsCurrent() }.as_bool()
    }
}

/// The outputs attached to the desktop, on every adapter.
pub fn outputs() -> Result<Vec<Output>> {
    // SAFETY: plain creation call.
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }?;
    let mut found = Vec::new();
    let mut a = 0;
    // SAFETY: plain enumeration; it fails past the last adapter.
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(a) } {
        // SAFETY: plain query.
        let luid = unsafe { adapter.GetDesc1() }.ok().map(|d| d.AdapterLuid);
        let mut o = 0;
        // SAFETY: plain enumeration; it fails past the last output.
        while let Ok(output) = unsafe { adapter.EnumOutputs(o) } {
            // SAFETY: plain query.
            if let Ok(desc) = unsafe { output.GetDesc() }
                && desc.AttachedToDesktop.as_bool()
            {
                found.push(Output {
                    adapter_index: a,
                    adapter: adapter.clone(),
                    output,
                    spot: Spot::listed(&desc),
                    luid,
                    factory: factory.clone(),
                });
            }
            o += 1;
        }
        a += 1;
    }
    #[cfg(test)]
    found.extend(fake::listed());
    Ok(found)
}

/// A device and its immediate context.
#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    /// For tests: answers as a device does that was removed.
    #[cfg(test)]
    pub pretend_lost: bool,
}

impl Gpu {
    pub fn new(device: ID3D11Device, ctx: ID3D11DeviceContext) -> Self {
        Self {
            device,
            ctx,
            #[cfg(test)]
            pretend_lost: false,
        }
    }

    /// Why the device was lost, if it was.
    pub fn removed(&self) -> Option<Error> {
        #[cfg(test)]
        if self.pretend_lost {
            return Some(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED.into());
        }
        removed(&self.device)
    }
}

/// A device on that GPU.
pub fn device(adapter: &IDXGIAdapter1) -> Result<Gpu> {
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
        )
    }?;
    let device = device.ok_or_else(|| Error::from(E_POINTER))?;
    Ok(Gpu::new(device, ctx.ok_or_else(|| Error::from(E_POINTER))?))
}

/// The immediate context of a device made elsewhere.
pub fn context(device: &ID3D11Device) -> Result<ID3D11DeviceContext> {
    // SAFETY: plain query on a live device.
    unsafe { device.GetImmediateContext() }
}

/// The [`Output::luid`] of the adapter a device is on, if it tells.
pub fn luid(device: &ID3D11Device) -> Option<LUID> {
    let dxgi: IDXGIDevice = device.cast().ok()?;
    // SAFETY: plain query on a live device.
    let adapter = unsafe { dxgi.GetAdapter() }.ok()?;
    // SAFETY: plain query on a live adapter.
    let desc = unsafe { adapter.GetDesc() }.ok()?;
    Some(desc.AdapterLuid)
}

/// Why the device was lost, if it was.
pub fn removed(device: &ID3D11Device) -> Option<Error> {
    // SAFETY: plain query on a live device.
    unsafe { device.GetDeviceRemovedReason() }.err()
}

/// Turns on the device's own lock for every call on its immediate context,
/// and returns it to hold around a sequence of calls.
pub fn protect(ctx: &ID3D11DeviceContext) -> Result<ID3D11Multithread> {
    let mt: ID3D11Multithread = ctx.cast()?;
    // SAFETY: plain call on a live interface; it returns the old setting.
    let _ = unsafe { mt.SetMultithreadProtected(true) };
    Ok(mt)
}

/// Whether a Direct2D factory locks at all: only a multithreaded one does.
pub fn d2d_locks(lock: &ID2D1Multithread) -> bool {
    // SAFETY: plain query on a live interface.
    unsafe { lock.GetMultithreadProtected() }.as_bool()
}

/// The lock that keeps a device's immediate context to one thread at a time.
#[derive(Clone)]
pub enum DeviceLock {
    /// A device Direct2D draws on: Direct2D's factory lock, which its own
    /// calls take too (Direct2D's "Multithreaded apps").
    D2d(ID2D1Multithread),
    /// A device of our own, multithread-protected.
    D3d(ID3D11Multithread),
}

impl DeviceLock {
    pub fn enter(&self) -> LockGuard<'_> {
        match self {
            // SAFETY: paired with Leave in the guard's Drop, on this thread.
            Self::D2d(l) => unsafe { l.Enter() },
            // SAFETY: as above.
            Self::D3d(l) => unsafe { l.Enter() },
        }
        LockGuard(self)
    }
}

/// Holds a [`DeviceLock`] until dropped.
pub struct LockGuard<'a>(&'a DeviceLock);

impl Drop for LockGuard<'_> {
    fn drop(&mut self) {
        match self.0 {
            // SAFETY: entered in `enter`, on this thread.
            DeviceLock::D2d(l) => unsafe { l.Leave() },
            // SAFETY: as above.
            DeviceLock::D3d(l) => unsafe { l.Leave() },
        }
    }
}

/// A duplication of `output` on `device`.
pub fn duplicate(output: &IDXGIOutput, device: &ID3D11Device) -> Result<IDXGIOutputDuplication> {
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

/// How far the monitor was turned when `dup` opened, in degrees. Its images
/// are always those of the monitor at 0, with the desktop turned in them. One
/// that doesn't say counts as 0.
pub fn rotation(dup: &IDXGIOutputDuplication) -> u32 {
    // SAFETY: plain query on a live duplication.
    match unsafe { dup.GetDesc() }.Rotation {
        DXGI_MODE_ROTATION_ROTATE90 => 90,
        DXGI_MODE_ROTATION_ROTATE180 => 180,
        DXGI_MODE_ROTATION_ROTATE270 => 270,
        _ => 0,
    }
}

/// Errors after which opening a duplication is tried again later: another
/// desktop is showing (a lock, UAC), the session is away, or another
/// duplication of the output hasn't let go yet.
pub fn passes(e: &Error) -> bool {
    [
        E_ACCESSDENIED,
        DXGI_ERROR_ACCESS_LOST,
        DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
        DXGI_ERROR_SESSION_DISCONNECTED,
    ]
    .contains(&e.code())
}

fn texture_desc(size: (u32, u32)) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

fn create(device: &ID3D11Device, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D> {
    let mut texture = None;
    // SAFETY: the description and the out-pointer outlive the call.
    unsafe { device.CreateTexture2D(desc, None, Some(&mut texture)) }?;
    texture.ok_or_else(|| E_POINTER.into())
}

/// A texture another device can open by `handle`, with a keyed mutex.
pub struct SharedTexture {
    pub texture: ID3D11Texture2D,
    pub keyed: IDXGIKeyedMutex,
    /// The legacy shared handle, as a number so it can cross threads.
    pub handle: usize,
    pub size: (u32, u32),
}

pub fn shared_texture(device: &ID3D11Device, size: (u32, u32)) -> Result<SharedTexture> {
    let desc = D3D11_TEXTURE2D_DESC {
        // The combination Direct3D 11.1 guarantees can be shared.
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        MiscFlags: D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32,
        ..texture_desc(size)
    };
    let texture = create(device, &desc)?;
    let keyed: IDXGIKeyedMutex = texture.cast()?;
    let resource: IDXGIResource = texture.cast()?;
    // SAFETY: a texture made shareable just above.
    let handle = unsafe { resource.GetSharedHandle() }?;
    Ok(SharedTexture {
        texture,
        keyed,
        handle: handle.0 as usize,
        size,
    })
}

/// Opens a [`SharedTexture`] on another device of the same GPU.
pub fn open_shared(
    device: &ID3D11Device,
    handle: usize,
) -> Result<(ID3D11Texture2D, IDXGIKeyedMutex)> {
    let mut opened: Option<ID3D11Texture2D> = None;
    // SAFETY: a handle from a live texture's GetSharedHandle; OpenSharedResource
    // fails if it isn't one, or is on another GPU.
    unsafe { device.OpenSharedResource(HANDLE(handle as *mut _), &mut opened) }?;
    let texture = opened.ok_or_else(|| Error::from(E_POINTER))?;
    let keyed = texture.cast()?;
    Ok((texture, keyed))
}

/// A texture of `size` the CPU can read.
pub fn staging(device: &ID3D11Device, size: (u32, u32)) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..texture_desc(size)
    };
    create(device, &desc)
}

pub fn texture_size(texture: &ID3D11Texture2D) -> (u32, u32) {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: a valid out-pointer.
    unsafe { texture.GetDesc(&mut desc) };
    (desc.Width, desc.Height)
}

/// Takes a keyed mutex at `key`, waiting up to `ms`. False if the wait ran
/// out. The `windows` crate's wrapper reports a timeout as success, so the
/// HRESULT is read here.
pub fn acquire_sync(keyed: &IDXGIKeyedMutex, key: u64, ms: u32) -> Result<bool> {
    // SAFETY: the interface's own AcquireSync, through its vtable, on a live
    // interface; it takes plain values.
    let hr = unsafe { (Interface::vtable(keyed).AcquireSync)(Interface::as_raw(keyed), key, ms) };
    if hr.0 == WAIT_TIMEOUT.0 as i32 {
        return Ok(false);
    }
    // Abandoned: the other side's device went away while holding it. The
    // texture may hold half a copy, but it is ours now.
    if hr.0 == WAIT_ABANDONED.0 as i32 {
        return Ok(true);
    }
    hr.ok().map(|()| true)
}

pub fn release_sync(keyed: &IDXGIKeyedMutex, key: u64) {
    // SAFETY: plain call; only made after a successful `acquire_sync`.
    let _ = unsafe { keyed.ReleaseSync(key) };
}

fn as_box(r: &Rect<Image>) -> D3D11_BOX {
    D3D11_BOX {
        left: r.x as u32,
        top: r.y as u32,
        front: 0,
        right: r.x as u32 + r.w,
        bottom: r.y as u32 + r.h,
        back: 1,
    }
}

/// Queues a copy of all of `from` into `to`, which has its size and format.
pub fn copy_all(ctx: &ID3D11DeviceContext, to: &ID3D11Texture2D, from: &ID3D11Texture2D) {
    // SAFETY: textures of ctx's device, of one size and format (the callers
    // check the size).
    unsafe { ctx.CopyResource(to, from) };
}

/// Queues a copy of `area` of `from` to the same place in `to`. `area`
/// must lie inside both, which the callers clip to.
pub fn copy_area(
    ctx: &ID3D11DeviceContext,
    to: &ID3D11Texture2D,
    from: &ID3D11Texture2D,
    area: &Rect<Image>,
) {
    let (x, y) = (area.x as u32, area.y as u32);
    // SAFETY: textures of ctx's device, of one size and format; the box lies
    // inside them, so the copy does too.
    unsafe { ctx.CopySubresourceRegion(to, 0, x, y, 0, from, 0, Some(&as_box(area))) };
}

pub fn flush(ctx: &ID3D11DeviceContext) {
    // SAFETY: plain call.
    unsafe { ctx.Flush() };
}

/// A frame of the desktop, held until dropped.
pub struct Held<'a> {
    dup: &'a IDXGIOutputDuplication,
    pub info: DXGI_OUTDUPL_FRAME_INFO,
    resource: Option<IDXGIResource>,
}

/// The next frame, or `None` if none came within `ms`. After an error the
/// duplication has to be opened again.
pub fn acquire(dup: &IDXGIOutputDuplication, ms: u32) -> Result<Option<Held<'_>>> {
    let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
    let mut resource = None;
    // SAFETY: valid out-pointers. No frame is held: a `Held` borrows the
    // duplication and releases its frame when dropped.
    match unsafe { dup.AcquireNextFrame(ms, &mut info, &mut resource) } {
        Ok(()) => Ok(Some(Held {
            dup,
            info,
            resource,
        })),
        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(None),
        Err(e) => Err(e),
    }
}

impl Held<'_> {
    pub fn texture(&self) -> Option<ID3D11Texture2D> {
        self.resource.as_ref()?.cast().ok()
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.resource = None;
        // SAFETY: this frame is held.
        let _ = unsafe { self.dup.ReleaseFrame() };
    }
}

/// Buffers for a frame's move and dirty rects.
#[derive(Default)]
pub struct Metadata {
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: Vec<RECT>,
}

fn rect(r: &RECT) -> Rect<Image> {
    let w = u32::try_from(i64::from(r.right) - i64::from(r.left)).unwrap_or(0);
    let h = u32::try_from(i64::from(r.bottom) - i64::from(r.top)).unwrap_or(0);
    Rect::at(r.left, r.top, w, h)
}

impl Metadata {
    /// The held frame's move and dirty rects, as reported. False if they
    /// couldn't be read.
    pub fn read(
        &mut self,
        held: &Held<'_>,
        moves: &mut Vec<Move>,
        dirty: &mut Vec<Rect<Image>>,
    ) -> bool {
        moves.clear();
        dirty.clear();
        let total = held.info.TotalMetadataBufferSize as usize;
        if total == 0 {
            return true;
        }
        let cap = total / size_of::<DXGI_OUTDUPL_MOVE_RECT>() + 1;
        self.moves.resize(cap, DXGI_OUTDUPL_MOVE_RECT::default());
        let (bytes, mut used) = ((cap * size_of::<DXGI_OUTDUPL_MOVE_RECT>()) as u32, 0u32);
        // SAFETY: the buffer holds `cap` elements, and its size in bytes is passed.
        let ok = unsafe {
            held.dup
                .GetFrameMoveRects(bytes, self.moves.as_mut_ptr(), &mut used)
        };
        if ok.is_err() {
            return false;
        }
        let n = (used as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>()).min(cap);
        moves.extend(self.moves[..n].iter().map(|m| Move {
            from: Point::at(m.SourcePoint.x, m.SourcePoint.y),
            to: rect(&m.DestinationRect),
        }));

        let cap = total / size_of::<RECT>() + 1;
        self.dirty.resize(cap, RECT::default());
        let (bytes, mut used) = ((cap * size_of::<RECT>()) as u32, 0u32);
        // SAFETY: as above.
        let ok = unsafe {
            held.dup
                .GetFrameDirtyRects(bytes, self.dirty.as_mut_ptr(), &mut used)
        };
        if ok.is_err() {
            return false;
        }
        let n = (used as usize / size_of::<RECT>()).min(cap);
        dirty.extend(self.dirty[..n].iter().map(rect));
        true
    }
}

/// A staging texture mapped for reading, unmapped when dropped.
pub struct Mapped<'a> {
    ctx: &'a ID3D11DeviceContext,
    staging: &'a ID3D11Texture2D,
    lock: &'a DeviceLock,
    data: *const u8,
    pitch: usize,
    size: (u32, u32),
}

/// Maps `staging` if the GPU is done with it, `None` if it isn't yet. Takes
/// `lock` only for the call, so the device's other users can go on while
/// the copy finishes.
pub fn try_map<'a>(
    ctx: &'a ID3D11DeviceContext,
    staging: &'a ID3D11Texture2D,
    lock: &'a DeviceLock,
) -> Result<Option<Mapped<'a>>> {
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    let mapped = {
        let _held = lock.enter();
        // SAFETY: a staging texture of ctx's device that the CPU may read,
        // and a valid out-pointer.
        unsafe {
            ctx.Map(
                staging,
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut m),
            )
        }
    };
    match mapped {
        Ok(()) => Ok(Some(Mapped {
            ctx,
            staging,
            lock,
            data: m.pData.cast_const().cast(),
            pitch: m.RowPitch as usize,
            size: texture_size(staging),
        })),
        Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(None),
        Err(e) => Err(e),
    }
}

impl Mapped<'_> {
    /// Copies `area`'s rows into `out`, packed. False, copying nothing, if
    /// the area isn't inside the texture or `out` has the wrong size.
    pub fn copy_rows(&self, area: &Rect<Image>, out: &mut [u8]) -> bool {
        let row = area.w as usize * 4;
        let inside = area.x >= 0
            && area.y >= 0
            && u64::from(area.x as u32) + u64::from(area.w) <= u64::from(self.size.0)
            && u64::from(area.y as u32) + u64::from(area.h) <= u64::from(self.size.1);
        if !inside || out.len() != row * area.h as usize || self.data.is_null() {
            return false;
        }
        for (i, dst) in out.chunks_exact_mut(row.max(1)).enumerate() {
            let offset = (area.y as usize + i) * self.pitch + area.x as usize * 4;
            // SAFETY: mapped until this is dropped; the texture is `size`, with
            // rows `pitch` bytes apart, and the area lies inside it (checked
            // above), so these `row` bytes do too.
            let src = unsafe { std::slice::from_raw_parts(self.data.add(offset), row) };
            dst.copy_from_slice(src);
        }
        true
    }
}

impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        let _held = self.lock.enter();
        // SAFETY: mapped in `try_map`.
        unsafe { self.ctx.Unmap(self.staging, 0) };
    }
}

/// The performance counter, and its counts per second.
pub fn counter() -> (i64, i64) {
    let (mut count, mut per_second) = (0i64, 0i64);
    // SAFETY: a valid out-pointer.
    let _ = unsafe { QueryPerformanceFrequency(&mut per_second) };
    // SAFETY: a valid out-pointer.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    (count, per_second)
}

/// For tests: Windows' software renderer, which every computer has.
#[cfg(test)]
pub fn software() -> IDXGIAdapter1 {
    use windows::Win32::Graphics::Dxgi::IDXGIFactory4;

    // SAFETY: plain creation call.
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.unwrap();
    // SAFETY: plain query on a live factory.
    unsafe { factory.EnumWarpAdapter() }.unwrap()
}

/// For tests: a device as the overlay's is, with the lock of a Direct2D
/// factory that draws on it.
#[cfg(test)]
pub fn drawn_device(adapter: &IDXGIAdapter1) -> (ID3D11Device, ID2D1Multithread) {
    use windows::Win32::Graphics::Direct2D::{
        D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1CreateFactory, ID2D1Factory1,
    };

    let gpu = device(adapter).unwrap();
    protect(&gpu.ctx).unwrap();
    // SAFETY: plain creation call.
    let factory: ID2D1Factory1 =
        unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None) }.unwrap();
    (gpu.device, factory.cast().unwrap())
}

/// For tests: puts `byte` everywhere in a shadow, as a captured frame would.
#[cfg(test)]
pub fn fill(ctx: &ID3D11DeviceContext, shadow: &SharedTexture, byte: u8) {
    let (w, h) = shadow.size;
    let pixels = vec![byte; (w * h * 4) as usize];
    assert!(acquire_sync(&shadow.keyed, 0, 500).unwrap());
    // SAFETY: a texture of ctx's device, held through its keyed mutex, and
    // pixels for all of it with rows of `w * 4` bytes.
    unsafe { ctx.UpdateSubresource(&shadow.texture, 0, None, pixels.as_ptr().cast(), w * 4, 0) };
    release_sync(&shadow.keyed, 0);
    flush(ctx);
}
