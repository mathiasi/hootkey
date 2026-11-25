# Spike D: a safe overlay with windows-canvas

Status, 2026-11-24: done. **No-go** for now; the decision is D-021.

The question: can Microsoft's safe crates `windows-canvas`, `windows-composition` and `windows-window` (0.100.0, the newest released) do what the overlay (D-011, D-016) does with raw Direct2D, DirectComposition and Win32 calls?

The tool is `spikes/overlay-canvas`, run as `overlay-canvas.exe` without arguments. It puts nothing on screen and sends no input: the drawing checks are off screen, and the window check runs on a private desktop that is never switched to. It ran twice on the primary machine, with the same results unless two numbers are given.

## Results

| What the overlay needs | With the safe crates | Verdict |
| --- | --- | --- |
| The GPU that drives each monitor | `GpuDevice::new()` takes no adapter. It used the NVIDIA GPU, and the laptop panel is on the Intel one. | no |
| Present interval 0 | `SwapChain::present()` is `Present(1, 0)`, with no other way. On a swap chain without a window, 120 frames of 2560 × 1440 took 37 and 36 ms per call at p50, against 1.7 and 1.6 ms for `Present(0, 0)`. | no |
| A swap chain in a transparent window | The only transparent swap chain is `create_swap_chain`, and `windows-composition` has no call that shows a swap chain: its one surface brush takes a `CompositionDrawingSurface`. | no; only through a drawing surface, whose latency to screen isn't measured |
| A colour for the typed part of a label | `TextLayout` can't colour a range. As two layouts, 357 of 2,100 splits of the 1,100 two- and three-key labels move the rest by more than 0.05 px, up to 1.26 px at 13 px and 1.89 px at 19.5 px, because of kerning. | no, not without moving the letters |
| A rounded rectangle and cached layouts | All there; one label drawn off screen with safe calls only. | yes |
| Position | `WindowBuilder` sets a size but no position. Asked for (−1000, 200), the window was at (0, 0). | no |
| Never taking focus | `create()` shows the window with `SW_SHOWNORMAL`. The window got `WM_ACTIVATE` and `WM_SETFOCUS`, despite `WS_EX_NOACTIVATE`. | no |
| Extended styles (click-through, layered, topmost, no redirection bitmap) | Set as asked. | yes |
| Layered attributes | Not set, and no call sets them. | no |
| `NonRudeHWND` before the window is shown (D-016) | No call sets it. The message handler does get `WM_SHOWWINDOW` while the window is still hidden, so our own `SetPropW` could run there. | only with our own `unsafe` |
| The window class `HootkeyOverlay` | Every window is a `windows-window.Window`. | no |
| Next to `windows` 0.62.2 | Both build together, with two versions each of eight `windows-*` packages. An interface from one isn't the same type in the other; passing one over takes a raw pointer and `unsafe`. | builds, but doesn't mix |

The times in the present check aren't latencies to screen: nothing showed those swap chains. They show that the safe call waits where ours doesn't.

## A mix of both

`DrawingSession::from_borrowed_context` can draw on a device context someone else made, so our own device, swap chain and window could stay and only the drawing become safe. Today that doesn't pay:
- the context would have to cross from `windows` 0.62.2 to `windows-canvas` as a raw pointer, which is `unsafe`
- the typed part's colour is still missing, so either that call or the letters' positions change
- it saves the drawing calls, about 30 lines, and adds the second set of `windows-*` packages to the app

## When to look again

When `GpuDevice` takes an adapter, `SwapChain` takes a present interval, a text range takes a colour, and the `windows` crate is released on the same `windows-core`. On 2026-11-24, windows-rs master still takes the default adapter. Its new `windows-text` crate, not released yet, formats ranges with weight, underline and font features; its readme shows no colour.
