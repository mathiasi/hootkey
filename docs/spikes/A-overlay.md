# Spike A: overlay show-to-first-paint

Status, 2026-11-10:
- The native overlay meets the target on every monitor in its `always-visible` mode: t2 p95 of 14–23 ms, against the 34 ms target.
- When the window is actually hidden and shown, it misses the target on the two NVIDIA monitors, at 52–57 ms p95. Turning off DWM's show animation (V6) brings that to 35–39 ms, which still misses.
- The cause is visible in the logs: on the NVIDIA monitors, about one show in five first puts the *previous* trigger's frame on screen. The new frame follows up to 90 ms later. The hidden mode is therefore out for the native overlay, and `always-visible` is the native winner.
- **The Tauri webview overlay misses the target in every variant**, even always-visible: t2 p95 of 59–136 ms. The webview's own pipeline adds about two frames after the page has updated. By the decision rule, native wins.
- The native `always-visible` overlay passes every pass/fail check run so far: click-through, the Win32, Notepad and Edge menus, and idle cost. All three click methods hit every target on every monitor.
- Cold show, the first show after 10 minutes idle: 15.9 and 17.0 ms on the NVIDIA monitors, but 43.2 ms on the Intel laptop panel. That is one sample per monitor.
- Spike A is done.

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

## Tauri results, 2026-11-10

Candidate 1, `spikes/overlay-tauri`: 200 triggers per variant, 300 hints per monitor, hands off, same hook, driver, observer and report as the native runs. **There were zero misses, zero stale frames and zero focus changes in all 600 triggers.**

| Variant | Show and hide | `DISPLAY5` (NVIDIA) t2 p50 / p95 / max | `DISPLAY6` (NVIDIA) t2 p50 / p95 / max | `DISPLAY1` (Intel, 150%) t2 p50 / p95 / max | Meets ≤ 34 ms p95 |
| --- | --- | --- | --- | --- | --- |
| 1a | Tauri's `show()` / `hide()` | 27.0 / 64.9 / 118.0 ms | 44.1 / 81.7 / 120.2 ms | 84.5 / 136.4 / 181.6 ms | no |
| 1b | our `ShowWindow(SW_SHOWNOACTIVATE)` / `SW_HIDE` on Tauri's HWND | 43.2 / 68.6 / 92.6 ms | 48.5 / 84.7 / 107.0 ms | 58.6 / 96.4 / 126.1 ms | no |
| 1c | shown once; a trigger only changes the page | 37.9 / 58.9 / 76.3 ms | 40.1 / 70.8 / 97.5 ms | 42.1 / 71.0 / 80.6 ms | no |

The setup:
- One `WebviewWindow` per monitor: transparent, undecorated, no shadow, always on top, off the taskbar, with `no_redirection_bitmap` and `focusable(false)`.
- Each window is created hidden. It then gets a physical position and size, and `set_ignore_cursor_events(true)`.
- Placement was right on all three monitors, including the 150% panel: the pages reported 2560×1440 CSS px at ratio 1, and 1707×1067 CSS px at ratio 1.5.
- The page keeps a pool of 300 hint `div`s. Each trigger sends every hint in one `eval`, and **t1** is when the page's `requestAnimationFrame` after the update reaches Rust through `invoke`.

What it shows:

1. **The webview pipeline costs about two frames on its own.**
   - In 1c, the page has its update ready 2.6 ms after the hotkey (t1 p50), but the frame reaches the screen 35–39 ms later (t2 − t1 p50).
   - Window tricks can't remove that time, and even 1c's median misses the target on all three monitors.
   - Hiding the window adds more. 1a is worst, especially on the Intel panel, at 84.5 ms p50.
2. **Colour management has to be off.** The first smoke run never saw the marker on `DISPLAY5`. WebView2 colour-corrects to that monitor's ICC profile, so the marker's colour was off by more than the observer's tolerance; the native Direct2D output isn't colour-managed. The runs above use `--force-color-profile=srgb`. In an app, this means webview hint colours would differ between monitors unless that flag is forced.
3. **Focus held anyway.** After the first show, Tauri's `show()` uses `SW_SHOW`, which in principle activates. But on the `WS_EX_NOACTIVATE` window, the foreground never changed in 200 triggers.
4. **No stale frames:** unlike the native hidden mode, a re-shown webview never put the previous trigger's hints on screen.
5. **Cross-compiling works.** Tauri 2.12.5 builds with cargo-xwin, using the container's `llvm-rc` for the resource file: a 8.7 MB exe, and 1 min 14 s for a cold release build. The page lives in `web/`, because the repo's `.gitignore` ignores `dist/`.

By the decision rule (pass every check, and p95 ≤ 34 ms on every monitor), Tauri is out before its pass/fail checks matter. The checks below therefore run on the native `always-visible` overlay. `overlay-tauri check …` runs the same checks on Tauri if they're ever wanted. As planned, Tauri stays for tray, settings and calibration.

## Pass/fail checks, 2026-11-10

On the native `always-visible` overlay (`--threads per-monitor --text layouts --prewarm --order always-visible`), hands off. Commands: `overlay-latency check click-through|menus|clicks …` and `overlay-latency idle …`.

**Click-through: pass.** A normal window sat under the visible hints in the middle of each monitor. `WindowFromPoint` returned the test window, not the overlay, and each `SendInput` click arrived there once.

**Menus and dropdowns: pass.** Each one was opened with a real click, then the hints were shown for 250 ms and hidden:

| Target | How "open" is read | Open before | Open while shown | Open after hide | Same foreground |
| --- | --- | --- | --- | --- | --- |
| Win32 menu bar (test window on its own thread) | `GetGUIThreadInfo`, `GUI_INMENUMODE` | yes | yes | yes | yes |
| Notepad's WinUI menu bar ("Fil") | UI Automation, `ExpandCollapseState` | yes | yes | yes | yes |
| Edge `<select>`, InPrivate window | UI Automation, `ExpandCollapseState` | yes | yes | yes | yes |

- The first attempt opened neither Notepad's menu nor the dropdown, because of two bugs in the check.
  - The click went to the element's screen position while another window covered it. The check now raises the target window without activating it first.
  - The first UI Automation combo box in Edge is the address bar. The check now finds the `<select>` by its `aria-label`.
- The check starts its own Edge with `--inprivate` and a throwaway `--user-data-dir`. Without InPrivate, the throwaway profile got signed in to an account automatically on this managed machine, and tried to sync. That profile has been deleted.

**Idle cost**, over 60 s with nothing showing, process tree included:

| Overlay | Processes | CPU | Working set | Private bytes |
| --- | --- | --- | --- | --- |
| native `always-visible` | 2 | 0.16% of one core | 100 MB | 136 MB |
| native render then show (hidden) | 2 | 0.13% of one core | 99 MB | 132 MB |
| Tauri 1c (for comparison) | 10 | 0.36% of one core | 478 MB | 389 MB |

The two native processes are the exe and its console host.

**Click accuracy: every method hits.** Each method clicked a 5 × 4 grid of 20 points per monitor, reaching into the corners. A faint topmost window on each monitor recorded where each click landed, and a hit means within 1 px, inside a 3×3 target. The process is per-monitor DPI aware (v2), as Hootkey will be.

| Method | `DISPLAY5` (primary) | `DISPLAY6` (left, negative x) | `DISPLAY1` (150%) |
| --- | --- | --- | --- |
| enigo 0.6.1 | 20 / 20, 0 px | 20 / 20, 0 px | 20 / 20, max 1 px |
| `SendInput` + `MOUSEEVENTF_VIRTUALDESK` | 20 / 20, 0 px | 20 / 20, 0 px | 20 / 20, 0 px |
| `SetCursorPos` + `SendInput` | 20 / 20, 0 px | 20 / 20, 0 px | 20 / 20, 0 px |

- enigo normalises absolute moves against the primary monitor only (`SM_CXSCREEN`, without `VIRTUALDESK`). Windows still places coordinates outside that range on the other monitors correctly, which is why enigo works at negative x and past the primary's right edge.
- The rounding costs enigo 1 px on the 150% panel. The other two methods are exact.

**Cold show: the Intel panel misses, once.** `overlay-latency run … --order always-visible --triggers 2 --first-delay 600`: the first trigger comes after 10 minutes with nothing presented. The user kept working during the wait, so the machine stayed unlocked.

| Monitor | Trigger 1 (cold) t1 / t2 | Trigger 2 (warm, about 1 s later) t1 / t2 |
| --- | --- | --- |
| `DISPLAY5` (NVIDIA) | 1.8 / 15.9 ms | 1.6 / 12.6 ms |
| `DISPLAY6` (NVIDIA) | 3.2 / 17.0 ms | 1.4 / 6.1 ms |
| `DISPLAY1` (Intel, laptop panel) | 4.5 / **43.2 ms** | 5.0 / 13.7 ms |

- On the Intel panel, the renderer handed off as fast as when warm. The extra ~30 ms comes after the present, between DWM and the panel.
- It is likely a power-saving state waking up, such as the panel's self-refresh or the Intel GPU's idle state, but that hasn't been checked.
- This is one sample per monitor, so it shows the effect exists, not how big it usually is.
- Keeping the panel awake with regular presents would cost the power that self-refresh saves. For now, a first show after a long idle on the laptop panel takes about 2.5 frames.

Tauri's pass/fail checks were not run, because Tauri already fails the latency gate.

## What `always-visible` means for full-screen apps

V6 didn't fix the tail, so `always-visible` is the native winner, and with Tauri out it is the overall winner. The decision has to cover what a permanently present, transparent, topmost, click-through window on every monitor means for full-screen games and video. It may stop them using independent flip, so it probably has to be hidden whenever a full-screen app is in front. The first show after such a hide is then a hidden-mode show, with the stale-frame risk above, unless the overlay presents an empty frame before hiding.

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
- **Observer:** one Desktop Duplication thread per monitor. It logs every change of what the marker patch shows: the even colour, the odd colour, or something else. "Something else" also logs a change when its colour moves, with the pixel's value, so a wrongly coloured marker shows up in the log. Each change carries the frame's `LastPresentTime`. The report matches each trigger to the first change to its colour after its own t0; that is **t2**. It also counts triggers whose first change showed the previous trigger's colour ("stale first").
- **Focus check:** the foreground window when the hints go up must still be the foreground window 200 ms later.
- **Tauri overlay** (candidate 1), `spikes/overlay-tauri`, run as `out\windows\overlay-tauri.exe run --show tauri|win32|always-visible`. It uses the harness above as a library; see the Tauri results for its setup.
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

Nothing is left for Spike A. Optional, if the cold show ever matters: repeat it a few times, and check whether the Intel panel's delay comes from panel self-refresh.

Done 2026-11-10:
- V6: `overlay-latency run --threads per-monitor --text layouts --prewarm --order render-show --no-transitions`
- Tauri 1a, 1b and 1c: `overlay-tauri run --show tauri|win32|always-visible`
- Pass/fail checks and click accuracy: `overlay-latency check click-through|menus|clicks`, and `idle`
- Cold show: `overlay-latency run --threads per-monitor --text layouts --prewarm --order always-visible --triggers 2 --first-delay 600`
- The decision: D-011 and D-012 in `DECISIONS.md`
