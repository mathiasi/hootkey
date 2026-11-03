# Spike B: capture with dirty rects

Status: Desktop Duplication works on all three monitors, across both GPUs. The scenario runs are still to do.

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

## Scenario runs (to do)

**Each scenario is a separate 2-minute run, with its own label.** Run them one after another. During each run, do only what its row says, and keep your hands off for `idle`. Run them in PowerShell from `D:\private\hootkey`, because logs are written relative to the current folder, into `spikes\capture-dirty-rects\logs\`. Logs are git-ignored and contain rect geometry only, never pixels.

```powershell
.\out\windows\capture-dirty-rects.exe record --label idle --seconds 120
```

Then the same command with `--label typing`, `--label scrolling`, and so on.

| Label | What to do during the run |
| --- | --- |
| `idle` | Nothing at all: don't touch the mouse or keyboard for the 2 minutes. If the animation on the laptop panel is something you can close, leave it running anyway; we want to see it. |
| `typing` | Type continuously in VS Code. |
| `scrolling` | Scroll a long page in Edge up and down. |
| `video` | Play a 1080p video in a window (not full screen). |
| `dragging` | Drag a window back and forth across all three monitors. |
| `recovery` | Lock and unlock (Win+L), trigger a UAC prompt, change `DISPLAY1` scale 150 → 125 → 150%. |
| `normal` | Use the machine normally, with `--seconds 1800`. |

## Still to build

- `--readback`: copy only the dirty rects to a staging texture and map them, compared with a full-frame copy.
- `--cross-adapter`: price moving a 256 px tile and a full frame from the Intel device to the NVIDIA device.
- The Windows.Graphics.Capture backend for comparison (`windows-capture` 2.0.1, dirty regions only).
