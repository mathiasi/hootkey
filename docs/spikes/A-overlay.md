# Spike A: overlay show-to-first-paint

Status, 2026-11-10:
- The native overlay meets the target on every monitor in its `always-visible` mode: t2 p95 of 14–23 ms, against the 34 ms target.
- When the window is actually hidden and shown, it misses the target on the two NVIDIA monitors, at 52–57 ms p95. Turning off DWM's show animation (V6) brings that to 35–39 ms, which still misses.
- The cause is visible in the logs: on the NVIDIA monitors, about one show in five first puts the *previous* trigger's frame on screen. The new frame follows up to 90 ms later. The hidden mode is therefore out for the native overlay, and `always-visible` is the native winner.
- Still to do, in order:
  1. The Tauri candidate.
  2. The remaining pass/fail checks.
  3. The click-accuracy check.

## Native results, 2026-11-10

200 triggers per variant, 300 hints per monitor, hands off, using the fixed observer. Trigger 1 is reported separately; the percentiles cover the other 199. **There were zero misses and zero focus changes in all 1000 triggers.**

| Variant | Threads, text, prewarm | Show order | `DISPLAY5` (NVIDIA) t2 p50 / p95 / max | `DISPLAY6` (NVIDIA) t2 p50 / p95 / max | `DISPLAY1` (Intel, 150%) t2 p50 / p95 / max | Meets ≤ 34 ms p95 |
| --- | --- | --- | --- | --- | --- | --- |
| V0 | single, DrawText, cold | render then show | 11.3 / 74.8 / 117.0 ms | 17.8 / 99.1 / 137.4 ms | 22.5 / 28.0 / 34.5 ms | no |
| V3 | per-monitor, layouts, prewarm | render then show | 13.1 / 52.7 / 93.0 ms | 14.1 / 52.1 / 87.4 ms | 14.7 / 18.0 / 21.2 ms | no (NVIDIA) |
| V4 | per-monitor, layouts, prewarm | show then render | 19.1 / 55.8 / 105.8 ms | 20.3 / 57.1 / 114.3 ms | 19.7 / 24.5 / 28.7 ms | no (NVIDIA) |
| **V5** | per-monitor, layouts, prewarm | **always visible** | **11.0 / 22.4 / 38.7 ms** | **12.3 / 22.5 / 26.9 ms** | **10.1 / 14.2 / 17.0 ms** | **yes** |
| V6 | per-monitor, layouts, prewarm | render then show, DWM transitions off | 13.3 / 38.5 / 109.2 ms | 14.5 / 34.5 / 90.9 ms | 15.2 / 18.7 / 23.2 ms | no (NVIDIA) |

Hand-off times: t1 at p50 was 4.7–17.3 ms for V0 (each monitor waits for the previous one), 5.6–6.9 ms for V3, V4 and V6, and 1.3–2.1 ms for V5. Render time for 300 hints was 2.6–3.9 ms with `DrawText`, and 1.1–2.2 ms with cached layouts.

**Stale frames.** A trigger counts as "stale first" when the first marker change after its t0 shows the *previous* trigger's colour. The overlay then briefly shows the old hints before the new ones. Counted from the logs, of 199 triggers each:

| Variant | `DISPLAY5` (NVIDIA) | `DISPLAY6` (NVIDIA) | `DISPLAY1` (Intel) |
| --- | --- | --- | --- |
| V0 render then show | 40 | 65 | 2 |
| V3 render then show | 41 | 44 | 0 |
| V4 show then render | 175 | 163 | 157 |
| V5 always visible | 0 | 0 | 0 |
| V6 render then show, transitions off | 44 | 45 | 0 |

In V3, V4 and V6 together, 143 NVIDIA triggers took over 34 ms, and 142 of them began with a stale frame.

What it shows:

1. **`ShowWindow` is what puts the tail on the NVIDIA monitors.** With the window shown and hidden, NVIDIA's p95 stays at 52–57 ms whichever order is used. When `ShowWindow` is skipped, as in V5, every monitor lands within about one frame.
   - **It isn't DWM's show animation.** V6 turned it off with `DWMWA_TRANSITIONS_FORCEDISABLED`. Triggers over 34 ms only went from 16 and 15 to 14 and 10. That moved p95 to 38.5 and 34.5 ms, because the tail now sits right at the 5% mark, but the tail itself stayed. The max is still 91–109 ms.
   - **What it is:** after `ShowWindow`, DWM sometimes composes the window with the buffer it last showed before the hide, instead of the frame presented while hidden. That frame follows 1–5 refreshes later. On the NVIDIA monitors this happens in about 22% of render-then-show triggers, and it accounts for nearly the whole tail. It never happened on the Intel panel with render then show. Why the two GPUs differ is still unexplained.
   - **This is a correctness problem, not only a latency one.** In the hidden mode, the user would see the previous hints flash up in about one show in five. Presenting an empty frame before each hide would make the stale frame blank, but it wouldn't remove the delay. `always-visible` never shows a stale frame, because its window is never hidden.
2. **Per-monitor threads matter.** On one thread, the third monitor's t1 is about 17 ms. With one thread per monitor, all three are at about 6 ms.
3. **Cached text layouts halve render time**, from about 2.6 to 1.1 ms for 300 hints.
4. **Prewarm fixes the cold first show:** the first trigger on the Intel panel dropped from 51.0 ms to 15.9 ms.
5. **Focus never changed** in any of the 800 triggers. The open-menu check is still to do.

V6 didn't fix the tail, so `always-visible` is the native winner. The decision has to cover what a permanently present, transparent, topmost, click-through window on every monitor means for full-screen games and video. It may stop them using independent flip, so it probably has to be hidden whenever a full-screen app is in front. The first show after such a hide is then a hidden-mode show, with the stale-frame risk above, unless the overlay presents an empty frame before hiding.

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

Every run is hands off, from `D:\private\hootkey`, with the machine unlocked. Windows locks after about 5 minutes idle, and capture stops while it's locked.

1. **Candidate 1: the Tauri webview overlay**, with the same harness. Variant 1a uses Tauri's `show()`; variant 1b uses our own `ShowWindow(SW_SHOWNOACTIVATE)` on Tauri's window handle.
2. **The remaining pass/fail checks:**
   - an open Notepad menu and an Edge dropdown stay open while hints show
   - a click under the overlay reaches the window beneath
   - the first show after 10 minutes hidden
   - idle cost
3. **The click-accuracy check:** enigo, `SendInput` with `VIRTUALDESK`, and `SetCursorPos` + `SendInput`, on all three monitors.
4. **The decision**, in `DECISIONS.md`. If `always-visible` wins, the decision must also cover what an always-present topmost window means for full-screen apps and games.

Done: V6, 2026-11-10 (`run --threads per-monitor --text layouts --prewarm --order render-show --no-transitions`).
