// SPDX-License-Identifier: GPL-3.0-or-later
//! For tests: a monitor that can be turned, and its duplications, so that a
//! whole stream runs on the software adapter and no screen is read.
//!
//! It does what the documentation says of a real one: the image comes
//! unrotated, a duplication says how the monitor is rotated, and turning the
//! monitor ends it. Where that is silent, it does the worst: an output goes on
//! saying the rotation it was listed with, so one from before a turn is wrong.
//! Unlike a real one, it has a new image at every wait, and never says which
//! part of it changed.

#![allow(
    unsafe_code,
    reason = "COM interfaces of our own, which write through their callers' pointers"
)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use windows::Win32::Foundation::{E_ACCESSDENIED, E_NOTIMPL, RECT};
use windows::Win32::Graphics::Direct3D11::{D3D11_SUBRESOURCE_DATA, ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_GAMMA_CONTROL, DXGI_GAMMA_CONTROL_CAPABILITIES, DXGI_MODE_DESC,
    DXGI_MODE_ROTATION,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ENUM_MODES, DXGI_ERROR_ACCESS_LOST, DXGI_FRAME_STATISTICS,
    DXGI_MAPPED_RECT, DXGI_MODE_DESC1, DXGI_OUTDUPL_DESC, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTPUT_DESC, IDXGIAdapter1,
    IDXGIObject_Impl, IDXGIOutput_Impl, IDXGIOutput1, IDXGIOutput1_Impl, IDXGIOutputDuplication,
    IDXGIOutputDuplication_Impl, IDXGIResource, IDXGISurface,
};
use windows_core::{BOOL, GUID, IUnknown, Interface, OutRef, Ref, Result, implement};

use super::{Output, Spot, counter, software, texture_desc};

/// The size of its images, however it is turned.
pub const IMAGE: (u32, u32) = (8, 6);
/// Every byte of them.
pub const BYTE: u8 = 77;

thread_local! {
    /// The monitors of the test on this thread, for [`listed`].
    static MONITORS: RefCell<Vec<Weak<Mutex<State>>>> = const { RefCell::new(Vec::new()) };
}

/// The outputs of this thread's monitors, as they are turned now.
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
    rotation: DXGI_MODE_ROTATION,
    /// How often it was turned: duplications from before the last are lost.
    turns: u32,
    /// The frames it gave.
    frames: u32,
    /// How often it still refuses to be duplicated, and what it is turned to
    /// at the last time.
    refusals: u32,
    then: DXGI_MODE_ROTATION,
}

impl Turning {
    /// On this thread only, lookups find it at `spot`.
    pub fn new(spot: Spot, rotation: DXGI_MODE_ROTATION) -> Self {
        let state = Arc::new(Mutex::new(State {
            spot,
            adapter: software(),
            rotation,
            turns: 0,
            frames: 0,
            refusals: 0,
            then: rotation,
        }));
        MONITORS.with_borrow_mut(|m| m.push(Arc::downgrade(&state)));
        Self(state)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn turn(&self, rotation: DXGI_MODE_ROTATION) {
        let mut s = self.state();
        s.rotation = rotation;
        s.turns += 1;
    }

    /// Ends its duplications, refuses the next `n` as during a change of the
    /// displays, and is turned only as it refuses the last.
    pub fn turn_after_refusals(&self, n: u32, rotation: DXGI_MODE_ROTATION) {
        let mut s = self.state();
        s.turns += 1;
        (s.refusals, s.then) = (n, rotation);
    }

    /// How many frames it gave, over all its duplications.
    pub fn frames(&self) -> u32 {
        self.state().frames
    }

    /// Its output on the software adapter, as it is turned now.
    pub fn listed(&self) -> Output {
        let s = self.state();
        let output: IDXGIOutput1 = FakeOutput {
            of: self.clone(),
            rotation: s.rotation,
        }
        .into();
        Output {
            adapter_index: 0,
            adapter: s.adapter.clone(),
            output: output.into(),
            spot: s.spot.clone(),
            // SAFETY: plain query on a live adapter.
            luid: Some(unsafe { s.adapter.GetDesc1() }.unwrap().AdapterLuid),
            // SAFETY: plain creation call.
            factory: unsafe { CreateDXGIFactory1() }.unwrap(),
        }
    }
}

/// What the stream never calls.
fn unused<T>() -> Result<T> {
    Err(E_NOTIMPL.into())
}

#[implement(IDXGIOutput1)]
struct FakeOutput {
    of: Turning,
    /// How the monitor was turned when this was listed.
    rotation: DXGI_MODE_ROTATION,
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
        let mut s = self.of.state();
        if s.refusals > 0 {
            s.refusals -= 1;
            if s.refusals == 0 {
                s.rotation = s.then;
            }
            return Err(E_ACCESSDENIED.into());
        }
        Ok(FakeDuplication {
            of: self.of.clone(),
            rotation: self.rotation,
            turns: s.turns,
            image: image(&device.ok()?.cast()?)?,
        }
        .into())
    }
}

fn image(device: &ID3D11Device) -> Result<ID3D11Texture2D> {
    let (w, h) = IMAGE;
    let pixels = vec![BYTE; (w * h * 4) as usize];
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: the description, the pixels for all of the texture with rows of
    // `w * 4` bytes, and the out-pointer outlive the call.
    unsafe { device.CreateTexture2D(&texture_desc(IMAGE), Some(&data), Some(&mut texture)) }?;
    Ok(texture.unwrap())
}

#[implement(IDXGIOutputDuplication)]
struct FakeDuplication {
    of: Turning,
    /// Its output's.
    rotation: DXGI_MODE_ROTATION,
    /// How often the monitor had been turned when this was opened.
    turns: u32,
    image: ID3D11Texture2D,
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
            Rotation: self.rotation,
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
        s.frames += 1;
        let now = DXGI_OUTDUPL_FRAME_INFO {
            LastPresentTime: counter().0,
            AccumulatedFrames: 1,
            ..Default::default()
        };
        // SAFETY: the caller's out-pointer.
        unsafe { info.write(now) };
        resource.write(Some(self.image.cast()?))
    }

    fn GetFrameDirtyRects(&self, _: u32, _: *mut RECT, _: *mut u32) -> Result<()> {
        unused()
    }
    fn GetFrameMoveRects(&self, _: u32, _: *mut DXGI_OUTDUPL_MOVE_RECT, _: *mut u32) -> Result<()> {
        unused()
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
