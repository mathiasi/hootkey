// SPDX-License-Identifier: GPL-3.0-or-later
//! Spike D: can `windows-canvas`, `windows-composition` and `windows-window`
//! (0.100.0) do what the overlay needs?
//!
//!   overlay-canvas
//!
//! It puts nothing on screen and sends no input. The GPU, present and text
//! checks draw off screen. The window check runs on a desktop of its own
//! that is never switched to, so it can't take the focus from anything.
//!
//! `unsafe` is only used to look at what the crates did, through the
//! `windows` crate.

#[cfg(not(windows))]
fn main() {
    eprintln!("this spike needs Windows");
}

#[cfg(windows)]
fn main() {
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    // SAFETY: plain call before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    for (name, check) in [
        ("gpu", checks::gpu as fn() -> Result<(), String>),
        ("present", checks::present),
        ("text", checks::text),
        ("composition", checks::composition),
        ("window", checks::window),
    ] {
        println!("== {name}");
        if let Err(e) = check() {
            println!("failed: {e}");
        }
    }
}

#[cfg(windows)]
mod checks {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    use windows::Win32::Foundation::{HWND, LUID, RECT};
    use windows::Win32::Graphics::Direct3D11::ID3D11Device;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_PRESENT, IDXGIDevice, IDXGIFactory1, IDXGISwapChain1,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetClassNameW, GetLayeredWindowAttributes, GetPropW, GetWindowLongPtrW,
        GetWindowRect, IsWindowVisible, LAYERED_WINDOW_ATTRIBUTES_FLAGS, WM_ACTIVATE, WM_SETFOCUS,
        WM_SHOWWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::{Interface, w};
    use windows_canvas::{
        CanvasCompositionExt, ColorF, GpuDevice, Rect, RoundedRect, TextFormat, TextLayout, Vector2,
    };
    use windows_composition::{Compositor, DispatcherQueueController};
    use windows_core_100::Interface as _;

    fn s<E: std::fmt::Display>(e: E) -> String {
        e.to_string()
    }

    /// The same COM object, as an interface of the `windows` crate. The two
    /// crates' types don't convert into each other.
    fn as_windows<T: Interface>(raw: *mut std::ffi::c_void) -> Result<T, String> {
        // SAFETY: a live COM pointer, borrowed for the query.
        let unknown = unsafe { windows::core::IUnknown::from_raw_borrowed(&raw) }
            .ok_or("a null interface")?;
        unknown.cast().map_err(s)
    }

    /// Which GPU `GpuDevice` uses, next to the GPU that drives each monitor.
    pub fn gpu() -> Result<(), String> {
        let device = GpuDevice::new().map_err(s)?;
        let d3d: ID3D11Device = as_windows(device.d3d_device().as_raw())?;
        // SAFETY: plain queries on live interfaces.
        let used = unsafe {
            let adapter = d3d.cast::<IDXGIDevice>().map_err(s)?.GetAdapter();
            adapter.and_then(|a| a.GetDesc()).map_err(s)?
        };
        let luid = |l: LUID| (l.HighPart, l.LowPart);
        println!("GpuDevice::new() uses vendor {:04x}", used.VendorId);
        // SAFETY: DXGI enumeration; the loops end at the first error.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().map_err(s)?;
            let mut a = 0;
            while let Ok(adapter) = factory.EnumAdapters1(a) {
                let desc = adapter.GetDesc1().map_err(s)?;
                let mut o = 0;
                while let Ok(output) = adapter.EnumOutputs(o) {
                    let r = output.GetDesc().map_err(s)?.DesktopCoordinates;
                    let same = luid(desc.AdapterLuid) == luid(used.AdapterLuid);
                    println!(
                        "monitor {}x{} is on vendor {:04x}: {}",
                        r.right - r.left,
                        r.bottom - r.top,
                        desc.VendorId,
                        if same { "the same GPU" } else { "another GPU" }
                    );
                    o += 1;
                }
                a += 1;
            }
        }
        Ok(())
    }

    fn stats(mut ms: Vec<f64>) -> String {
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| ms[((ms.len() - 1) as f64 * q) as usize];
        format!(
            "p50 {:.2}, p95 {:.2}, max {:.2} ms",
            at(0.5),
            at(0.95),
            at(1.0)
        )
    }

    /// `SwapChain::present` (interval 1) against `Present(0)`, on the same
    /// kind of swap chain, 120 frames each.
    pub fn present() -> Result<(), String> {
        let device = GpuDevice::new().map_err(s)?;
        for safe in [true, false] {
            let mut swap = device.create_swap_chain(2560, 1440).map_err(s)?;
            let raw: IDXGISwapChain1 = as_windows(swap.raw_swap_chain().as_raw())?;
            let mut ms = Vec::new();
            for _ in 0..120 {
                let session = swap.begin_draw().map_err(s)?;
                session.clear(ColorF::TRANSPARENT);
                drop(session);
                let t = Instant::now();
                if safe {
                    swap.present().map_err(s)?;
                } else {
                    // SAFETY: a live swap chain.
                    unsafe { raw.Present(0, DXGI_PRESENT(0)) }.ok().map_err(s)?;
                }
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let name = if safe {
                "SwapChain::present()"
            } else {
                "Present(0, 0) on its raw swap chain"
            };
            println!("{name}: {}", stats(ms));
        }
        Ok(())
    }

    /// The typed prefix has its own colour. `TextLayout` can't colour a
    /// range, so a safe overlay would lay out and draw a label as two texts.
    /// How far does that move the rest of the label?
    pub fn text() -> Result<(), String> {
        let keys = ["A", "S", "D", "F", "J", "K", "L", "Æ", "G", "H"];
        let mut texts: Vec<String> = Vec::new();
        for a in keys {
            for b in keys {
                texts.push(format!("{a}{b}"));
                texts.extend(keys.map(|c| format!("{a}{b}{c}")));
            }
        }
        for px in [13.0, 19.5] {
            let format = TextFormat::new_bold("Segoe UI", px).map_err(s)?;
            let width = |t: &str| {
                TextLayout::new(t, &format, 1000.0, 200.0)
                    .map(|l| l.metrics().width_including_trailing_whitespace)
                    .map_err(s)
            };
            let (mut worst, mut moved, mut n) = (0.0f32, 0, 0);
            for text in &texts {
                let whole = width(text)?;
                for (i, _) in text.char_indices().skip(1) {
                    let off = (width(&text[..i])? + width(&text[i..])? - whole).abs();
                    worst = worst.max(off);
                    moved += usize::from(off > 0.05);
                    n += 1;
                }
            }
            println!(
                "{px} px: {moved} of {n} splits move the rest by more than 0.05 px, worst {worst:.2} px"
            );
        }
        // What the safe API does cover: a rounded rectangle, filled and
        // stroked, and a layout made once.
        let device = GpuDevice::new().map_err(s)?;
        let target = device.create_render_target(64, 32).map_err(s)?;
        let format = TextFormat::new_bold("Segoe UI", 13.0).map_err(s)?;
        let layout = TextLayout::new("ASD", &format, 1000.0, 200.0).map_err(s)?;
        target
            .draw(|session| {
                session.clear(ColorF::TRANSPARENT);
                let fill = session.create_solid_brush(ColorF::rgb(1.0, 0.85, 0.1))?;
                let ink = session.create_solid_brush(ColorF::rgb(0.1, 0.1, 0.1))?;
                let rect = Rect::from_xywh(0.0, 0.0, 40.0, 20.0);
                let rounded = RoundedRect::new(rect, 3.0, 3.0);
                session.fill_rounded_rect(&rounded, &fill);
                session.draw_rounded_rect(&rounded, &ink, 1.0);
                session.draw_text_layout(Vector2::new(4.0, 1.0), &layout, &ink);
                Ok(())
            })
            .map_err(s)?;
        println!("one label drawn off screen with safe calls only");
        Ok(())
    }

    /// The only surface brush takes a `CompositionDrawingSurface`; a swap
    /// chain has no way in. This draws into such a surface, 60 times.
    pub fn composition() -> Result<(), String> {
        let _queue = DispatcherQueueController::create_on_current_thread().map_err(s)?;
        let compositor = Compositor::new().map_err(s)?;
        let device = GpuDevice::new().map_err(s)?;
        let graphics = device.create_graphics_device(&compositor).map_err(s)?;
        let surface = graphics.create_drawing_surface(2560.0, 1440.0).map_err(s)?;
        let _brush = compositor.create_surface_brush(&surface);
        let mut ms = Vec::new();
        for _ in 0..60 {
            let t = Instant::now();
            surface
                .draw(|session| {
                    session.clear(ColorF::TRANSPARENT);
                    Ok(())
                })
                .map_err(s)?;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "drawing surface of 2560x1440, begin to end draw: {}",
            stats(ms)
        );
        Ok(())
    }

    /// Runs on a thread and a desktop of its own.
    pub fn window() -> Result<(), String> {
        std::thread::spawn(|| {
            // SAFETY: a private desktop for this thread, which owns no
            // window yet. It is never switched to. 0x01FF is every
            // DESKTOP_* right.
            let desktop = unsafe {
                CreateDesktopW(
                    w!("HootkeySpikeD"),
                    None,
                    None,
                    DESKTOP_CONTROL_FLAGS(0),
                    0x01FF,
                    None,
                )
            }
            .map_err(s)?;
            // SAFETY: as above.
            let result = unsafe { SetThreadDesktop(desktop) }
                .map_err(s)
                .and_then(|()| on_own_desktop());
            // SAFETY: the desktop made above; this thread ends with it.
            let _ = unsafe { CloseDesktop(desktop) };
            result
        })
        .join()
        .map_err(|_| "the window check panicked")?
    }

    #[derive(Default)]
    struct Seen {
        /// Whether the window was visible at its first `WM_SHOWWINDOW`.
        visible_at_show: Option<bool>,
        activated: bool,
        focused: bool,
    }

    fn on_own_desktop() -> Result<(), String> {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let handler_seen = seen.clone();
        let (x, y, width, height) = (-1000, 200, 800, 600);
        let ex_style = WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT;
        let window = windows_window::Window::new("hootkey hints")
            .size(width, height)
            .style(WS_POPUP.0)
            .ex_style(ex_style.0)
            .on_message(move |hwnd, msg, _, _| {
                let mut seen = handler_seen.borrow_mut();
                match msg {
                    WM_SHOWWINDOW if seen.visible_at_show.is_none() => {
                        // SAFETY: plain query on our own window.
                        let visible = unsafe { IsWindowVisible(HWND(hwnd)) };
                        seen.visible_at_show = Some(visible.as_bool());
                    }
                    WM_ACTIVATE => seen.activated = true,
                    WM_SETFOCUS => seen.focused = true,
                    _ => {}
                }
                None
            })
            .create()
            .map_err(s)?;
        let hwnd = HWND(window.hwnd());
        let mut r = RECT::default();
        let mut class = [0u16; 64];
        let mut alpha = 0u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
        // SAFETY: plain queries on our own window, with valid out-pointers.
        let (class, style, active, layered, property, visible) = unsafe {
            GetWindowRect(hwnd, &mut r).map_err(s)?;
            let n = GetClassNameW(hwnd, &mut class);
            (
                String::from_utf16_lossy(&class[..n.max(0) as usize]),
                GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
                GetActiveWindow() == hwnd,
                GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok(),
                !GetPropW(hwnd, w!("NonRudeHWND")).is_invalid(),
                IsWindowVisible(hwnd).as_bool(),
            )
        };
        let seen = seen.borrow();
        println!(
            "class {class:?}; extended styles as asked: {}",
            style & ex_style.0 == ex_style.0
        );
        println!(
            "at ({}, {}), wanted ({x}, {y}); size {}x{}, wanted {width}x{height}",
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top
        );
        println!(
            "shown by create(): {visible}; visible at its first WM_SHOWWINDOW: {:?}",
            seen.visible_at_show
        );
        println!(
            "by create(): WM_ACTIVATE {}, WM_SETFOCUS {}, the thread's active window {active}",
            seen.activated, seen.focused
        );
        println!("layered attributes set: {layered}; NonRudeHWND set: {property}");
        Ok(())
    }
}
