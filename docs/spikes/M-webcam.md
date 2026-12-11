# Spike M: the camera on Windows

Status, 2026-12-10: done. This is M4's step 1 in [M4.md](../plans/M4.md). The decision is D-063:
- Hootkey reads the C920 through Media Foundation's source reader, with exclusive use.
- It asks for 640×480 YUY2 at 10 fps.
- It didn't disturb a call that was already running: Chrome and the Camera app, n = 1 each. Both read the camera exclusively. A call app that reads in shared mode would lose its video, as the spike's shared reader did; none was tried. And a call that starts while Hootkey reads can't have the camera, so you pause Hootkey from the tray first.

The tool is `spikes/webcam`, run as `out\windows\webcam.exe devices|stream|probe|bench|pair|serve` from the repository's root. It was built in the devcontainer with `bash scripts/win-build.sh --release --manifest-path spikes/webcam/Cargo.toml`, which puts the exe in `out/windows/`. A native `cargo build --release --manifest-path spikes/webcam/Cargo.toml` on Windows builds it too; copy the exe there from the target folder.
- **Three ways to read the camera, four backends:**
  - `nokhwa`: nokhwa 0.10.11 with its Media Foundation backend, as its README shows: an exact format, `open_stream`, then `frame_raw` per frame.
  - `mf`: Media Foundation through our `windows` crate (0.62.2): the device's activation object, its media source, and a synchronous source reader with converters off.
  - `winrt-exclusive` and `winrt-shared`: WinRT's `MediaCapture` with a `MediaFrameReader`, with exclusive control or shared read-only, and memory on the CPU. In shared mode the format can't be set, so the reader is asked for NV12 at our size and converts what the camera sends.
- **Each run is a process of its own,** as an app would be. A reader thread opens the camera, reads, and closes it. Frames are kept at 10 a second by time. Each kept frame is converted to grey (the luma plane), every 10th to RGB as well, and then dropped.
- **Cycles** are counted as `scripts/idle-run.ps1` counts them: the process's cycle counter over a steady window, as a share of one core at the counter's rate (2.67 GHz here, the TSC's). Windows' camera service, FrameServer, runs in its own svchost, which can't be opened without elevation. Its cycles come from the system's process list instead (`SystemProcessInformation`), which any user may read.
- **Another app** is a probe: a fresh process of the spike that opens the C920 through Media Foundation and retries every 50 ms until it gets a frame.
- **Two readers at once:** `pair` starts one process reading. 2 s after its first frame, a second process opens the camera. It reads as `stream` does, with a 4 s window that starts 2 s after its first frame, or 5 s after its open if no frame comes. So it ran 7–7.8 s when it got frames (n = 4), 9.6–10.7 s when it opened but got none (n = 9), and 0.5 s when its open failed (n = 6). `pair` counts the first's frames while the second runs, and for at least 3 s after. Each count runs between two of the first's status lines, which come every 0.5 s, so a window can be up to 1 s longer.
- **Real apps:** `apps-check.ps1` runs the spike against the Windows Camera app and against a page in Chrome, in both orders. `apps-camera.ps1` runs the Camera app's cases again, each with the app on the C920.
  - The page is served by `webcam serve` on 127.0.0.1. It opens the C920 with `getUserMedia`, as a video call in the browser would, and counts frames with `MediaStreamTrackProcessor`. It shows no video.
  - Chrome is a separate instance with a throwaway profile in %TEMP%. It's started with `--use-fake-ui-for-media-stream`, so it doesn't ask for the camera. Chrome showed its warning bar for an unsupported command-line flag, but the flag worked: every page opened the camera with no one clicking.
  - Whether the Camera app holds the C920 is read with a probe that doesn't retry. Whether its video flows is read from FrameServer's cycles. Which camera it will open is read from the USB vendor ID in its settings file.
- **Privacy:** frames stay in memory and are dropped after the conversions. The logs, in `spikes/webcam/logs/` (git-ignored), hold times, counts, sizes, cycles, formats and error codes, with the error messages Windows and the browser give for them, such as "Could not start video source". The Camera app shows its own preview while it's open; nothing of ours sees it.

The machine: an i7-12700H, Windows 11 Enterprise 26H2 (build 26300), the C920 on USB. Hootkey's held build ran throughout; it doesn't use the camera.

## The cameras

Media Foundation lists 2 video capture devices: the laptop's Integrated Camera and the "HD Pro Webcam C920". The C920 is found by its name, although Windows lists it under "Image", not "Camera". nokhwa finds the same two, with the C920 at index 1. WinRT lists 4 frame source groups: the two cameras, the Integrated IR Camera, and a "Lenovo Camera Group" with the laptop's colour and IR sources.

**The C920's formats,** as Media Foundation lists them:
- **YUY2,** the camera's own uncompressed format, at 19 sizes. Both sizes we want have 30, 24, 20, 15, 10, 7.5 and 5 fps: 320×240 and 640×480. So 10 fps can be asked for, and no frames need to be dropped. YUY2 goes down to 10 fps at 1280×720 and 5 fps at 1920×1080.
- **MJPG and H264** at 17 sizes from 160×90 to 1920×1080, all at 30 fps down to 5.
- **NV12** at the same 17 sizes and rates. These are most likely decoded from MJPG by Windows, not sent by the camera; not checked.

## The runs

The first four on 2026-12-09 with the user at the machine, not in front of the camera. The app runs on 2026-12-10, hands-off.

| Run | When | What |
| --- | --- | --- |
| Trial | 12-09 16:11–16:14 | Each backend once at 640×480, 3–4 s; then `bench` for MF and shared mode, 1 run |
| Bench | 12-09 16:15–16:28 | `bench`: 4 backends × 2 sizes × 3 runs, interleaved. Each run: open, 2 s to settle, 15 s steady, close; 1 s later a second open in the same process for 3 s; then the probe |
| Pair 1 | 12-09 16:30–16:31 | `pair`: one backend reads, a second process opens with another, all 16 orders once, 640×480 |
| Pair 2 | 12-09 16:33 | The 3 orders where an exclusive reader is joined by shared mode, again |
| Apps | 12-10 09:37–09:42 | `apps-check.ps1`: each backend with the Camera app and Chrome, in both orders, 640×480 |
| Camera app | 12-10 09:54–09:58 | `apps-camera.ps1`: the app first with each backend; then the spike first in shared mode and with MF |

## Opening

From the start of the open to the first frame, ms. "Cold" is the first open in a fresh process; "warm" is a second open in the same process, 1 s after closing. p50 over the 3 bench runs, with the range:

| Backend | 320×240 cold | warm | 640×480 cold | warm |
| --- | --- | --- | --- | --- |
| nokhwa | 694 (692–734) | 619 (619–680) | 577 (576–612) | 573 (570–645) |
| mf | 689 (656–693) | 683 (682–690) | 608 (581–610) | 598 (597–632) |
| winrt-exclusive | 706 (704–762) | 709 (678–729) | 651 (624–655) | 599 (596–625) |
| winrt-shared | 497 (476–504) | 442 (437–514) | 469 (467–469) | 440 (436–486) |

- **Most of it is the camera starting.** Media Foundation has the source and the reader in 42–47 ms (79 ms once); the first frame comes 530–650 ms later. WinRT takes 37–74 ms to find the source group, 40–66 ms to initialise, and about 225 ms for the reader to start; the first frame comes 310–390 ms after that with exclusive control, and 150–180 ms in shared mode.
- **Shared mode was 110–210 ms faster** at p50, and faster in all 6 of its cold bench opens. It sets no format. Why that's faster wasn't looked into.
- **Once, shared mode took 2.5 s:** its first open of the day, in the trial, where the reader's start took 2.28 s. n = 1 in 8 shared cold opens.
- So the toggle's first estimate within 3 s (M4's done table) has about 2.3 s left for faces and pose after the camera's 0.5–0.7 s.

## Closing, and another app opening

| Backend | Close, ms (n = 6 per size) | Where the time goes |
| --- | --- | --- |
| nokhwa | 338–381, 647 once | dropping the `Camera` |
| mf | 343–375 | releasing the source reader, which shuts the source down itself |
| winrt-exclusive | 550–584 | stopping the reader, 335–369; closing `MediaCapture`, about 210 |
| winrt-shared | 540–564, 349 once | the same |

- **Close starts with the frame in flight.** A read blocks until the next frame, so closing began 2–109 ms after it was asked for, at 10 fps.
- **Another app got the camera at once.** In all 24 bench runs, the probe opened the C920 at its first attempt, with no error, and had its first frame 582–712 ms after the spike's close returned. That is a cold open's own time, so the camera was free when close returned.
- So from "off" to free takes at most about 0.7 s for WinRT and 0.5 s for Media Foundation, within the toggle's 1 s. Whether the C920's light goes off as quickly was not looked at.

## Cost

Steady 15 s windows at 10 fps kept, % of one core, p50 over the 3 bench runs (range). Our process includes grey for every frame, RGB for every 10th, and a status line a second. FrameServer is Windows' camera service:

| Backend | 320×240, ours | FrameServer | 640×480, ours | FrameServer |
| --- | --- | --- | --- | --- |
| nokhwa | 0.49 (0.42–0.67) | 0.43 (0.39–0.57) | 0.93 (0.92–1.07) | 0.41 (0.39–0.45) |
| mf | 0.39 (0.37–0.58) | 0.40 (0.38–0.49) | 0.69 (0.68–0.80) | 0.39 (0.38–0.42) |
| winrt-exclusive | 0.55 (0.54–0.61) | 0.38 (0.36–0.40) | 0.74 (0.65–0.79) | 0.41 (0.37–0.42) |
| winrt-shared | 1.84 (1.81–1.86) | 0.60 (0.58–0.60) | 1.80 (1.61–1.88) | 0.62 (0.57–0.63) |

FrameServer took 0.017% of a core with no camera open.

- **The camera at 10 fps costs about 0.4% in FrameServer and 0.4–0.7% in a Media Foundation reader,** under the 3% that M4 allows Hootkey, before any face model.
- **640×480 costs 0.2–0.45 points more than 320×240** in our process, for the larger frames and conversions; shared mode costs the same at both. FrameServer costs the same at both.
- **nokhwa costs 0.1–0.25 points more than Media Foundation** on the same reader: it copies each frame into a new `Vec`.
- **Shared mode costs 2–5 times as much,** and 0.2 points more in FrameServer. The camera kept its own format, YUY2 640×480 at 30 fps, and the reader converted every frame to NV12 at our size, a third of which were then dropped.
- **The C920 sent 15.6 fps when asked for 30,** in shared mode, with gaps of 64 ms at p50 and 80 ms at p95; most likely its auto-exposure in this room's light, not checked. Asked for 10, it sent 10: gaps of 96 ms at p50, 112 ms at p95 and 117 ms at most, in every run.
- No run had a read error or a frame too short for its format.

**Conversions,** ms per frame, the p50 of each run (n = 174–187 grey and 18–19 RGB per run):

| | 320×240 | 640×480 |
| --- | --- | --- |
| YUY2 to grey | 0.03 | 0.10–0.13 (p95 up to 0.23) |
| NV12 to grey (shared mode) | 0.007 | 0.025 |
| To RGB | 0.17–0.25 (p95 up to 0.62) | 0.68–0.89 (p95 up to 1.83) |

RGB at 640×480 for every frame would add about 0.7 points at 10 fps. Grey is a copy of the luma.

## Two readers at once

`pair` at 640×480. n = 1 per order, and 2 for the 3 orders where an exclusive reader is joined by shared mode.

| The first reads with | The second opens with | The second | The first |
| --- | --- | --- | --- |
| Any exclusive (9 orders) | Any exclusive | Opens without an error, but gets no frame. Media Foundation's read fails with 0xC00D3704 (`MF_E_HW_MFT_FAILED_START_STREAMING`), nokhwa reports the same, and `MediaCapture` raises `Failed` with it | Undisturbed: 100–110 frames while the second ran, about 10 s, and 35 in the 3.5 s after |
| Any exclusive (3 orders, twice) | Shared | Its initialize fails with 0x80070020, a sharing violation | **Its stream stops:** 1–2 frames, then none, and none after. Media Foundation and nokhwa hung in a read, and their close hadn't returned 10 s later (4 of 4). `MediaCapture` got `Failed` with 0xC00D3E85, `MF_E_SHUTDOWN` (2 of 2) |
| Shared (3 orders) | Any exclusive | Gets the camera: first frame in 922–935 ms, against 577–651 ms at p50 for a free camera, then 62–67 frames | Gets `Failed` with 0xC00D3EA2 (`MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED`), and no frames, even after the second closes |
| Shared | Shared | Streams: first frame in 145 ms | Undisturbed |

The first reader was never told that a second one had tried, in any order.

## Real apps

### Chrome

A page calling `getUserMedia` stands in for a video call in the browser. n = 1 per backend and order, 640×480.

| Order | Exclusive: nokhwa, Media Foundation, `MediaCapture` | Shared mode |
| --- | --- | --- |
| The spike first, then the page | The page fails at once with `NotReadableError`, "Could not start video source", 0.25–0.37 s after asking. The spike isn't told and keeps 10 fps: 55–70 frames while the page was open, 35 in the 3.5 s after | The page gets the camera, opening in 985 ms against 663–738 ms for a free camera. The spike gets `Failed` with 0xC00D3EA2: 13 frames in the page's 6 s, then none in the 3.5 s after it closed |
| The page first, then the spike | The spike opens but reads nothing: 0xC00D3704 on every read, or `MediaCapture`'s `Failed`. The page is undisturbed: 210 frames in 14 s, its usual 15 fps | The spike's open fails with 0x80070020, and **the page's video stops:** 2 more frames, then none in the 1.5 s it was watched. The page was still told its track was live and not muted |

The C920 sent the page 15 fps when asked for 30, as in shared mode above.

### The Windows Camera app

In the apps run, the app found the C920 busy in the first case and switched to the laptop's built-in camera. It stayed on it for the rest of the run. In every later case the C920 was free while the app was open, and afterwards the app's settings named the built-in camera. So those cases are left out. Before the run, a probe had shown the app holding the C920.

`apps-camera.ps1` runs the cases again. Before each one it checks that the app's saved camera is the C920. With the app first, it also checks that the app holds the C920 before the spike opens. n = 1 per case, 640×480:

| Case | What happened |
| --- | --- |
| The app first, then the spike exclusive: nokhwa, Media Foundation, `MediaCapture` | The spike opens but reads nothing (0xC00D3704). The app is undisturbed: FrameServer used 4.0–5.9% of a core before, 5.1–5.8% after, and the app still held the C920 |
| The app first, then the spike in shared mode | The spike's open fails with 0x80070020, and **the app's video stops:** FrameServer falls from 5.9% to 0.14% in the 3 s after, and to 0.03% 8–11 s after. The C920 was then free. The app showed no error code |
| The spike first in shared mode, then the app | The app takes the C920. The spike gets `Failed` with 0xC00D3EA2: 15 frames in the app's 14.5 s, none in the 4 s after it closed |
| The spike first with Media Foundation, then the app | The spike keeps 10 fps: 145 frames in 14.4 s. The app switches to the built-in camera, shows no error, and keeps it as its camera |

- The app's own preview of the C920 costs FrameServer 4–6% of a core, against 0.4–0.8% for the spike's stream. Its format wasn't looked at.
- Windows keeps a record of which apps used a camera, under `CapabilityAccessManager\ConsentStore`. On this machine it hasn't changed in months: no app has an entry from this week, and the spike none at all. So it isn't used here.
- The last case left the Camera app on the built-in camera.

## What this means for Hootkey

- **Exclusive use blocks a call that starts later, and Hootkey can't tell.** No API told the spike that another app had tried. A call in the browser shows "camera in use". An app like the Camera app quietly uses another camera.
- **Exclusive use didn't break a call that was running.** Hootkey's open succeeds, but its first read fails with 0xC00D3704, and the call keeps its frames. That held for Chrome and the Camera app (n = 1 each) and for the spike's own exclusive readers. So Hootkey can open, see that the camera is busy, and try again later, without harm to those.
- **But a call that reads in shared mode would lose its video.** When the spike's shared reader was first, an exclusive open took the camera from it (0xC00D3EA2), and there was no busy read to back off on. Chrome and the Camera app read exclusively: a shared open after them failed with 0x80070020. Whether any call app reads in shared mode wasn't tested.
- **Shared mode lets calls win, but opening it second stops the other app's video.** That happened every time it was tried: the spike's 3 exclusive readers (n = 2 each), Chrome and the Camera app (n = 1 each). Neither app showed an error. A busy check first, with a Media Foundation open, narrows the danger to the time between the check and the shared open, but can't close it. Shared mode also costs 1.8% of a core against 0.7%, and can't choose the camera's format or rate.
- So D-063 takes Media Foundation with exclusive use, and the tray pause for calls.

## Not measured

- **Unplugging** the C920 while it's read, and plugging it in again.
- **Other call apps:** Teams, Zoom, Slack. Only Chrome and the Camera app were tried. One that reads in shared mode would lose its video when Hootkey opens.
- **Whether Chrome's video comes back** after a shared open stopped it: it was watched for 1.5 s. The Camera app's hadn't come back 8–11 s later.
- **A way to see a call coming** while Hootkey holds the camera. None of the APIs gave one. The microphone's audio sessions are one idea; not tried.
- **Shared mode with the camera in another format,** for example left at 1920×1080 by a call. It was measured only with the C920 at its default, YUY2 640×480 at 30 fps.
- **The C920's light:** whether it goes off within the toggle's 1 s.
- **The face model's needs:** whether 320×240 would do. That's Spike N's.
- **Sleep, resume and a locked session** with the camera open.
