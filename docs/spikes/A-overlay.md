# Spike A: overlay show-to-first-paint

Status, 2026-11-10: the harness and the native overlay are built. A measurement bug in the observer was found and fixed. The comparison runs are still to do, because every result before the fix was skewed by that bug. The Tauri candidate and the click-accuracy check are not built yet.

## What is built

`spikes/overlay-latency`, run as `out\windows\overlay-latency.exe run …`:

- **Hotkey:** a real `WH_KEYBOARD_LL` hook on its own thread catches F24, a key nothing binds, and swallows it. It takes **t0** in the callback.
- **Driver:** presses F24 with `SendInput`, 200 times at 600–1100 ms intervals. The overlay hides 200 ms after each show.
- **Native overlay** (candidate 2), one per monitor:
  - DirectComposition, with a flip swap chain drawn by Direct2D and DirectWrite.
  - Window styles `WS_EX_NOREDIRECTIONBITMAP | TOPMOST | TOOLWINDOW | NOACTIVATE | LAYERED | TRANSPARENT`.
  - The D3D11 device is on the GPU that drives the monitor.
  - 300 hints per monitor, plus a 4×4 marker patch whose colour alternates between triggers.
  - **t1** is when the renderer has handed off.
- **Observer:** one Desktop Duplication thread per monitor. It logs every change of what the marker patch shows: the even colour, the odd colour, or something else. Each change carries the frame's `LastPresentTime`. The report matches each trigger to the first change to its colour after its own t0; that is **t2**.
- **Focus check:** the foreground window when the hints go up must still be the foreground window 200 ms later.
- **Variant flags** (one idea each, per the benchmark-optimization-loop skill):

  | Flag | Values |
  | --- | --- |
  | `--threads` | `single` or `per-monitor` (render the monitors in parallel) |
  | `--text` | `drawtext` or `layouts` (one cached DirectWrite layout per label) |
  | `--prewarm` | draw one hidden frame at startup |
  | `--order` | `render-show`, `show-render` or `always-visible` (never hide; present an empty frame instead) |

## The observer bug, and what it did to earlier numbers

The first observer only checked frames after it had received an "arm" message for the trigger, and it read that message only between frames. When the overlay's frame was already the next one it received, the frame was skipped. The trigger then showed up as missed, or as falsely late when some unrelated later redraw happened to cover the marker.

The faster a variant put pixels on screen, the more it was hit. `always-visible` "missed" 25–33% of triggers. So all the earlier tables, the long tails on the NVIDIA monitors, and the theory that presents made while hidden get dropped are **not evidence**. With the fixed observer, a 20-trigger check of `always-visible` had zero misses.

## Signal so far (not a result)

These numbers come from timings that the observer race doesn't affect, plus the 20-trigger check:

- **Focus never changed**, in about 1,000 triggers across every variant.
- **Render time for 300 hints:** about 2.6–4.3 ms with `DrawText`, and 1.1–2.3 ms with cached layouts.
- **Rendering cost:** on one UI thread, the third monitor waits for the other two (t1 about 20 ms). With per-monitor threads, every monitor's t1 is about 7–9 ms.
- **`ShowWindow` itself costs about 5 ms.** `always-visible` skips it, and its t1 is about 1.3–2 ms.
- **The first show on the Intel panel took 358 ms when cold.** Prewarming at startup removed that.
- **20-trigger check of `always-visible`:** t2 p50 was 14–17 ms and p95 24–44 ms, which is too few triggers to judge.

## To do

1. **Re-run the four variants, 200 triggers each**, hands off, about 12 minutes:

   ```powershell
   .\out\windows\overlay-latency.exe run --threads single --text drawtext --order render-show
   .\out\windows\overlay-latency.exe run --threads per-monitor --text layouts --prewarm --order render-show
   .\out\windows\overlay-latency.exe run --threads per-monitor --text layouts --prewarm --order show-render
   .\out\windows\overlay-latency.exe run --threads per-monitor --text layouts --prewarm --order always-visible
   ```

   Run them from `D:\private\hootkey`, with the machine unlocked. Windows locks after about 5 minutes idle, and capture stops while it's locked.
2. **Candidate 1: the Tauri webview overlay**, with the same harness. Variant 1a uses Tauri's `show()`; variant 1b uses our own `ShowWindow(SW_SHOWNOACTIVATE)` on Tauri's window handle.
3. **The remaining pass/fail checks:**
   - an open Notepad menu and an Edge dropdown stay open while hints show
   - a click under the overlay reaches the window beneath
   - the first show after 10 minutes hidden
   - idle cost
4. **The click-accuracy check:** enigo, `SendInput` with `VIRTUALDESK`, and `SetCursorPos` + `SendInput`, on all three monitors.
5. **The decision**, in `DECISIONS.md`. If `always-visible` wins, the decision must also cover what an always-present topmost window means for full-screen apps and games.
