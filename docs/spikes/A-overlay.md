# Spike A: overlay show-to-first-paint

Status, 2026-11-10:
- The native overlay meets the target on every monitor in its `always-visible` mode: t2 p95 of 14–23 ms, against the 34 ms target.
- When the window is actually hidden and shown, it misses the target on the two NVIDIA monitors, at 52–57 ms p95.
- Still to do, in order:
  1. V6: the hidden mode with DWM's show animation turned off. It is built and waiting for a go-ahead.
  2. The Tauri candidate.
  3. The remaining pass/fail checks.
  4. The click-accuracy check.

## Native results, 2026-11-10

200 triggers per variant, 300 hints per monitor, hands off, using the fixed observer. Trigger 1 is reported separately; the percentiles cover the other 199. **There were zero misses and zero focus changes in all 800 triggers.**

| Variant | Threads, text, prewarm | Show order | `DISPLAY5` (NVIDIA) t2 p50 / p95 / max | `DISPLAY6` (NVIDIA) t2 p50 / p95 / max | `DISPLAY1` (Intel, 150%) t2 p50 / p95 / max | Meets ≤ 34 ms p95 |
| --- | --- | --- | --- | --- | --- | --- |
| V0 | single, DrawText, cold | render then show | 11.3 / 74.8 / 117.0 ms | 17.8 / 99.1 / 137.4 ms | 22.5 / 28.0 / 34.5 ms | no |
| V3 | per-monitor, layouts, prewarm | render then show | 13.1 / 52.7 / 93.0 ms | 14.1 / 52.1 / 87.4 ms | 14.7 / 18.0 / 21.2 ms | no (NVIDIA) |
| V4 | per-monitor, layouts, prewarm | show then render | 19.1 / 55.8 / 105.8 ms | 20.3 / 57.1 / 114.3 ms | 19.7 / 24.5 / 28.7 ms | no (NVIDIA) |
| **V5** | per-monitor, layouts, prewarm | **always visible** | **11.0 / 22.4 / 38.7 ms** | **12.3 / 22.5 / 26.9 ms** | **10.1 / 14.2 / 17.0 ms** | **yes** |

Hand-off times: t1 at p50 was 4.7–17.3 ms for V0 (each monitor waits for the previous one), 5.6–6.9 ms for V3 and V4, and 1.3–2.1 ms for V5. Render time for 300 hints was 2.6–3.9 ms with `DrawText`, and 1.1–2.2 ms with cached layouts.

What it shows:

1. **`ShowWindow` is what puts the tail on the NVIDIA monitors.** With the window shown and hidden, NVIDIA's p95 stays at 52–57 ms whichever order is used. When `ShowWindow` is skipped, as in V5, every monitor lands within about one frame.
   - One likely cause is DWM's fade-in animation for newly shown windows. While a window fades in, the marker's colour isn't exact yet, so it only counts once the fade ends.
   - V6 tests this with `DWMWA_TRANSITIONS_FORCEDISABLED`.
   - Why the Intel-driven panel is unaffected is unexplained so far.
2. **Per-monitor threads matter.** On one thread, the third monitor's t1 is about 17 ms. With one thread per monitor, all three are at about 6 ms.
3. **Cached text layouts halve render time**, from about 2.6 to 1.1 ms for 300 hints.
4. **Prewarm fixes the cold first show:** the first trigger on the Intel panel dropped from 51.0 ms to 15.9 ms.
5. **Focus never changed** in any of the 800 triggers. The open-menu check is still to do.

If V6 doesn't fix the tail, `always-visible` is the native winner. The decision then has to cover what a permanently present, transparent, topmost, click-through window on every monitor means for full-screen games and video. It may stop them using independent flip, so it probably has to be hidden whenever a full-screen app is in front.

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

## To do

1. **V6, the hidden mode without the show animation**, 200 triggers, hands off, about 3 minutes:

   ```powershell
   .\out\windows\overlay-latency.exe run --threads per-monitor --text layouts --prewarm --order render-show --no-transitions
   ```

   Run it from `D:\private\hootkey`, with the machine unlocked. Windows locks after about 5 minutes idle, and capture stops while it's locked.
2. **Candidate 1: the Tauri webview overlay**, with the same harness. Variant 1a uses Tauri's `show()`; variant 1b uses our own `ShowWindow(SW_SHOWNOACTIVATE)` on Tauri's window handle.
3. **The remaining pass/fail checks:**
   - an open Notepad menu and an Edge dropdown stay open while hints show
   - a click under the overlay reaches the window beneath
   - the first show after 10 minutes hidden
   - idle cost
4. **The click-accuracy check:** enigo, `SendInput` with `VIRTUALDESK`, and `SetCursorPos` + `SendInput`, on all three monitors.
5. **The decision**, in `DECISIONS.md`. If `always-visible` wins, the decision must also cover what an always-present topmost window means for full-screen apps and games.
