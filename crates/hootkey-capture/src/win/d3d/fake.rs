// SPDX-License-Identifier: GPL-3.0-or-later
//! For tests: a monitor that can be turned, and its duplications, so that a
//! whole stream runs on the software adapter and no screen is read.
//!
//! It does what a real one did on Windows 11 when it was turned by 180° and by
//! 90°, and back: each turn ended its duplication, the next one said how the
//! monitor was rotated by then, though its output was listed before, and the
//! image came unrotated. The dirty rects are in that image too, as they were
//! there, and so are the moves, which no real one sent: Microsoft's sample
//! takes them so. As in Spike G, a duplication's first frame
//! has no image, only black. Its second is stamped with when it opened, the
//! earliest that can be. Unlike a real one, it then has a new image at every
//! wait, and says that it changed only where a test told it to.

#![allow(
    unsafe_code,
    reason = "COM interfaces of our own, which write through their callers' pointers"
)]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use hootkey_core::space::Image;
use hootkey_core::{Point, Rect};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_NOTIMPL, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{D3D11_SUBRESOURCE_DATA, ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_GAMMA_CONTROL, DXGI_GAMMA_CONTROL_CAPABILITIES, DXGI_MODE_DESC,
    DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_ROTATE90,
    DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ENUM_MODES, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_MORE_DATA,
    DXGI_FRAME_STATISTICS, DXGI_MAPPED_RECT, DXGI_MODE_DESC1, DXGI_OUTDUPL_DESC,
    DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT, DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    DXGI_OUTPUT_DESC, IDXGIAdapter1, IDXGIObject_Impl, IDXGIOutput_Impl, IDXGIOutput1,
    IDXGIOutput1_Impl, IDXGIOutputDuplication, IDXGIOutputDuplication_Impl, IDXGIResource,
    IDXGISurface,
};
use windows_core::{BOOL, GUID, IUnknown, Interface, OutRef, Ref, Result, implement};

use super::{Output, Spot, counter, software, texture_desc};
use crate::turn::Rotation;
use crate::turn::tests::found_at;

/// What the monitor shows at (x, y) after its `version - 1`th change: no two
/// pixels are alike, nor the same one after a change.
pub fn pixel(x: u32, y: u32, version: u8) -> [u8; 4] {
    (x | y << 12 | u32::from(version) << 24).to_le_bytes()
}

thread_local! {
    /// The monitors of the test on this thread, for [`listed`].
    static MONITORS: RefCell<Vec<Weak<Mutex<State>>>> = const { RefCell::new(Vec::new()) };
}

/// The outputs of this thread's monitors.
pub fn listed() -> Vec<Output> {
    let there: Vec<_> = MONITORS.with_borrow(|m| m.iter().filter_map(Weak::upgrade).collect());
    there.into_iter().map(|m| Turning(m).listed()).collect()
}

/// The monitor, shared between a test and the stream that captures it.
#[derive(Clone)]
pub struct Turning(Arc<Mutex<State>>);

struct State {
    spot: Spot,
    /// Kept, so that every listing has the same one.
    adapter: IDXGIAdapter1,
    /// The size of its images, however it is turned.
    size: (u32, u32),
    rotation: Rotation,
    /// How often it was turned: duplications from before the last are lost.
    turns: u32,
    /// Another desktop is showing, so none can be opened.
    locked: bool,
    version: u8,
    /// What its next frame says changed.
    news: Rects,
    /// The images it gave.
    frames: u32,
}

/// In its image, as a frame has them.
#[derive(Clone, Default)]
struct Rects {
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: Vec<RECT>,
}

impl State {
    /// Where in its image `r` of the monitor is, by where its pixels are.
    fn in_image(&self, r: &Rect<Image>) -> RECT {
        let monitor = self.rotation.size(self.size);
        let (left, top) = (r.x as u32, r.y as u32);
        let corner = |x, y| found_at(self.rotation, (x, y), monitor);
        let (a, b) = (corner(left, top), corner(left + r.w - 1, top + r.h - 1));
        RECT {
            left: a.0.min(b.0) as i32,
            top: a.1.min(b.1) as i32,
            right: a.0.max(b.0) as i32 + 1,
            bottom: a.1.max(b.1) as i32 + 1,
        }
    }

    fn image(&self, device: &ID3D11Device) -> Result<ID3D11Texture2D> {
        let (w, monitor) = (self.size.0, self.rotation.size(self.size));
        let mut pixels = vec![[0; 4]; (w * self.size.1) as usize];
        for (x, y) in (0..monitor.1).flat_map(|y| (0..monitor.0).map(move |x| (x, y))) {
            let at = found_at(self.rotation, (x, y), monitor);
            pixels[(at.1 * w + at.0) as usize] = pixel(x, y, self.version);
        }
        self.texture(device, &pixels)
    }

    fn texture(&self, device: &ID3D11Device, pixels: &[[u8; 4]]) -> Result<ID3D11Texture2D> {
        let w = self.size.0;
        assert_eq!(pixels.len(), (w * self.size.1) as usize);
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        let desc = texture_desc(self.size);
        // SAFETY: the description, the pixels for all of the texture with rows
        // of `w * 4` bytes, and the out-pointer outlive the call.
        unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }?;
        Ok(texture.unwrap())
    }
}

impl Turning {
    /// On this thread only, lookups find it at `spot`. Its images are of
    /// `size`, however it is turned.
    pub fn new(spot: Spot, size: (u32, u32), rotation: Rotation) -> Self {
        let state = Arc::new(Mutex::new(State {
            spot,
            adapter: software(),
            size,
            rotation,
            turns: 0,
            locked: false,
            version: 1,
            news: Rects::default(),
            frames: 0,
        }));
        MONITORS.with_borrow_mut(|m| m.push(Arc::downgrade(&state)));
        Self(state)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn turn(&self, rotation: Rotation) {
        let mut s = self.state();
        s.rotation = rotation;
        s.turns += 1;
    }

    pub fn lock(&self, locked: bool) {
        self.state().locked = locked;
    }

    /// Changes every pixel, and has the next frame say that only `dirty` did,
    /// and what `moves` moved, from a point to a rect. All of them are on the
    /// monitor as it is turned now.
    pub fn change(&self, moves: &[(Point<Image>, Rect<Image>)], dirty: &[Rect<Image>]) {
        let mut s = self.state();
        s.version += 1;
        let moved = |(from, to): &(Point<Image>, Rect<Image>)| {
            let source = s.in_image(&Rect::at(from.x, from.y, to.w, to.h));
            DXGI_OUTDUPL_MOVE_RECT {
                SourcePoint: POINT {
                    x: source.left,
                    y: source.top,
                },
                DestinationRect: s.in_image(to),
            }
        };
        s.news = Rects {
            moves: moves.iter().map(moved).collect(),
            dirty: dirty.iter().map(|r| s.in_image(r)).collect(),
        };
    }

    /// How many images it gave, over all its duplications.
    pub fn frames(&self) -> u32 {
        self.state().frames
    }

    /// Its output on the software adapter.
    pub fn listed(&self) -> Output {
        let s = self.state();
        let output: IDXGIOutput1 = FakeOutput { of: self.clone() }.into();
        Output {
            adapter_index: 0,
            adapter: s.adapter.clone(),
            output: output.into(),
            spot: s.spot.clone(),
            rotation: s.rotation,
            // SAFETY: plain query on a live adapter.
            luid: Some(unsafe { s.adapter.GetDesc1() }.unwrap().AdapterLuid),
            // SAFETY: plain creation call.
            factory: unsafe { CreateDXGIFactory1() }.unwrap(),
        }
    }
}

fn windows_name(rotation: Rotation) -> DXGI_MODE_ROTATION {
    match rotation {
        Rotation::By0 => DXGI_MODE_ROTATION_IDENTITY,
        Rotation::By90 => DXGI_MODE_ROTATION_ROTATE90,
        Rotation::By180 => DXGI_MODE_ROTATION_ROTATE180,
        Rotation::By270 => DXGI_MODE_ROTATION_ROTATE270,
    }
}

/// What the stream never calls.
fn unused<T>() -> Result<T> {
    Err(E_NOTIMPL.into())
}

#[implement(IDXGIOutput1)]
struct FakeOutput {
    of: Turning,
}

impl IDXGIObject_Impl for FakeOutput_Impl {
    fn SetPrivateData(&self, _: *const GUID, _: u32, _: *const c_void) -> Result<()> {
        unused()
    }
    fn SetPrivateDataInterface(&self, _: *const GUID, _: Ref<IUnknown>) -> Result<()> {
        unused()
    }
    fn GetPrivateData(&self, _: *const GUID, _: *mut u32, _: *mut c_void) -> Result<()> {
        unused()
    }
    fn GetParent(&self, _: *const GUID, _: *mut *mut c_void) -> Result<()> {
        unused()
    }
}

impl IDXGIOutput_Impl for FakeOutput_Impl {
    fn GetDesc(&self) -> Result<DXGI_OUTPUT_DESC> {
        unused()
    }
    fn GetDisplayModeList(
        &self,
        _: DXGI_FORMAT,
        _: DXGI_ENUM_MODES,
        _: *mut u32,
        _: *mut DXGI_MODE_DESC,
    ) -> Result<()> {
        unused()
    }
    fn FindClosestMatchingMode(
        &self,
        _: *const DXGI_MODE_DESC,
        _: *mut DXGI_MODE_DESC,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        unused()
    }
    fn WaitForVBlank(&self) -> Result<()> {
        unused()
    }
    fn TakeOwnership(&self, _: Ref<IUnknown>, _: BOOL) -> Result<()> {
        unused()
    }
    fn ReleaseOwnership(&self) {}
    fn GetGammaControlCapabilities(&self, _: *mut DXGI_GAMMA_CONTROL_CAPABILITIES) -> Result<()> {
        unused()
    }
    fn SetGammaControl(&self, _: *const DXGI_GAMMA_CONTROL) -> Result<()> {
        unused()
    }
    fn GetGammaControl(&self, _: *mut DXGI_GAMMA_CONTROL) -> Result<()> {
        unused()
    }
    fn SetDisplaySurface(&self, _: Ref<IDXGISurface>) -> Result<()> {
        unused()
    }
    fn GetDisplaySurfaceData(&self, _: Ref<IDXGISurface>) -> Result<()> {
        unused()
    }
    fn GetFrameStatistics(&self, _: *mut DXGI_FRAME_STATISTICS) -> Result<()> {
        unused()
    }
}

impl IDXGIOutput1_Impl for FakeOutput_Impl {
    fn GetDisplayModeList1(
        &self,
        _: DXGI_FORMAT,
        _: DXGI_ENUM_MODES,
        _: *mut u32,
        _: *mut DXGI_MODE_DESC1,
    ) -> Result<()> {
        unused()
    }
    fn FindClosestMatchingMode1(
        &self,
        _: *const DXGI_MODE_DESC1,
        _: *mut DXGI_MODE_DESC1,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        unused()
    }
    fn GetDisplaySurfaceData1(&self, _: Ref<IDXGIResource>) -> Result<()> {
        unused()
    }
    fn DuplicateOutput(&self, device: Ref<IUnknown>) -> Result<IDXGIOutputDuplication> {
        let s = self.of.state();
        if s.locked {
            return Err(E_ACCESSDENIED.into());
        }
        Ok(FakeDuplication {
            of: self.of.clone(),
            rotation: s.rotation,
            turns: s.turns,
            device: device.ok()?.cast()?,
            opened: counter().0,
            given: Cell::new(0),
            held: RefCell::default(),
        }
        .into())
    }
}

#[implement(IDXGIOutputDuplication)]
struct FakeDuplication {
    of: Turning,
    /// How the monitor was turned when this was opened, and how often it had
    /// been.
    rotation: Rotation,
    turns: u32,
    device: ID3D11Device,
    opened: i64,
    /// How many frames it gave, with or without an image.
    given: Cell<u32>,
    /// What its newest frame says changed.
    held: RefCell<Rects>,
}

/// Copies `rects` to a caller's buffer of `bytes`, and says how many it used.
fn give<T: Copy>(rects: &[T], bytes: u32, to: *mut T, used: *mut u32) -> Result<()> {
    let size = size_of_val(rects) as u32;
    if size > bytes {
        return Err(DXGI_ERROR_MORE_DATA.into());
    }
    // SAFETY: the caller's buffer of `bytes`, which has room for them, and its
    // out-pointer.
    unsafe {
        to.copy_from_nonoverlapping(rects.as_ptr(), rects.len());
        used.write(size);
    }
    Ok(())
}

impl IDXGIObject_Impl for FakeDuplication_Impl {
    fn SetPrivateData(&self, _: *const GUID, _: u32, _: *const c_void) -> Result<()> {
        unused()
    }
    fn SetPrivateDataInterface(&self, _: *const GUID, _: Ref<IUnknown>) -> Result<()> {
        unused()
    }
    fn GetPrivateData(&self, _: *const GUID, _: *mut u32, _: *mut c_void) -> Result<()> {
        unused()
    }
    fn GetParent(&self, _: *const GUID, _: *mut *mut c_void) -> Result<()> {
        unused()
    }
}

impl IDXGIOutputDuplication_Impl for FakeDuplication_Impl {
    fn GetDesc(&self, desc: *mut DXGI_OUTDUPL_DESC) {
        let now = DXGI_OUTDUPL_DESC {
            Rotation: windows_name(self.rotation),
            ..Default::default()
        };
        // SAFETY: the caller's out-pointer.
        unsafe { desc.write(now) };
    }

    fn AcquireNextFrame(
        &self,
        _ms: u32,
        info: *mut DXGI_OUTDUPL_FRAME_INFO,
        resource: OutRef<IDXGIResource>,
    ) -> Result<()> {
        let mut s = self.of.state();
        if s.turns != self.turns {
            return Err(DXGI_ERROR_ACCESS_LOST.into());
        }
        let given = self.given.replace(self.given.get() + 1);
        if given == 0 {
            // SAFETY: the caller's out-pointer.
            unsafe { info.write(DXGI_OUTDUPL_FRAME_INFO::default()) };
            let black = vec![[0; 4]; (s.size.0 * s.size.1) as usize];
            return resource.write(Some(s.texture(&self.device, &black)?.cast()?));
        }
        s.frames += 1;
        let news = std::mem::take(&mut s.news);
        let size = size_of_val(&news.moves[..]) + size_of_val(&news.dirty[..]);
        let now = DXGI_OUTDUPL_FRAME_INFO {
            LastPresentTime: if given == 1 { self.opened } else { counter().0 },
            AccumulatedFrames: 1,
            TotalMetadataBufferSize: size as u32,
            ..Default::default()
        };
        self.held.replace(news);
        // SAFETY: the caller's out-pointer.
        unsafe { info.write(now) };
        resource.write(Some(s.image(&self.device)?.cast()?))
    }

    fn GetFrameDirtyRects(&self, bytes: u32, to: *mut RECT, used: *mut u32) -> Result<()> {
        give(&self.held.borrow().dirty, bytes, to, used)
    }
    fn GetFrameMoveRects(
        &self,
        bytes: u32,
        to: *mut DXGI_OUTDUPL_MOVE_RECT,
        used: *mut u32,
    ) -> Result<()> {
        give(&self.held.borrow().moves, bytes, to, used)
    }
    fn GetFramePointerShape(
        &self,
        _: u32,
        _: *mut c_void,
        _: *mut u32,
        _: *mut DXGI_OUTDUPL_POINTER_SHAPE_INFO,
    ) -> Result<()> {
        unused()
    }
    fn MapDesktopSurface(&self) -> Result<DXGI_MAPPED_RECT> {
        unused()
    }
    fn UnMapDesktopSurface(&self) -> Result<()> {
        unused()
    }
    fn ReleaseFrame(&self) -> Result<()> {
        Ok(())
    }
}
