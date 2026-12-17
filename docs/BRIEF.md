# Claude Code brief: open-source keyboard hint navigation

2026-11-02 · Mathias Immerkær

## Setup

Fill in the brackets, save this brief as `docs/BRIEF.md` in an empty repo, then tell Claude Code: "Read docs/BRIEF.md and do the first task."

- **Project name:** Hootkey. The crate prefix is `hootkey-`. Check that the name is still free on crates.io and GitHub before publishing anything.
- **Primary dev machine:** Windows 11. This is the first platform we support.
- **Second platform:** macOS
- **Third platform:** Linux
- **GPU:** NVIDIA first, on Windows
- **Monitors:** 3
- **Webcam:** Logitech C920, middle screen
- **License:** GPL-3.0-or-later, with a contributor license agreement (CLA) so contributions can be relicensed later, for example for the Mac App Store or a paid edition

Claude Code: if any field above is still in brackets, ask me for it before you start.

## Goal

We are building Hootkey, an open-source, cross-platform app that lets me click anything on screen with the keyboard. I press a hotkey, a short label appears on every clickable element, I type a label, and the click happens.

**Why the name Hootkey:** it is "hotkey" plus an owl's hoot. Owls hunt mice, and they turn their whole head to look at something instead of moving their eyes. That is exactly what our webcam feature tracks, and getting rid of the mouse is the point of the app. hootkey.dev and hootkey.app were unregistered as of 2026-10-31; hootkey.com is taken.

The inspiration is [Neverclick](https://www.neverclick.com/): free, Windows-only and closed source. It finds clickable elements with an on-device computer vision engine, and its hints appear instantly even on old hardware. That speed is the bar we have to meet.

What we do differently:

1. **Open source** under GPL-3.0-or-later.
2. **Cross-platform:** Windows, macOS and Linux.
3. **Hybrid detection:** the OS accessibility APIs plus a small local vision model.
4. **Webcam monitor selection (must ship; users switch it on or off):** head-pose tracking works out which monitor I'm looking at, so hints there get the shortest labels.

Stack: Rust (stable), Tauri v2 for tray, settings and calibration UI, and ONNX Runtime through the `ort` crate for inference.

## Requirements

Speed is the top requirement: every design decision is judged against hotkey-to-hints latency.

Must have:

- **Latency:** hotkey to first painted hint under 100 ms at p95 on my primary machine; aim for under 50 ms.
- **Local and private:** fully offline, no telemetry, no network calls at runtime. Models are local files. Downloading them is a separate, explicit script.
- **Displays:** multiple monitors, HiDPI, mixed scale factors, 4K.
- **Labels:** home-row keys first. Layout-aware, so QWERTY, Dvorak, Colemak and non-English layouts all work.
- **Actions on a hint:** left click, right click, double click, move cursor. Esc cancels.
- **Elevated apps on Windows:** eventually works over apps running as administrator (see platform notes).
- **Webcam:** a required v1 feature, not a nice-to-have. For users it is opt-in: off by default, one switch in settings turns it on, and it can be paused. Frames never leave memory and are never written to disk.

Not now: scroll mode, drag, grid mode, saved hints, auto-updater, translated settings UI, Wayland (until milestone 6).

## Prior art

Study these before designing. Borrow ideas freely, but check each license before copying any code.

| Project | Platform | Approach | What to take from it |
| --- | --- | --- | --- |
| [Neverclick](https://www.neverclick.com/) | Windows | On-device computer vision, closed source | The UX and speed bar |
| hunt-n-peck | Windows | UI Automation | How to enumerate UIA elements fast |
| [Neru](https://github.com/y3owk1n/neru) | macOS | Accessibility tree + Vision OCR, MIT | Closest to our hybrid design |
| [Vimac](https://github.com/dexterleng/vimac) (now Homerow) | macOS | Accessibility API | AX traversal and hint UX |
| [miru](https://github.com/pranavkarthik10/miru) | Windows first, Rust | Face detection + landmarks give head direction, which picks the monitor; ONNX Runtime | Near-direct template for the gaze crate |
| [UI-DETR-1](https://huggingface.co/racineai/UI-DETR-1) | Model | RF-DETR-M, class-agnostic UI element detector; weights, code and data MIT | Teacher and quality baseline |
| OmniParser v2 | Model | YOLO-based icon_detect, weights under AGPL | Do not use: license |

Background on UI-DETR-1: [Hugging Face blog post](https://huggingface.co/blog/paulml/ui-detr-1).

## Architecture

One Cargo workspace. Platform code lives behind traits and `cfg(target_os)`, so every core crate compiles and tests on all three OSes with mock backends.

```text
crates/
  hootkey-core       types (Rect, Point, Monitor, Element { bounds, click_point, source, confidence }),
                     merge/dedupe, label assignment, config
  hootkey-capture    ScreenCapture trait with dirty and move rects;
                     backends: DXGI Desktop Duplication, ScreenCaptureKit, X11 (XShm + XDamage);
                     xcap as a simple baseline
  hootkey-tilecache  per-monitor tile grid in logical px, tile hashing, per-tile detection cache,
                     scroll-offset detection
  hootkey-vision     Detector trait; classical baseline; ort model runner; word-box finder
  hootkey-a11y       AccessibilityProvider trait; UIA (uiautomation), macOS AX, AT-SPI (atspi);
                     cached and event-driven
  hootkey-input      InputInjector trait (enigo) and KeyboardGrab trait (low-level hooks)
  hootkey-gaze       webcam (nokhwa), face + landmark models via ort, head pose, calibration,
                     monitor classifier
  hootkey-engine     orchestration: background detection loop, power policy, invoke path, metrics
  hootkey-bench      offline benchmark over a screenshot corpus, latency and recall report
app/                 Tauri v2: tray, settings, calibration UI, overlay windows (behind OverlayRenderer)
training/            Python: data export, teacher inference, student training, ONNX export (later)
docs/                BRIEF.md (this file), PLAN.md, DECISIONS.md, decisions/, MODELS.md
```

Core traits to start from (refine them in PLAN.md):

- `ScreenCapture`: list monitors; next frame per monitor as a GPU handle or CPU buffer, plus dirty rects, move rects and a timestamp.
- `Detector`: detect elements in one tile at a given scale factor.
- `AccessibilityProvider`: return a cached element snapshot within a deadline; subscribe to focus and structure-change events.
- `InputInjector`: move the cursor; click with a button and a click count.
- `KeyboardGrab`: start and stop a global hook that swallows keys while hints are visible.
- `OverlayRenderer`: show hints on a monitor, update them, hide.
- `GazeSource`: current estimate as monitor, confidence, yaw and pitch, or none.

## Detection strategy

Use the accessibility tree where it is good and vision where it isn't, then merge the two.

- **Accessibility first.** It gives exact bounds and roles at almost no cost.
- **Vision fills the gaps:** canvas UIs, games, remote desktops, and Electron or Chromium apps with sparse trees.
- **Merge:** dedupe by IoU and point-in-box, prefer accessibility bounds, and keep vision-only elements above a confidence threshold.
- **Logical resolution:** divide by the monitor's scale factor before inference. A 4K display at 200% is 1920×1080 of content. Downscale further if the model only predicts centers.
- **Words, not OCR:** "click at the start or end of a word" needs word boxes, not recognized text. No OCR on the hot path.

Model plan, in this order:

1. **Classical baseline, no ML:** edges, contours and connected components for element boxes; thresholding plus morphological merging for word and text-line boxes. This gets the pipeline working end to end.
2. **UI-DETR-1 via ort** as teacher and quality reference. It is probably too heavy for the hotkey path; measure it.
3. **Small student model:** a heatmap or keypoint model (CenterNet-style or a small U-Net) that predicts clickable centers, with optional width/height channels and a word channel. No NMS, no transformer decoder. Distilled from UI-DETR-1 plus accessibility labels. int8 for CPU, fp16 for GPU, exported to ONNX.

Training data comes from an opt-in collector. In apps where accessibility is reliable, it saves the screenshot plus element bounds as COCO JSON. That gives us desktop-specific labels without hand-labelling.

Model licensing: every model and dataset must use a permissive license (MIT, Apache-2.0, BSD). That keeps it compatible with GPL-3.0-or-later and keeps the CLA's relicensing option open. No AGPL or other copyleft weights, so no OmniParser icon_detect and no Ultralytics-YOLO-derived weights. Record each model in `docs/MODELS.md` with source URL, license and SHA-256.

## Performance design

Detection happens before the hotkey, not after. At invoke time we only redo what changed since the last background pass.

**Background loop**

- Consume dirty rects from capture: DXGI `GetFrameDirtyRects` / `GetFrameMoveRects` on Windows, ScreenCaptureKit frame-info dirty rects on macOS, XDamage on X11.
- Mark the overlapping tiles dirty. Once the screen has been still for about 150 ms (configurable), re-detect the dirty tiles.
- Tiles that change on almost every frame (video) are skipped in the background and detected on demand.
- Power policy: cap background passes per second; pause on battery saver, full-screen games or video, or when I choose "on-demand only" in settings.

**Tile cache**

- Per monitor, overlapping tiles in logical px. Start around 256 px with 32 px overlap and tune with the benchmark.
- Cache key = a fast hash (xxh3) of the downsampled tile pixels. Same hash means reuse the cached detections.
- Scrolling: browsers repaint instead of reporting move rects. Detect vertical shifts with per-row hashes and translate cached detections instead of re-detecting.

**Invoke path**

1. The keyboard hook fires.
2. Pick the target monitor: the gaze estimate, else the monitor with the cursor, else the focused window's monitor.
3. Re-detect only the tiles on that monitor that are still dirty. Other monitors may use cache or finish a moment later.
4. Merge with the cached accessibility snapshot. Never do a live, blocking tree walk here.
5. Assign labels and show the pre-created overlay.

**GPU path:** keep frames on the GPU where possible (D3D11 texture, IOSurface), downscale in a shader and feed `ort` through IO binding. Avoid reading full 4K frames back to the CPU. A CPU-only path must still work.

**Latency budget (targets to measure against)**

| Step | Target |
| --- | --- |
| Keyboard hook fires | ~1 ms |
| Re-detect 0–3 dirty tiles | < 10 ms |
| Merge and assign labels | ~1 ms |
| Overlay show and first paint | ≤ 2 frames |
| Total, p95 | < 100 ms (aim < 50 ms) |

**Instrumentation from day one**

- `tracing` spans on every step, with timestamps at the hook and at first paint (use a present or compositor callback where one exists).
- A debug log line per invoke with the per-step breakdown.
- `hootkey-bench` runs detectors over a screenshot corpus (committed fixtures plus a git-ignored local folder). It reports p50/p95 per stage and recall against accessibility ground truth. CI fails on a regression of more than 20% on the fixture set.

## Overlay, keyboard and labels

The overlay is created once, never takes keyboard focus, and only gets shown and hidden on the hot path.

- **One overlay per monitor:** transparent, undecorated, always on top, click-through, created at startup and kept hidden. Never create a window on the hotkey path.
- **Never take focus.** Stealing focus closes menus, dropdowns and tooltips in the target app, which are often exactly what I want to click. Read keys with a global low-level hook (`WH_KEYBOARD_LL` on Windows, `CGEventTap` on macOS, XInput2 on X11) and swallow them while hints are visible.
- **Overlay spike, early.** Measure Tauri webview show-to-first-paint. Tauri's `set_ignore_cursor_events` provides click-through, but it has been reported not to work for secondary webview windows on Windows 10; verify it. If the webview is too slow or unreliable, write a native renderer (winit + wgpu or softbuffer, or Direct2D / Core Animation layers) behind `OverlayRenderer`. Tauri then stays for tray, settings and calibration.
- **Labels:** prefix-free. The shortest labels (one key where possible) go to elements on the gazed monitor and near the cursor. Home-row keys first. Generate labels from physical key positions mapped through the active layout, so Dvorak and Colemak work.
- **Input:** `enigo` for move and click on Windows, macOS and X11. Move, then click; restoring the cursor position afterwards is a setting.

## Webcam monitor selection

This feature is required for v1; each user decides whether it runs. Track head pose, not eye gaze. Webcam eye tracking is noisy, while people naturally turn their heads toward another monitor. miru already does this in Rust; study it first.

- **Pipeline:** `nokhwa` capture at low resolution and 5–10 fps → face detector → face landmark model (both ONNX via `ort`, permissive licenses only, listed in `MODELS.md`) → PnP solve → yaw, pitch and head position → smoothing (for example a One Euro filter) → nearest calibrated monitor, with hysteresis.
- **Calibration UI (Tauri):** highlight each monitor in turn, ask me to look at its center, collect 1–2 s of samples, and store a centroid per monitor. Include a recalibrate button. Must work with any monitor arrangement.
- **Rank, don't filter.** The gazed monitor gets the shortest labels; other monitors still get hints with longer labels. A wrong guess costs one keystroke, never a missing target.
- **Fallback:** with no face or low confidence, use the monitor with the cursor, then the focused window's monitor.
- **Always warm while enabled:** the camera runs continuously so the estimate is ready at hotkey time. Tray toggle, plus an optional auto-pause when I'm idle.
- **Stretch goal:** halves or quadrants of an ultrawide monitor, with a quick correction key.

## Platform notes

Windows and macOS come first, then X11; Wayland is handled compositor by compositor at the end.

**Windows**

- Capture: DXGI Desktop Duplication for dirty and move rects plus a D3D11 texture, via the `windows` crate or `windows-capture`.
- Accessibility: UI Automation via the `uiautomation` crate, using CacheRequest batching. UIA calls are cross-process and can be slow in Chromium apps, so cache and use events.
- Elevated apps need `uiAccess=true` in the manifest, a signed binary and installation in a secure location such as Program Files. That is why Neverclick installs there. Plan for code signing but don't block early milestones on it.
- GPU: `ort` DirectML execution provider.

**macOS**

- Permissions: Accessibility, Screen Recording, Input Monitoring and Camera. Build a first-run flow that explains and checks each one.
- Capture: ScreenCaptureKit (dirty rects, IOSurface). Accessibility: AXUIElement via objc2-based bindings. Keys: `CGEventTap`. GPU: `ort` CoreML execution provider.
- Distribution needs notarization.

**Linux X11**

- Capture XShm + XDamage via `x11rb`; accessibility via `atspi`; input via XTest; keys via XInput2.

**Linux Wayland (later, per compositor)**

- Overlay positioning needs layer-shell, which wlroots compositors and KDE support and GNOME does not.
- Input: libei through the xdg-desktop-portal RemoteDesktop interface (GNOME 46+, KDE Plasma 6) using `ashpd` + `reis`. On Sway and Hyprland use the wlroots virtual pointer; Hyprland's portal 1.3.11 did not expose RemoteDesktop.
- Capture: ScreenCast portal + PipeWire, with a consent dialog. Hotkeys: GlobalShortcuts portal.

## Milestones

Each milestone ends with measured numbers and my sign-off before the next one starts.

1. **M0, scaffold and spikes**
    - Workspace and crates with traits and mock backends; CI with fmt, `clippy -D warnings` and tests on Windows, macOS and Linux runners; `tracing`; `docs/DECISIONS.md` and `docs/MODELS.md`.
    - Spike A: overlay show-to-first-paint, Tauri webview vs native, on my primary machine.
    - Spike B: capture with dirty rects on the primary platform. Log rects while I use the machine and measure capture cost.
    - Licensing: add the GPL-3.0-or-later `LICENSE` file, `license = "GPL-3.0-or-later"` in the workspace `Cargo.toml`, and SPDX headers. Set up a CLA that lets the project relicense contributions, enforced on pull requests (for example with CLA Assistant). Add `cargo-deny` allowing only permissive dependency licenses, so relicensing stays possible.
    - Done when: CI is green on all three OSes, both spikes have numbers and a written decision, and the CLA check runs on pull requests.
2. **M1, accessibility-only hints on the primary platform**
    - Global hotkey, keyboard grab, cached accessibility provider, label assignment, overlay, click via `enigo`, Esc cancels.
    - Done when: I can click through the file manager, a browser and VS Code with hints, and logged p95 hotkey-to-paint is under 100 ms.
3. **M2, vision pipeline**
    - Capture backend, tile cache, classical detector, background loop with power policy, merge with accessibility, `hootkey-bench` with fixtures.
    - Done when: hints appear in an app with a poor accessibility tree; the bench reports per-stage p50/p95; idle background CPU is near zero (no dirty rects means no work).
4. **M3, second platform at parity with M2.**
5. **M4, webcam monitor selection (required for v1)**
    - `hootkey-gaze`, calibration UI, label ranking, fallback.
    - Done when: with 2+ monitors, the gazed monitor gets the short labels on at least 95% of invokes in a logged 5-minute session, and the camera toggle works.
6. **M5, learned detector**
    - Collector, teacher inference, student training, ONNX export, `ort` integration with a GPU execution provider and CPU fallback.
    - Done when: the student beats the classical baseline on recall at equal or lower latency in `hootkey-bench`, and meets the latency budget on a roughly 5-year-old laptop CPU.
7. **M6, Linux:** X11 first, then Wayland compositor by compositor.

## How to work, and your first task

Plan before code, measure before deciding, and stop and ask when reality disagrees with this brief.

**Working rules**

- **Verify, don't recall.** Check current crate versions and APIs on docs.rs and crates.io, and the Tauri v2 docs, before using them. Pin versions.
- **Plan first.** For each milestone, write or update `docs/PLAN.md` (layout, trait signatures, open questions), then wait for my approval.
- **Small commits.** Each one compiles and passes tests.
- **Tests:** unit tests for label assignment, merge and dedupe, tile hashing and dirty tracking, scroll-offset detection and gaze hysteresis; golden tests on screenshot fixtures.
- **Decisions with numbers:** log each one as a file of its own in `docs/decisions/`, with date, context, options, measurements and the decision. Start it with `python scripts/decisions.py new "<title>"`, which gives it an id; [DECISIONS.md](DECISIONS.md) has the rules.
- **Hygiene:** no telemetry, no runtime network calls, no `unsafe` without a `SAFETY:` comment, no `unwrap` on the hot path.
- **My hardware:** when something can only be tested on my machine (overlay feel, gaze, latency), give me the exact commands to run and what to report back.
- **Push back:** if something in this brief turns out to be wrong, for example an API can't do what's assumed, stop and tell me with evidence instead of quietly working around it.

**First task**

1. If any Setup field is still in brackets, ask me for it.
2. Read the prior-art projects, at least Neru, hunt-n-peck and miru, and summarize what to borrow in at most 10 bullets.
3. Write `docs/PLAN.md` for M0: workspace layout, trait signatures, CI matrix, and how Spikes A and B will be measured.
4. Stop and wait for my review.
