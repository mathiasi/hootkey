# Spike B: capture with dirty rects

Status: done. Decision D-010 picks Desktop Duplication as the Windows capture backend. It works on all three monitors, across both GPUs, at under 1.1% of a core per monitor, and it never produced a move rect. Reading pixels back costs a fixed 0.5–2 ms per read on real desktop frames, and capture recovers 23–199 ms after a desktop switch. Optional and not blocking: the same check with a real lock screen, UAC prompt and scale change.

## Recovery after a desktop switch, 2026-11-10

`record --scenario desktop-switch`: five switches to an empty desktop of our own, 2 s each, every 20 s. To Desktop Duplication this is the same event as a lock screen or a UAC prompt: the input desktop goes away and comes back. Nobody had to type a password or click a prompt.

| Monitor | Access lost | Capture working again after each switch back | Worst |
| --- | --- | --- | --- |
| `DISPLAY5` (NVIDIA, primary) | 4 | 38, 67, 176, 136, 23 ms | 176 ms |
| `DISPLAY6` (NVIDIA, left) | 6 | 56, 53, 199, 112, 67 ms | 199 ms |
| `DISPLAY1` (Intel, laptop) | 5 | 106, 119, 36, 167, 46 ms | 167 ms |

Reconnects were retried every 20 ms, so the times are accurate to about 20 ms.

What the backend has to handle, all seen in this run:

1. **Every monitor loses access within 40–80 ms of the switch.** This usually arrives as `DXGI_ERROR_ACCESS_LOST`. Twice it was `DXGI_ERROR_INVALID_CALL` (0x887A0001) instead, so any `AcquireNextFrame` error has to mean "drop the duplication and reopen", not just `ACCESS_LOST`.
2. **Reopening fails with `E_ACCESSDENIED` for as long as the other desktop is showing.** That is expected and must not be treated as fatal; the backend keeps retrying.
3. **A duplication reopened right at the switch back can be lost again about 20 ms later.** This happened twice: `DISPLAY6` on switch 3 and `DISPLAY1` on switch 4. The times above count the reopen that stayed.
4. **The first frame after every recovery reports 100% of the screen dirty,** on all 16 recoveries. Every lock screen or UAC prompt therefore re-checks every tile. The per-tile content hash (D-008) is what keeps that from turning into a full re-detection when nothing actually changed.
5. **About 0.2 s to recover** is well inside the time a person takes to get from a lock screen or UAC prompt back to pressing the hotkey.

## Readback and cross-GPU cost, 2026-11-10

### Synthetic transfers (`bench`)

A pattern-filled texture, copied to staging, mapped, and every byte read. 200 iterations after 5 warm-up.

| Path | 384×384 tile (p50 / p95) | 2560×1440 frame (p50 / p95) | 2560×1600 frame (p50 / p95) |
| --- | --- | --- | --- |
| NVIDIA → CPU | 0.07 / 0.11 ms | 1.21 / 1.37 ms | 1.34 / 1.60 ms |
| Intel → CPU | 0.24 / 0.70 ms | 1.25 / 1.45 ms | 1.44 / 1.65 ms |
| Intel → CPU → NVIDIA | 0.57 / 0.70 ms | 4.83 / 5.83 ms | 5.23 / 6.32 ms |
| NVIDIA → CPU → Intel | 0.22 / 0.37 ms | 3.69 / 5.38 ms | 5.66 / 7.69 ms |

384×384 is a 256-logical-px tile at 150%. Both GPUs read back at about 12 GB/s once transfers are large. Going through the CPU to the other GPU costs roughly 3–4× a plain readback.

### Real desktop frames (`record --readback`)

Driven runs, 60 s each. Each frame's dirty rects are copied to staging with one `Map` per frame. Every 10th frame is also read in full.

| Run, monitor | Dirty Mpx per frame, median | Dirty readback p50 / p95 | Full-frame readback p50 / p95 | Capture CPU | Handle p95 |
| --- | --- | --- | --- | --- | --- |
| scrolling, `DISPLAY6` (NVIDIA) | 2.41 | 2.10 / 6.54 ms | 2.51 / 6.19 ms | 7.21% (0.84% without readback) | 6.7 ms |
| scrolling, `DISPLAY1` (Intel, 150%) | 2.64 | 4.57 / 8.07 ms | 3.06 / 4.49 ms | 6.37% (1.01% without) | 8.7 ms |
| typing, `DISPLAY6` (NVIDIA) | 0.98 | 2.00 / 6.53 ms | 5.75 / 15.91 ms | 1.37% (0.13% without) | 9.7 ms |
| background monitors in the same runs | 0.00–0.13 | 0.51–2.06 / 1.86–4.45 ms | 2.83–5.62 / 4.53–11.55 ms | 0.8–2.9% | 3.8–7.1 ms |

What this shows:

1. **Real frames cost 2–4× the synthetic numbers.** A full frame takes 2.5–5.8 ms at p50 and up to 16 ms at p95, against 1.2–1.4 ms in the bench. The likely causes are that `Map` waits for the GPU to finish the copy while the compositor is using the same surface, and that three monitors are reading at once.
2. **Each read has a fixed cost of about 0.5–2 ms, whatever its size.** Monitors with almost nothing dirty (0.00–0.13 Mpx) still paid 0.5–2 ms per frame. So batch all of a frame's tiles into one `Map`, never one per tile; `read_rects` already does this.
3. **Reading back every frame is not affordable in the background.** Scrolling at 60 fps took the capture thread from about 1% to 7% of a core, and held each frame for up to 9 ms. Readback should follow the same per-tile stillness rule as detection (D-008): read a tile once when it settles, not 60 times a second.
4. **Holding the frame during readback stretches handle time to 4–10 ms at p95.** That is under one frame at 60 Hz, so no frames were lost. To release faster, keep a GPU-side copy of each monitor (a GPU-to-GPU copy of the dirty rects, which doesn't stall) and read from that copy on demand. That is to measure in M2.
5. **The laptop panel needs no cross-GPU path.** With CPU inference as the default (D-006), its tiles are read back to the CPU like every other monitor's. If GPU inference wins in M5, moving a tile Intel → CPU → NVIDIA costs about 0.6 ms, so a handful of tiles at hotkey time fits the 10 ms re-detect budget. Full frames, at about 5 ms each, should never cross.

## Driven scenarios, 2026-11-10

The recorder drove every run itself, so a person's hands play no part in the numbers:
- **Scrolling, typing and video:** a self-animating local page, [`scenarios/scenario.html`](../../spikes/capture-dirty-rects/scenarios/scenario.html), in Edge app mode with a throwaway profile. The window covers 80% × 85% of the target monitor.
  - **Scrolling:** 600 px/s.
  - **Typing:** 12 characters a second into a text box.
  - **Video:** a 1280×720 CSS px canvas repainted every frame.
- **Dragging:** a 900×600 window of the recorder's own, swept across all three monitors every 6 s.
- **Separating the noise:** the summary counts changes inside the scenario window apart from changes elsewhere on that monitor. Changes elsewhere came to 0.03–0.14 Mpx/s in every run.

Each run is 2 minutes:

| Run | Monitor | Window (px) | Frames/s with changes inside | Inside: share of window each frame | Move rects | Capture CPU on that monitor | Handle p95 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| scrolling | `DISPLAY6`, NVIDIA, 100% | 2034×1217 | 59.7 | 97.4% | 0 | 0.84% | 159 µs |
| typing | `DISPLAY6`, NVIDIA, 100% | 2034×1217 | 12.6 | 39.7% | 0 | 0.13% | 155 µs |
| video | `DISPLAY6`, NVIDIA, 100% | 2034×1217 | 59.7 | 37.4% | 0 | 0.66% | 164 µs |
| scrolling | `DISPLAY1`, Intel, 150% | 2030×1351 | 59.6 | 96.4% | 0 | 1.01% | 158 µs |
| typing | `DISPLAY1`, Intel, 150% | 2030×1351 | 12.0 | 58.1% | 0 | 0.25% | 164 µs |
| video | `DISPLAY1`, Intel, 150% | 2030×1351 | 59.6 | 75.8% | 0 | 1.05% | 168 µs |
| dragging | all three | 900×600, moving | 41.6 / 31.9 / 22.3 frames/s (primary / left / laptop) | 11–21% of the monitor | 0 | 0.29–0.64% | 123–168 µs |

What this settles:

1. **Move rects never happen here.** That's zero in all seven runs, the idle run and the mixed-use run: about 20 minutes on three monitors. Scrolling repaints the whole viewport, and a dragged window shows up as dirty rects at its old and new positions. Move-rect handling can go, and reusing detections after a scroll depends entirely on the brief's per-row hashing.
2. **Dirty rects say where to look, not what changed.**
   - **Typing:** one character per frame marked the *whole text box* dirty, 12 times a second. That is 40% of the window on the left monitor and 58% on the laptop, about 20 tiles of 256 logical px.
   - **Canvas:** reported exactly, as 1280×720 CSS px, which is 1920×1080 physical px at 150%.
   - **What this means:** on dirty rects alone, typing would re-detect about 20 tiles per keystroke. The brief's per-tile content hash is what keeps that down to the one or two tiles that really changed, so it is a requirement, not an optimisation.
3. **Both GPUs and both scales behave the same.** The Intel-driven 150% panel reported the same patterns as the NVIDIA 100% monitor, scaled by DPI. Logical-pixel tiles keep the work per piece of content equal.
4. **Capture is not where the latency budget goes.** At 60 full-window changes a second, the capture thread used about 1% of one core. Handling a frame took under 170 µs at p95.
5. **Crossing GPUs is seamless.** The dragged window crossed from the NVIDIA monitors to the Intel panel and back 20 times without one access-lost error.

To repeat a run (from `D:\private\hootkey`):

```powershell
.\out\windows\capture-dirty-rects.exe record --scenario scrolling --monitor DISPLAY6 --seconds 120
```

## Smoke run, 2026-11-02

15 s, with the machine mostly idle. This is the cross-compiled release build (`out\windows\capture-dirty-rects.exe`). Each monitor is duplicated by a D3D11 device on the GPU that drives it.

| Monitor | GPU | Frames/s | Pointer-only | Dirty area p50 | Dirty area p95 | Move rects/s | Handle p95 | Capture CPU | Access lost |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `DISPLAY5` (2560x1440, primary) | NVIDIA RTX A2000 | 15.2 | 76% | 1.55% | 27.66% | 0.0 | 159 µs | 0.72% | 0 |
| `DISPLAY6` (2560x1440, left) | NVIDIA RTX A2000 | 5.6 | 24% | 0.00% | 3.37% | 0.0 | 114 µs | 1.24% | 0 |
| `DISPLAY1` (2560x1600, laptop) | Intel Iris Xe | 29.4 | 5% | 0.09% | 29.56% | 0.0 | 144 µs | 0.62% | 0 |

- **`DuplicateOutput1` succeeded on every monitor, including the Intel-driven panel.** The hybrid-GPU failure that [KB3019314](https://learn.microsoft.com/en-us/troubleshoot/windows-client/shell-experience/error-when-dda-capable-app-is-against-gpu) describes did not happen here.
- **Capture is cheap.** It used under 1.3% of one core per monitor, and handling a frame (reading the rects and releasing it) took under 160 µs at p95.
- **Pointer-only** is the share of all updates that were only mouse movement. **Capture CPU** is the capture thread's CPU time as a share of wall time, so 100% would be one full core.

## Idle, 2 minutes, 2026-11-03

No mouse or keyboard input for the whole run.

| Monitor | GPU | Frames/s | Pointer-only | Dirty area p50 | Dirty area p95 | Move rects/s | Handle p95 | Capture CPU | Access lost |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `DISPLAY5` (2560x1440, primary) | NVIDIA RTX A2000 | 61.7 | 0% | 28.98% | 28.98% | 0.0 | 190 µs | 0.95% | 0 |
| `DISPLAY6` (2560x1440, left) | NVIDIA RTX A2000 | 1.5 | 3% | 0.01% | 0.28% | 0.0 | 164 µs | 0.34% | 0 |
| `DISPLAY1` (2560x1600, laptop) | Intel Iris Xe | 3.4 | 20% | 0.00% | 0.06% | 0.0 | 142 µs | 0.18% | 0 |

**An idle desktop is not still.**

- **Primary:** one window kept animating at the full refresh rate. The rect (17, 39)–(991, 1136), 974×1097 px, was dirty in 4,474 frames, along with a 293×8 px strip inside it. That is about 29% of the primary, redrawn ~60 times a second for the whole run. It was most likely an app showing a progress animation; the recorder ran while Claude Code was waiting on it.
- **Laptop panel:** a 3×29 px rect at (710, 1383) changed 225 times in 120 s, about every 0.53 s. That matches a blinking text caret.
- **Left monitor:** an 18×18 px rect near the bottom edge changed 65 times, probably an animated tray or taskbar icon.
- **Cost with nothing happening:** capture took 0.18–0.34% of a core on the two quiet monitors. That is the 100 ms acquire timeout waking up, plus the caret and icon. The brief's target is near zero.

**What this changes in the brief.** The background loop says to "re-detect the dirty tiles once the screen has been still for about 150 ms". On this machine, at idle, the primary would never be still, so its tiles would never be re-detected.

- **Stillness has to be tracked per tile, not per screen.** The tiles under the animating window get marked hot and are skipped (detected only on demand). Every other tile on that monitor goes still after 150 ms as usual.
- **Tiny repeating rects need a floor.** Without one, a blinking caret re-triggers detection of its tile every half second. Two options:
  - ignore dirty rects below a few hundred pixels for re-detection, or
  - rate-limit each tile, for example to at most one re-detection per second.

  This is to tune in M2 with `hootkey-bench`.

## Mixed use, 2 minutes, 2026-11-02

This run was labelled `idle`, but the machine was in normal use during it, so it is a sample of mixed use rather than idle.

| Monitor | GPU | Frames/s | Pointer-only | Dirty area p50 | Dirty area p95 | Move rects/s | Handle p95 | Capture CPU | Access lost |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `DISPLAY5` (2560x1440, primary) | NVIDIA RTX A2000 | 12.5 | 70% | 1.91% | 96.67% | 0.0 | 196 µs | 0.59% | 0 |
| `DISPLAY6` (2560x1440, left) | NVIDIA RTX A2000 | 2.7 | 43% | 0.04% | 3.67% | 0.0 | 139 µs | 0.08% | 0 |
| `DISPLAY1` (2560x1600, laptop) | Intel Iris Xe | 28.3 | 13% | 29.56% | 29.56% | 0.0 | 140 µs | 0.64% | 0 |

What the rects show:

- **Zero move rects in 2 minutes, on any monitor.** Every change came as dirty rects. If the `dragging` and `scrolling` runs confirm this, move-rect handling can be dropped, and the per-row hash scroll detection from the brief becomes the only way to reuse detections after a scroll.
- **The laptop panel had a constant animation.** The same 1319×918 px rect, (762, 302)–(2081, 1220), was dirty in 1,645 of 3,397 frames, and a 28×28 px rect inside it in 1,345 more. That is about 14 redraws a second for the whole run. This is the "tile changes on almost every frame" case: the background loop must skip it and detect it only on demand, or it would re-run detection 14 times a second.
- **On the primary, the taskbar strip** (the bottom 48 px) was the most common single dirty rect, at 236 frames. The rest of the screen above it was redrawn whole 144 times, most likely window switches.
- **Typical dirty rects are small.** The median single rect was 19,240 px on the primary (about 139×139), 90 px on the left monitor, and 45,360 px on the laptop. Most frames touch one or two 256 px tiles.
- **Capture stays cheap under real use:** under 0.7% of a core per monitor, and under 200 µs to handle a frame at p95.

## Optional extra check

The driven desktop switch covers how the backend recovers. The real events can be checked any time, by hand, because they need your password, your consent or a system setting. Start the recorder from `D:\private\hootkey`, and during its 2 minutes:
1. Lock and unlock (Win+L).
2. Run something that raises a UAC prompt, and cancel it.
3. Change `DISPLAY1` scale from 150% to 125% and back. This is the only true display mode change; the others are desktop switches.

```powershell
.\out\windows\capture-dirty-rects.exe record --label recovery --seconds 120
```

The Windows.Graphics.Capture comparison was not built. Desktop Duplication works across both GPUs and recovers in under 0.2 s. The move rects that Desktop Duplication offers and Windows.Graphics.Capture lacks never appeared, so on that point the two backends would be equal anyway.
