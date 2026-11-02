# Decisions

Newest first. Each entry: date, context, options, measurements, decision. Decisions without numbers say so.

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
