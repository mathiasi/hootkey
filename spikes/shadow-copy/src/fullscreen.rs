// SPDX-License-Identifier: GPL-3.0-or-later
//! A full-screen app of our own: a borderless topmost window that covers one
//! monitor and presents a flip-model frame at every vsync, a plain grey that
//! changes slowly, so the screen changes every frame without flashing.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_PRESENT, DXGI_SCALING_NONE,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIFactory2,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SetForegroundWindow, TranslateMessage, WNDCLASSW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::gpu::{self, OutputInfo};

pub struct FullScreen {
    stop: Arc<AtomicBool>,
    pub presents: Arc<AtomicU64>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl FullScreen {
    /// Covers `info`'s monitor and returns once the first frame is presented.
    pub fn start(info: &OutputInfo) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let presents = Arc::new(AtomicU64::new(0));
        let info = info.clone();
        let (s, p) = (Arc::clone(&stop), Arc::clone(&presents));
        let thread = thread::Builder::new()
            .name("full-screen app".into())
            .spawn(move || run(&info, &s, &p))
            .map_err(|e| format!("full-screen thread: {e}"))?;
        let fs = Self {
            stop,
            presents,
            thread: Some(thread),
        };
        let until = Instant::now() + Duration::from_secs(5);
        while fs.presents.load(Ordering::Acquire) == 0 {
            if Instant::now() > until || fs.thread.as_ref().is_some_and(JoinHandle::is_finished) {
                return Err(fs.finish().err().unwrap_or("no frame presented".into()));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(fs)
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Release);
        self.thread
            .take()
            .map_or(Ok(()), |t| t.join().unwrap_or(Err("panicked".into())))
    }
}

impl Drop for FullScreen {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: forwarding our own window's messages unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run(info: &OutputInfo, stop: &AtomicBool, presents: &AtomicU64) -> Result<(), String> {
    fn e(what: &'static str) -> impl Fn(windows::core::Error) -> String {
        move |err| format!("{what}: {err}")
    }
    // SAFETY: window creation and a swap chain on this thread; the window is
    // destroyed on this thread before it returns.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).map_err(e("module"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: w!("HootkeySpikeGFullScreen"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("HootkeySpikeGFullScreen"),
            w!("hootkey-spike-g-fullscreen"),
            WS_POPUP | WS_VISIBLE,
            info.x,
            info.y,
            info.w as i32,
            info.h as i32,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(e("window"))?;
        let _ = SetForegroundWindow(hwnd);
        let result = (|| -> Result<(), String> {
            let g = gpu::create_device(&gpu::adapter(info.adapter).map_err(e("adapter"))?)
                .map_err(e("device"))?;
            let factory: IDXGIFactory2 =
                CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(e("factory"))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: info.w,
                Height: info.h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let chain = factory
                .CreateSwapChainForHwnd(&g.device, hwnd, &desc, None, None)
                .map_err(e("swap chain"))?;
            let buffer: ID3D11Texture2D = chain.GetBuffer(0).map_err(e("buffer"))?;
            let mut target: Option<ID3D11RenderTargetView> = None;
            g.device
                .CreateRenderTargetView(&buffer, None, Some(&mut target))
                .map_err(e("target"))?;
            let target = target.ok_or("no target")?;
            let t0 = Instant::now();
            let mut msg = MSG::default();
            while !stop.load(Ordering::Acquire) {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let v = 0.35 + 0.1 * (t0.elapsed().as_secs_f32() * std::f32::consts::PI).sin();
                g.ctx.ClearRenderTargetView(&target, &[v, v, v, 1.0]);
                chain
                    .Present(1, DXGI_PRESENT(0))
                    .ok()
                    .map_err(e("present"))?;
                presents.fetch_add(1, Ordering::AcqRel);
            }
            Ok(())
        })();
        let _ = DestroyWindow(hwnd);
        result
    }
}
