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

## Scenario runs (to do)

Run each one from `D:\private\hootkey` in PowerShell, doing what the scenario says for the whole run. Logs land in `spikes\capture-dirty-rects\logs\`; they are git-ignored and contain rect geometry only, never pixels.

```powershell
.\out\windows\capture-dirty-rects.exe record --label idle --seconds 120
```

| Label | What to do during the run |
| --- | --- |
| `idle` | Nothing. Hands off the mouse and keyboard. |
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
