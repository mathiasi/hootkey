# Spike G: pixels on demand

Status, 2026-12-01: done. The decision is D-034:
- Capture keeps a shadow copy of each monitor.
- Each monitor gets a capture device of its own.
- Tiles are read through a shared texture, on a device no capture thread waits on.

Reading one tile then takes about 1 ms. Reading without a shadow copy has to wait for the next frame, which on a still screen never comes. The shadow copy costs 0.17–0.40 ms of GPU time per frame while scrolling, and its capture thread uses up to 0.9 points more of a core. Opening a duplication gives its first image in 8–16 ms if the device is kept, so capture can close for full-screen apps.

Left open: the extra NVIDIA devices don't fit under the idle bar without savings elsewhere (below). This is M2's step 4 in [PLAN.md](../PLAN.md).

The tool is `spikes/shadow-copy`, run as `out\windows\shadow-copy.exe run|reads|scroll|case|open|pair` from the repository's root:
- Capture works as the backend would. A thread waits in `AcquireNextFrame` with a 1 s timeout. For each frame, it copies the dirty rects into the shadow, with move rects counted at both ends, and then releases the frame.
- Tiles are those of `hootkey-tilecache`: 256 logical px with 32 px overlap. That makes 84 tiles on a 2560×1440 monitor at 100%, and 40 tiles on the panel at 150%.
- A read asks for 1, 4 or 16 tiles nearest a random point, all tiles, or the whole frame. It copies them into staging, maps it, and copies the rows into memory.
- Its logs, in `spikes/shadow-copy/logs/` (git-ignored), hold counts, sizes, times and executable names only. Pixels read stay in memory and are dropped.

The machine:
- `DISPLAY5`: the primary, 2560×1440, on the NVIDIA RTX A2000 Laptop GPU (driver 32.0.15.9647).
- `DISPLAY6`: the left monitor, 2560×1440, on the same NVIDIA GPU.
- `DISPLAY1`: the laptop panel, 2560×1600 at 150%, on Intel Iris Xe (driver 32.0.101.7085).

Hootkey's own dev build ran throughout, as a separate process with its overlay up.

## The runs

All on 2026-12-01, hands-off, approved by the user.

| Run | When | What | Usable |
| --- | --- | --- | --- |
| Quick | 12:15 | Reads by all three readers on each monitor, n = 2 per size; 3 opens per monitor | Yes |
| Full | 14:25–14:41 | Device cases, reads, scrolling, opens | Device cases and the left monitor's reads only |
| Rerun | 16:29–16:35 | Reads, scrolling and opens again, without the shared reader | Yes |
| Pair | 16:40 | Two monitors on one capture device | Yes |

**The full run was cut short by standby.** The display turns off after 5 minutes without input on AC power, and here that means Modern Standby. The spike didn't ask Windows to keep the display on, so at 14:30:40, 5 minutes into the run, the machine went into standby (Windows logged "Idle Timeout"). Mouse input woke it at 14:30:51. After that, the laptop panel refused duplication with `E_ACCESSDENIED`, and from about 14:35 no monitor gave frames. The left monitor's reads ran from about 14:31 to 14:34, with frames, and count. The spike now asks Windows to keep the display on while it runs (`SetThreadExecutionState`), as `scripts/idle-run.ps1` does. That changes no setting.

**The screens weren't still in the rerun.** With nobody at the machine:
- The primary had 38 frames a second with an image, 0.42 Mpx dirty at p50.
- The left monitor had 35, with 0.01 Mpx dirty.
- The panel had 5.5, with 0.31 Mpx dirty.

This was most likely the Claude app, which animates while a run is going. In the full run, the left monitor was still: 2 frames in 26 s.

## Who reads

A capture thread spends nearly all its time inside `AcquireNextFrame`, which can't be cancelled. So another thread has to read.

### On the capture device: no

**`AcquireNextFrame` holds the device's lock (`ID3D11Multithread`) for as long as it waits.** A reader on the same device, with multithread protection on, waits for that lock. It waits again for each call it makes, and the capture thread takes the lock back as soon as its wait ends.

| Monitor | Reads | Time per read |
| --- | --- | --- |
| Panel and left monitor (quick run), left monitor (full run) | 32 | 1.9–24 s, 6.9 s at p50 |
| Primary, busy (quick run) | 11 | 6–195 ms |

Any size of read was affected. For the same reason, capture can't run on the overlay's devices: the overlay's drawing would wait up to 1 s.

### On another device, through a shared texture: yes

The shadow is a texture on the capture device that is shared with a keyed mutex (`D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX`). The reader opens it by its handle on its own device. It takes the keyed mutex only to queue the copy into its staging texture, then releases it and maps the staging texture. The capture thread takes the mutex for its own copy. Neither waits long:
- The reader waited at most 0.39 ms at p95, on every monitor.
- The capture thread waited 42–52 µs at p95 on NVIDIA and 128–224 µs on Intel, 1.4 ms at most.

**Reads on a still screen**, with the reader on a device of its own, n = 20 per size, ms p50 / p95 / max:

| Monitor | 1 tile | 4 tiles | 16 tiles | All tiles | Whole frame |
| --- | --- | --- | --- | --- | --- |
| Primary, NVIDIA (rerun) | 1.00 / 2.46 / 3.52 | 1.04 / 5.62 / 11.19 | 2.50 / 7.90 / 10.49 | 9.76 / 31.44 / 34.99 | 6.49 / 18.38 / 23.87 |
| Left, NVIDIA (rerun) | 1.15 / 3.95 / 4.49 | 1.52 / 4.75 / 6.02 | 4.35 / 8.34 / 8.85 | 18.22 / 25.31 / 26.53 | 11.12 / 17.78 / 17.81 |
| Left, NVIDIA, still (full run) | 1.06 / 3.35 / 3.78 | 1.61 / 3.91 / 4.44 | 3.78 / 7.65 / 8.12 | 16.93 / 23.69 / 23.83 | 12.32 / 15.19 / 15.37 |
| Panel, Intel (rerun) | 0.88 / 1.09 / 1.14 | 1.38 / 1.58 / 2.71 | 3.23 / 3.58 / 3.63 | 7.38 / 8.45 / 11.72 | 4.49 / 4.90 / 5.00 |

**Reads while scrolling**, on Spike B's page, with a read every 250–400 ms, n = 15–16 per size, ms p50 / p95:

| Monitor | 1 tile | 4 tiles | 16 tiles | All tiles |
| --- | --- | --- | --- | --- |
| Left, NVIDIA | 0.61 / 4.68 | 0.90 / 5.83 | 2.37 / 5.85 | 11.00 / 17.10 |
| Panel, Intel | 0.68 / 3.33 | 1.11 / 4.09 | 3.02 / 7.31 | 6.82 / 14.46 |

What the tables show:
- **A read has a fixed cost of about 1 ms**, as Spike B found (0.5–2 ms). Most of it is the copy to staging and the wait for the map.
- **16 tiles always took under 10.5 ms**, the most at any percentile.
- **All tiles cost more than the whole frame**, because the tiles overlap: 22.0 MB against 14.7 MB on a 2560×1440 monitor. When most tiles are wanted, the whole frame should be read and cut on the CPU.
- **A read after 2.5 s without one** (16 tiles, n = 3 per monitor) took 3.3–3.9 ms at p50, 7.8 ms at most, about as fast as the other 16-tile reads.
- **Large reads on the left monitor took about twice as long as on the primary**, on the same GPU. All tiles took 18.2 ms against 9.8 ms at p50, and nearly all of the difference is the copy to staging (16.0 against 7.5 ms). On the same monitor while scrolling, it took 11.0 ms. The GPU may run slower when little is happening, but this wasn't measured.
- **Reads didn't slow capture.** While scrolling, capture got 60.0–63.2 frames a second with reads and without.

### Without a shadow copy

The capture thread can only read a frame it holds, so a read is served from the next frame, before that frame is released.

| Screen | Wait for the read, p50 | n |
| --- | --- | --- |
| Still (left monitor in the full run; left monitor and panel in the quick run) | None of the reads was served within 1.5 s | 14 |
| 5 frames a second (panel, rerun) | 0.78 s, 0.90 s at most | 10 |
| 35–63 frames a second (rerun, still and scrolling) | 10–22 ms, 134 ms at most | 138 |

Without a shadow copy, a still screen can't be read at all. Tiles are read once they settle, so that is the case that matters most.

## What the shadow copy costs

Spike B's scrolling page on 80% × 85% of the monitor: about 61 frames a second with an image, 2.4 Mpx dirty per frame on the left monitor and 2.6 Mpx on the panel. Each setup ran for 20 s without reads:

| Monitor | Capture thread, with shadow / without | Process, with / without | Frame handling p50, with / without | Shadow copy on the GPU per frame, p50 / p95 |
| --- | --- | --- | --- | --- |
| Left, NVIDIA | 1.12 / 0.76% of a core | 2.20 / 1.55% | 134 / 66 µs | 0.17 / 0.24 ms |
| Panel, Intel | 1.93 / 1.00% | 2.74 / 1.39% | 222 / 64 µs | 0.40 / 0.59 ms |

- The shadow copy costs the capture thread 0.35–0.93 points of a core at 60 frames a second. On the GPU it takes about 1% of the NVIDIA GPU's time and about 2.5% of the Intel GPU's.
- The process figures include the reader's device, which is idle here.
- On a still screen, the shadow copy costs nothing: there is one copy per frame with an image.
- With reads every 250–400 ms, the shadow's capture thread cost the same: 1.11% and 2.10%. Without a shadow copy, the capture thread does the reads itself, and its cost rose to 2.8% and 2.6%.
- **Video memory wasn't measured.** The shadows are 14.7 MB per 2560×1440 monitor and 16.4 MB for the panel, 46 MB for all three. In this spike, each reader also had a staging texture of the same size. The backend could use a smaller one for tiles.

## Devices

### Two monitors can't share a capture device

Each monitor has its own capture thread. If the two NVIDIA monitors share one capture device, each thread's wait holds the lock the other one needs.

`pair` ran two capture threads, one per NVIDIA monitor, 15 s per setup. A 320×180 window of ours, which never takes focus, presented at every vsync in the middle of the "busy" monitor. The other monitor was left as it was.

"Late" runs from a frame's `LastPresentTime` to `AcquireNextFrame` returning it. "Gap" is the time between frames with an image, which is how stale the shadow can get.

| Busy | Devices | Monitor | Frames with an image | Late, ms p50 / p95 / max | Gap, ms p50 / p95 / max |
| --- | --- | --- | --- | --- | --- |
| Primary | one shared | Primary (busy) | 381 | 0.11 / 11.71 / 121.58 | 12.30 / 102.88 / 2006.21 |
| | | Left | 386 | 0.10 / 11.76 / 127.09 | 17.99 / 76.52 / 1963.51 |
| | one each | Primary (busy) | 1,364 | 0.08 / 0.17 / 6.35 | 11.53 / 18.68 / 19.44 |
| | | Left | 497 | 0.09 / 0.17 / 0.44 | 17.95 / 23.94 / 1938.77 |
| Left | one shared | Left (busy) | 735 | 0.11 / 10.15 / 81.34 | 12.79 / 66.58 / 246.61 |
| | | Primary | 340 | 0.11 / 29.57 / 154.42 | 33.38 / 139.90 / 273.36 |
| | one each | Left (busy) | 1,121 | 0.09 / 0.17 / 0.36 | 12.63 / 18.65 / 19.36 |
| | | Primary | 459 | 0.08 / 0.18 / 0.29 | 33.37 / 34.07 / 50.27 |

- **On a shared device, the busy monitor got 72% and 34% fewer frames.** Its shadow went up to 2.0 s without an update: the other monitor's thread waited out its full 1 s timeout three times in that setup. With a device each, the busy monitor's gaps stayed under 19.4 ms.
- Frames are not lost, since dirty rects accumulate until the next acquire. But a read in a gap gets a stale shadow.
- The other monitor wasn't still: it updated about 30 times a second most of the time, most likely the Claude app again. A still one would hold the lock for 1 s at a time.
- **So capture needs a device per monitor.** This replaces D-010's "one D3D11 device per adapter".

### Devices and driver threads on a still screen

These cases ran in the full run before the standby, 30 s each after 5 s to settle, n = 1 per case. Capture had one device per GPU in these cases, which the pair test has since ruled out.

| Case | Devices, NVIDIA + Intel | NVIDIA driver threads waking ~64/s | NVIDIA driver, % of a core | Process, % of a core |
| --- | --- | --- | --- | --- |
| Overlay as today, one device per monitor | 2 + 1 | 2 | 0.079 | 0.078 |
| Capture on the overlay's devices | 2 + 1 | 2 | 0.100 | 0.144 |
| Capture on a device per GPU, reader on the overlay's | 3 + 2 | 3 | 0.108 | 0.141 |
| Overlay on one device per GPU | 1 + 1 | 1 | 0.045 | 0.049 |
| Overlay on one device per GPU, capture on a device per GPU, reader on the overlay's | 2 + 2 | 2 | 0.082 | 0.117 |

- **Each NVIDIA device adds one driver thread waking about 64 times a second.** A duplication on an existing device adds none. Intel's driver had no waking thread in any case.
- By these single samples, each NVIDIA device costs about 0.03% of a core. Step 1 saw single runs differ by about 2×, so the counts are solid and the percentages aren't.
- Capture's own three threads, each waking about once a second on a still screen, took 0.02–0.04% of a core.

**What it means for the idle bar.** With capture on a device per monitor and the reader on the overlay's devices, the NVIDIA GPU has four devices: the overlay's two and capture's two. That is two more waking threads than today, about 0.06 points by these samples. Step 1's baseline left 0.028 points. None of these options was measured:
- The overlay could move to one device per GPU, which saves one device. In the cases above, that saved 0.03 points.
- Capture could close its devices after a while with no input and no change, and open them again at the next input. That takes about 120 ms on NVIDIA, and the first image is all dirty (Spike B), so every tile is hashed again.
- Accessibility could list windows less often while nothing happens. The listing every 2 s takes 20–26 ms a minute (step 1).

## Opening a duplication

On each monitor: 15 opens on the desktop, then 15 under a full-screen window of ours. That window is borderless and topmost, uses a flip-model swap chain, and presents a slowly changing grey at every vsync. It runs in a process of its own, as a game would. The device already existed, as it would if capture closed for a full-screen app and opened again at the hotkey. Rerun, n = 15 per row, ms p50 / p95 / max:

| Monitor | In front | `DuplicateOutput1` | First frame | First image |
| --- | --- | --- | --- | --- |
| Primary, NVIDIA | Desktop | 0.73 / 1.40 / 1.40 | 0.96 / 1.57 / 1.57 | 9.04 / 15.37 / 15.37 |
| | Full-screen app | 0.75 / 8.79 / 8.79 | 1.04 / 8.97 / 8.97 | 8.14 / 15.60 / 15.60 |
| Left, NVIDIA | Desktop | 0.73 / 1.23 / 1.23 | 0.92 / 1.63 / 1.63 | 8.32 / 9.38 / 9.38 |
| | Full-screen app | 0.86 / 4.65 / 4.65 | 1.09 / 4.84 / 4.84 | 8.53 / 13.51 / 13.51 |
| Panel, Intel | Desktop | 0.82 / 1.23 / 1.23 | 1.01 / 1.30 / 1.30 | 8.51 / 13.43 / 13.43 |
| | Full-screen app | 0.91 / 1.74 / 1.74 | 1.09 / 1.92 / 1.92 | 8.49 / 9.24 / 9.24 |

- **The first frame never has an image.** In all 90 opens, it had no `LastPresentTime`, no accumulated frames and no dirty rects, and the 64×64 patch in its middle was all zero. The image came with the next frame.
- **A new device takes 103–199 ms on NVIDIA** (n = 18, 110 ms at p50) and **16–18 ms on Intel** (n = 9), over all three runs.
- So, with its device kept, capture can close while a full-screen app is in front and open again at the hotkey, in about 9 ms at p50 and 16 ms at most. Without the device, NVIDIA's monitors would take about 120 ms.

## Not measured

- **Independent flip.** Whether our full-screen window ran in independent flip: PresentMon wasn't run, and Hootkey's overlay was up over it (always visible, D-011), so it was most likely composed. Whether an open duplication costs a full-screen app independent flip is still unknown, and so are a real game, a remote desktop and exclusive full-screen.
- **The image under the full-screen app.** Only the first frame's pixels were looked at, and that frame had none. So it isn't shown that the first image under the full-screen app was the app's.
- **Reads on the overlay's device while the overlay draws.** All timed reads used a reader device of the spike's own. On the overlay's device, each monitor made one read, in the device cases. It worked.
- **The idle cost of a capture device per monitor.** The device cases had one per GPU. The counts above follow from the pair test and from one waking thread per device.
- **Video memory.**
- **Scrolling on the primary**, and anything on battery.
- **Why large reads on the left monitor are slower** than on the primary.
