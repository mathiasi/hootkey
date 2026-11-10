# Decisions

Newest first. Each entry: date, context, options, measurements, decision. Decisions without numbers say so.

## D-009 · 2026-11-10 · Read pixels back only when tiles settle, with one Map per frame

- **Context:** the CPU detection path needs pixels from GPU-side desktop frames. Separately, the Intel-driven laptop panel's frames live on a different GPU from the NVIDIA one.
- **Options:**
  - read back every frame's dirty rects
  - read back only settled or requested tiles
  - for the laptop panel: read back to the CPU, or copy to the NVIDIA GPU
- **Measurements** (Spike B, [B-capture.md](spikes/B-capture.md)):
  - Readback on real desktop frames costs a fixed 0.5–2 ms per `Map`, whatever its size. A full frame takes 2.5–5.8 ms at p50.
  - Reading back every frame while scrolling took the capture thread from about 1% to 7% of a core, and held frames for up to 9 ms.
  - Intel → CPU → NVIDIA costs 0.57 ms per 384 px tile and about 5 ms per full frame.
- **Decision:**
  - Readback follows the per-tile stillness rule (D-008): a tile is read when it settles or when the hotkey needs it.
  - All of a frame's tiles share one `Map`.
  - The laptop panel uses the CPU path like the other monitors; no cross-GPU copies of full frames.
  - Whether to keep a GPU-side shadow copy of each monitor, so frames can be released sooner, is to measure in M2.

## D-008 · 2026-11-10 · Track stillness per tile, and gate re-detection on content hashes

- **Context:** the brief re-detects dirty tiles "once the screen has been still for about 150 ms" and treats dirty rects as the measure of change.
- **Options:**
  - screen-wide stillness and dirty-rect-driven re-detection, as the brief has it
  - per-tile stillness, with the per-tile content hash deciding whether a tile is re-detected at all
- **Measurements** (Spike B, [B-capture.md](spikes/B-capture.md)):
  - At idle, a window on the primary repainted 974×1097 px about 60 times a second, so the primary was never still.
  - Typing one character per frame marked the whole text box dirty, 40–58% of the window or about 20 tiles, 12 times a second.
  - A blinking caret produced a 3×29 px rect every 0.53 s.
- **Decision:**
  - Stillness is tracked per tile. Tiles that change on almost every frame are marked hot and are only detected on demand.
  - A dirty tile is re-detected only when its content hash changed.
  - Tiny repeating rects get a floor or a per-tile rate limit, tuned in M2 with `hootkey-bench`.

## D-007 · 2026-11-10 · Move rects are not handled

- **Context:** Desktop Duplication can report move rects for scrolled or dragged content, and the plan was to apply them before dirty rects.
- **Measurements:** zero move rects across about 20 minutes on three monitors and two GPUs. That covers driven scrolling, typing, video, dragging a window across all monitors, idle, and mixed use (Spike B).
- **Decision:** the capture backend keeps reporting move rects, since that costs nothing, but the tile cache doesn't use them. Reusing detections after a scroll relies on per-row hashing.

## D-006 · 2026-11-02 · CPU inference is the default path

- **Context:** the brief's GPU path (D3D11 frame → shader → `ort` IO binding) meets a D3D12-only DirectML input, a CUDA copy step, and a laptop panel driven by the Intel GPU. DirectML is in sustained engineering.
- **Options:** zero-copy GPU first; CPU first with GPU as an experiment.
- **Measurements:** none yet. Neverclick, the speed bar, ships a CPU-only ONNX Runtime.
- **Decision:** CPU path first-class; GPU execution providers (TensorRT for RTX, then DirectML) are an M5 experiment decided with numbers.

## D-005 · 2026-11-02 · Development tools in a devcontainer

- **Context:** nothing installed on the Windows host; Dev Containers cannot run Windows containers.
- **Options:** host toolchain; Linux devcontainer with cross-compilation.
- **Measurements:** none.
- **Decision:** Debian devcontainer with Rust 1.99.1, cargo-xwin and cargo-deny. Windows binaries are cross-compiled and run on the host. CI builds natively on all three OSes.

## D-004 · 2026-11-02 · `OverlayRenderer` lives in its own crate

- **Context:** the engine depends on the overlay trait, so it cannot live in `app/`.
- **Decision:** new crate `hootkey-overlay` with the trait and, if Spike A picks native, the native backends. `app/` (Tauri) is created in M1. No numbers.

## D-003 · 2026-11-02 · Spikes live outside the workspace

- **Context:** spikes are throwaway Windows binaries and pull heavy dependencies (Tauri, wgpu).
- **Decision:** `spikes/*` are separate Cargo projects, not built in CI, deleted or archived after their decision. No numbers.

## D-002 · 2026-11-02 · Threads and channels, no async runtime

- **Context:** the hot path must be easy to measure and must not block on an executor.
- **Decision:** std threads, `std::sync::mpsc` and atomics. No numbers.

## D-001 · 2026-11-02 · Monitor-local physical pixels

- **Context:** macOS's global space is in points with a different scale per display; Windows mixes 100% and 150% monitors.
- **Decision:** every element, hint and dirty rect is in its monitor's own physical pixels. Only input injection uses global coordinates, via `Monitor::to_global`. No numbers.

## Not yet decided

- Spike A: overlay renderer on Windows.
- Spike B: Desktop Duplication or Windows.Graphics.Capture.
- Click injection on Windows: enigo, or `SendInput` directly (checked in Spike A).
