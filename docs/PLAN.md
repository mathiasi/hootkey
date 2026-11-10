# M0 plan: scaffold and spikes

Status: approved 2026-11-02.
- **Built:** the workspace, traits, mocks, engine smoke test and CI config.
- **Done:** Spikes A and B, with decisions D-007 to D-012.
- **Open questions answered** on 2026-11-10 (see the end of this plan).
- **GitHub:** the private repository `mathiasi/hootkey` exists, and CI is green there on all three OSes.
- **Deferred:** putting the CLA in force, meaning the agreement text and CLA Assistant ([issue #3](https://github.com/mathiasi/hootkey/issues/3)). It only matters once Hootkey takes outside contributions, so it is done before the repository goes public or the first outside pull request is merged.
- **Waiting on:** your sign-off on M0.

Changes made while building, compared with the signatures below:
- `OverlayRenderer` has no `presented()` method. Backends take a `Sender<Presented>` in their constructors instead.
- `Hint` holds a `hootkey_core::Label` rather than an `ArrayVec`, which saves a dependency.
- M0's engine runs the invoke path synchronously against the traits. The UI-thread command channel arrives in M1.

M0 ends when CI is green on Windows, macOS and Linux, and Spikes A and B have numbers and a written decision in `docs/DECISIONS.md`. The brief also asks for the CLA check to run on pull requests. That was deferred on 2026-11-10 to before the repository goes public or takes an outside contribution ([issue #3](https://github.com/mathiasi/hootkey/issues/3)).

## Primary machine (measured 2026-11-02)

This is a hybrid-GPU laptop, and that changes both spikes.

| Monitor | Position (px) | Resolution | Scale | Driven by |
| --- | --- | --- | --- | --- |
| `DISPLAY6` | left, x −2560 | 2560×1440 | 100% | NVIDIA RTX A2000 8GB Laptop GPU |
| `DISPLAY5` (primary) | middle, x 0 | 2560×1440 | 100% | NVIDIA RTX A2000 8GB Laptop GPU |
| `DISPLAY1` (laptop panel) | right, x 2560 | 2560×1600 | 150% | Intel Iris Xe |

- CPU: Intel Core i7-12700H (14 cores, 20 threads), 32 GB RAM. All monitors run at 59 Hz, so one frame is about 17 ms.
- Windows 11 Enterprise build 26300. Visual Studio 2026 Professional with MSVC 14.51, Windows SDK 10.0.26100, WebView2 156.
- **The development tools run in a devcontainer** (see the next section). The host only needs Docker Desktop (engine 29.9.2) on WSL 2 and VS Code 1.141 with the Dev Containers extension 0.469. All three are already installed.
- Desktop Duplication only works with a D3D11 device created on the adapter that owns the output. Capture therefore needs two devices, Intel for `DISPLAY1` and NVIDIA for the other two. Frames from the laptop panel cannot reach NVIDIA inference without a copy.

## Development environment

All development tools run in a VS Code devcontainer, defined in `.devcontainer/`. Nothing gets installed on the Windows host. Dev Containers cannot run Windows container images, so the container is Debian. Windows binaries are cross-compiled there with [cargo-xwin](https://github.com/rust-cross/cargo-xwin), then run on the host.

| Task | Where | How |
| --- | --- | --- |
| Edit, format, run unit tests on mocks | container | `cargo test --workspace` |
| Lint the Windows code | container | `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc`. This only checks and never links, so it needs no MSVC download. |
| Build Windows binaries (spikes, later the app) | container | `bash scripts/win-build.sh [cargo args]`, which copies each `.exe` to `out/windows/` |
| Run spikes and Windows-only tests, take latency measurements | Windows host | run the `.exe` from `out\windows\` |
| Build and test on macOS | CI only | there is no Mac here |

- **Image.** `mcr.microsoft.com/devcontainers/rust:2.1.5-1-trixie`, plus clang, lld and llvm for cargo-xwin. Inside it: Rust 1.99.1 with the `x86_64-pc-windows-msvc` target, cargo-xwin 0.23.1 and cargo-deny 0.20.2.
- **Speed.** `target/` and the MSVC cache live in named Docker volumes, because cargo is slow on a bind-mounted Windows drive; the VS Code docs give the same advice. The side effect is that build output is invisible on the host, except what `win-build.sh` copies out.
- **Line endings.** `.gitattributes` forces LF, so git on the host (`core.autocrlf=true`) and git in the container see the same files.
- **Microsoft licence.** The first `cargo xwin` build downloads the MSVC runtime and Windows SDK. cargo-xwin's README says that using it means accepting [Microsoft's licence](https://go.microsoft.com/fwlink/?LinkId=2086102), so this needs your OK (open question 1). Linting and Linux tests don't need it.
- **Windows tests.** `cargo xwin test --target x86_64-pc-windows-msvc --no-run` builds the test binaries, which then run on the host. The `windows-2025` CI runner also runs them natively.
- **How I run commands.** From this terminal I run container commands with `docker exec`, or `npx @devcontainers/cli@0.90.0 exec --workspace-folder . <cmd>`.
- **CI is unchanged.** It uses native runners on all three OSes; the container is only for local development.
- **Linker difference.** Local Windows builds link with lld-link, not MSVC's `link.exe`. rustc generates the same code either way. If a spike number looks wrong, compare against a binary built in CI.

## What we borrow

Sources:
- [Neru](https://github.com/y3owk1n/neru), MIT. It already ships a Windows UIA backend (beta) next to its stable macOS one.
- [hunt-and-peck](https://github.com/zsims/hunt-and-peck), no licence.
- [miru](https://github.com/pranavkarthik10/miru), no licence.
- [Vimac](https://github.com/dexterleng/vimac), GPL-3.0-only.
- Neverclick 0.4.2's installed files. This is the manifest and the names of imported DLLs and functions only; nothing was decompiled.

Neru code may be reused with its MIT notice kept, but that code stays MIT. From the other three projects we take ideas only.

1. **A pre-created, non-activating, native overlay.** Neru's Windows backend draws with DirectComposition, Direct2D and DirectWrite on a `WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST` window that it creates once and reuses. Neverclick's core imports the same three libraries. hunt-and-peck shows what goes wrong otherwise: it creates a focus-stealing WPF window on every press, and that closes the target app's menus.
2. **One UIA round trip per window.**
   - Neru issues a single `FindAllBuildCache`: `TreeScope_Descendants`, the control-view condition, about 8 cached properties, `AutomationElementMode_None`. It runs on a dedicated MTA thread over raw COM.
   - hunt-and-peck does a plain `FindAll`, then makes cross-process pattern calls per element. That takes 0.5–3 s on busy windows.
3. **Filter on cached properties only**: control type, `IsEnabled`, `IsOffscreen` and the `Is*PatternAvailable` flags, all fetched in the same cache request. Then clip to the window bounds, because Chromium leaves `IsOffscreen` false for elements scrolled past the edge.
4. **Warm the snapshot before the hotkey.**
   - Neru pre-walks an app's tree when it gains focus.
   - hunt-and-peck's author prototyped precompute-on-focus, but never solved invalidation.
   - Neverclick imports `SetWinEventHook`.
   - M1 has to design invalidation explicitly. It is the hard part.
5. **Hook discipline.**
   - Install the low-level keyboard hook once, toggle grabbing with a flag, decide swallow or pass on the hook thread, and do everything else elsewhere. Windows silently removes hooks that are too slow (Neru issue #1606).
   - Tag our own `SendInput` events in `dwExtraInfo` so the hook ignores them.
6. **Click with synthesized mouse input, not UIA patterns.**
   - Neru uses `SetCursorPos` plus `SendInput`, and Neverclick imports `SendInput`.
   - Patterns fail on Chromium tabs, and they cannot right-click or double-click (hunt-and-peck #14, #16, #23).
7. **Labels: prefix-free, mixed lengths, from a home-row alphabet, firing on a unique match** (Neru's greedy allocator, and Vimium's).
   - Assignment should rank by gaze monitor and cursor distance, not reading order.
   - Labels should stay stable between presses when nothing moved. hunt-and-peck's change every time, and Neru sorts by exact y.
   - We write ours from scratch.
8. **Two processes.** Neverclick ships a native C++ core (`neverclick.exe`) and a separate Tauri UI (`neverclick-ui.exe`). The core imports the named-pipe APIs, so the two probably talk over pipes.
   - The core's imports cover Desktop Duplication, the overlay libraries above, the keyboard and WinEvent hooks, `SendInput` and ONNX Runtime.
   - The core's manifest sets `uiAccess="true"` and per-monitor DPI awareness. I didn't check the UI exe's manifest.
   - We should consider the same split (open question 4).
9. **CPU inference can meet the bar.** Neverclick ships ONNX Runtime 1.19 with no DirectML, CUDA or TensorRT provider DLLs next to it, so it appears to run on the CPU. It also bundles Google Highway for SIMD. No model file ships alongside it, so the model is probably embedded in the 4.6 MB core exe; I didn't check whether it is fetched later. The CPU path is our default, not a fallback.
10. **Gaze UX from miru, as ideas only.**
    - Calibrate by highlighting each monitor and taking the median of 2 s of samples, with an option to skip a monitor.
    - Run the face detector every Nth frame and track landmarks from the previous box in between.
    - Layer dwell, cooldown and a hysteresis band.
    - Key monitors by a stable ID, not the digits in `\\.\DISPLAYn`.

For the macOS milestone (M3):
- Vimac's `AXUIElementsForSearchPredicate` query on web areas.
- Neru's per-glyph CALayer overlay. Neru moved from a full-screen bitmap to per-glyph layers in PR #1726; the bitmap cost 32 MB at 4K.

Nobody merges accessibility results with vision results; Neru's strategies are mutually exclusive. So the merge in `hootkey-core` is ours to design.

## Workspace layout

```text
.devcontainer/          Dockerfile + devcontainer.json (already written)
.gitattributes          LF line endings (already written)
scripts/win-build.sh    cross-compile for Windows, copy each .exe to out/windows/ (already written)
Cargo.toml              workspace: edition 2024, resolver 3, shared [workspace.package] and [workspace.lints]
rust-toolchain.toml     pinned stable toolchain + rustfmt + clippy
deny.toml               cargo-deny: licenses (permissive allow-list), bans, advisories, sources
clippy.toml             allow-unwrap-in-tests / allow-expect-in-tests
LICENSE                 GPL-3.0 text
CLA.md                  which contributor licence agreement, its settings, and its text
CONTRIBUTING.md         setup, checks, code rules, and why there is a CLA
crates/
  hootkey-core          types, Timestamp, Monitor geometry, errors shared by all crates
  hootkey-capture       ScreenCapture + MonitorStream traits, mock backend
  hootkey-tilecache     TileGrid type and coverage tests only (logic lands in M2)
  hootkey-vision        Detector trait, mock detector
  hootkey-a11y          AccessibilityProvider trait, mock provider
  hootkey-input         InputInjector, KeyboardGrab, KeyboardLayout traits, mocks
  hootkey-overlay       OverlayRenderer trait, mock renderer (new; see below)
  hootkey-gaze          GazeSource trait, mock source
  hootkey-engine        invoke path wired against the traits, smoke test on mocks
  hootkey-bench         CLI skeleton (detectors and fixtures arrive in M2)
spikes/                 throwaway Windows binaries, outside the workspace and outside CI
  overlay-latency/      Spike A
  capture-dirty-rects/  Spike B
docs/
  BRIEF.md  PLAN.md  DECISIONS.md  MODELS.md
  spikes/A-overlay.md  spikes/B-capture.md   results and raw-number summaries
.github/workflows/
  ci.yml                (hosted CLA Assistant needs no workflow file)
```

Two changes from the brief, for your approval:

- **New crate `hootkey-overlay`.** The engine has to depend on `OverlayRenderer`, so the trait cannot live in `app/`. If Spike A picks a native renderer, its backends go here too.
- **`app/` (Tauri) is not created in M0.** Nothing in M0 needs it, and leaving it out keeps the WebKitGTK system packages out of Linux CI. Spike A's Tauri variant lives in `spikes/`. The app arrives in M1.
- **From M1, two processes** (open question 4):
  - a native core binary that owns the tray icon, hotkey, overlay and engine
  - `app/`, the Tauri settings and calibration process, which the tray starts on demand

  They talk over a named pipe. In M1 the pipe carries only "settings changed"; M4 adds a stream of gaze samples for calibration. The new crates are planned at the start of M1.

Lints, set once in `[workspace.lints]` and enforced by `clippy -D warnings`:

- `clippy::unwrap_used` and `clippy::expect_used` (allowed in tests through `clippy.toml`), for "no `unwrap` on the hot path".
- `clippy::undocumented_unsafe_blocks`, for "no `unsafe` without a `SAFETY:` comment".
- `unsafe_op_in_unsafe_fn`.

Every `.rs` file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`, and a CI step greps for it.

## Core types

Coordinates are **monitor-local physical pixels**. Each element, hint and dirty rect belongs to one monitor, with its origin at that monitor's top-left pixel. This is unambiguous on all three OSes, including macOS, where the global space is in points and each display has its own scale. Only `InputInjector` uses global coordinates, and `Monitor::to_global` converts to them.

```rust
// hootkey-core
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MonitorId(pub u32);

/// Monitor-local physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect { pub x: i32, pub y: i32, pub w: u32, pub h: u32 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point { pub x: i32, pub y: i32 }

/// The OS's global desktop space: physical px on Windows and X11, points on macOS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalPoint { pub x: f64, pub y: f64 }

#[derive(Clone, Debug)]
pub struct Monitor {
    pub id: MonitorId,
    pub name: String,
    pub size_px: (u32, u32),
    /// 1.0 = 96 dpi on Windows; 2.0 on a Retina display.
    pub scale: f32,
    /// Where pixel (0, 0) sits in global space.
    pub origin: GlobalPoint,
    /// Physical px per global unit: 1.0 on Windows and X11, `scale` on macOS.
    pub px_per_global: f64,
    pub primary: bool,
}

impl Monitor {
    pub fn to_global(&self, p: Point) -> GlobalPoint;
    pub fn logical_size(&self) -> (u32, u32);
}

/// Monotonic nanoseconds from one process-wide clock (QPC on Windows), so hook,
/// capture and present timestamps can be subtracted from each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source { Accessibility, Vision }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role { Button, Link, MenuItem, Tab, CheckBox, RadioButton, ComboBox, Edit, ListItem, TreeItem, Other }

#[derive(Clone, Debug)]
pub struct Element {
    pub monitor: MonitorId,
    pub bounds: Rect,
    pub click_point: Point,
    pub source: Source,
    /// 1.0 for accessibility elements, the model score for vision.
    pub confidence: f32,
    pub role: Role,
}
```

## Trait signatures

These are starting points to refine while building M0. Each crate defines its own error enum with `thiserror`.

```rust
// hootkey-capture
pub trait ScreenCapture: Send {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError>;
    /// One stream per monitor, each driven from its own thread.
    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError>;
}

pub trait MonitorStream: Send {
    /// Waits up to `timeout`. `Ok(None)` means nothing changed. The frame borrows
    /// the stream, so it must be dropped (releasing the OS frame) before the next call.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError>;
}

pub struct Frame<'a> {
    pub monitor: MonitorId,
    pub presented_at: Timestamp,
    pub size_px: (u32, u32),
    /// Apply before `dirty`, in order.
    pub moves: &'a [MoveRect],
    pub dirty: &'a [Rect],
    pub pixels: Pixels<'a>,
}

pub struct MoveRect { pub from: Point, pub to: Rect }

pub enum Pixels<'a> {
    Cpu { bgra: &'a [u8], stride: usize },
    #[cfg(windows)]
    D3D11(&'a windows::Win32::Graphics::Direct3D11::ID3D11Texture2D),
}

pub enum CaptureError {
    /// Mode change, secure desktop or UAC prompt: reopen the stream.
    AccessLost,
    Unsupported(String),
    Os(String),
}
```

```rust
// hootkey-vision
pub struct TileImage<'a> { pub bgra: &'a [u8], pub stride: usize, pub width: u32, pub height: u32 }

pub enum DetectionKind { Element, Word }

pub struct Detection {
    /// Tile-local logical px; the tile cache maps them back to monitor px.
    pub bounds: Rect,
    pub click_point: Point,
    pub confidence: f32,
    pub kind: DetectionKind,
}

pub trait Detector: Send {
    fn name(&self) -> &'static str;
    /// Appends to `out`, so the caller can reuse one buffer on the hot path.
    fn detect(&mut self, tile: &TileImage<'_>, scale: f32, out: &mut Vec<Detection>) -> Result<(), DetectError>;
}
```

```rust
// hootkey-a11y
pub struct A11ySnapshot {
    pub taken_at: Timestamp,
    pub generation: u64,
    pub elements: Vec<Element>,
    /// False when the refresh hit its time limit and some windows are missing.
    pub complete: bool,
}

pub enum A11yEvent { ForegroundChanged, FocusChanged, StructureChanged { monitor: Option<MonitorId> } }

/// Implementations own a worker thread (an MTA thread for UIA). Every method
/// here is a cheap read or a message to that worker.
pub trait AccessibilityProvider: Send + Sync {
    /// The newest snapshot for `monitor`. Waits for an in-flight refresh only
    /// until `deadline` and never walks the tree on the calling thread.
    fn snapshot(&self, monitor: MonitorId, deadline: Timestamp) -> Arc<A11ySnapshot>;
    /// Ask the worker to refresh soon.
    fn invalidate(&self, monitor: Option<MonitorId>);
    fn subscribe(&self) -> Receiver<A11yEvent>;
}
```

```rust
// hootkey-input
pub enum MouseButton { Left, Right, Middle }

pub trait InputInjector: Send {
    fn cursor(&self) -> Result<GlobalPoint, InputError>;
    fn move_to(&mut self, to: GlobalPoint) -> Result<(), InputError>;
    fn click(&mut self, button: MouseButton, count: u8) -> Result<(), InputError>;
}

/// A physical key position (W3C `code` names: KeyA, Semicolon, ...), the same on every layout.
pub enum PhysicalKey { /* KeyA ..., Digit0 ..., Escape, Backspace, Enter, Space, F1 ..., */ Other(u32) }

pub struct KeyEvent { pub key: PhysicalKey, pub down: bool, pub modifiers: Modifiers, pub at: Timestamp }
pub struct Hotkey { pub modifiers: Modifiers, pub key: PhysicalKey }
pub enum HookEvent { Hotkey { at: Timestamp }, Key(KeyEvent) }

pub trait KeyboardGrab: Send {
    /// Installs the global low-level hook on its own thread. When `hotkey` is
    /// pressed, the hook switches to grabbed *itself*, so keys typed straight
    /// after the hotkey are swallowed even before the engine reacts.
    fn start(&mut self, hotkey: Hotkey, events: Sender<HookEvent>) -> Result<(), InputError>;
    /// Atomic flag read by the hook; the engine clears it on click or Esc.
    fn set_grabbed(&self, grabbed: bool);
    fn stop(&mut self);
}

/// What a physical key prints on the active layout, for drawing labels.
pub trait KeyboardLayout {
    fn label(&self, key: PhysicalKey) -> Option<char>;
}
```

```rust
// hootkey-overlay
pub struct Hint {
    /// Typed keys are matched as physical keys; `KeyboardLayout` decides what is drawn.
    pub keys: ArrayVec<PhysicalKey, 3>,
    pub anchor: Point,
    pub target: Rect,
}

pub struct Presented { pub monitor: MonitorId, pub at: Timestamp }

/// Lives on the UI thread that owns the windows (not `Send`); the engine
/// drives it through a command channel.
pub trait OverlayRenderer {
    /// At startup and on display changes: one hidden, click-through,
    /// never-focused overlay per monitor. Never called on the hotkey path.
    fn prepare(&mut self, monitors: &[Monitor]) -> Result<(), OverlayError>;
    fn show(&mut self, monitor: MonitorId, hints: &[Hint]) -> Result<(), OverlayError>;
    /// Dim the hints that no longer match what has been typed.
    fn filter(&mut self, typed: &[PhysicalKey]) -> Result<(), OverlayError>;
    fn hide_all(&mut self);
    /// When each show actually reached the screen, for latency logs.
    fn presented(&self) -> Receiver<Presented>;
}
```

```rust
// hootkey-gaze
pub struct GazeEstimate {
    pub monitor: MonitorId,
    pub confidence: f32,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub at: Timestamp,
}

pub trait GazeSource: Send + Sync {
    /// Lock-free read of the newest estimate. None when paused, no face,
    /// low confidence or older than 300 ms.
    fn current(&self) -> Option<GazeEstimate>;
}
```

Threads: keyboard hook, engine, UI/overlay, accessibility worker, one capture thread per monitor, a background detection pool, and gaze. They communicate with `std::sync::mpsc` and atomics. There is no async runtime; on the hot path, threads and channels are easier to measure.

Mocks sit behind a `mock` cargo feature in each crate, enabled from dev-dependencies. In M0, `hootkey-engine` gets one smoke test that runs the invoke path end to end on mocks: hotkey event → accessibility snapshot → labels → overlay `show` → typed keys → `click`. This proves the traits fit together before any real backend exists.

## CI matrix

`ci.yml` runs on every push and pull request:

| Job | Runners | Command |
| --- | --- | --- |
| fmt | `ubuntu-24.04` | `cargo fmt --all --check` |
| clippy | `windows-2025`, `macos-26`, `ubuntu-24.04` | `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| test | `windows-2025`, `macos-26`, `ubuntu-24.04` | `cargo test --workspace --all-features` |
| deny | `ubuntu-24.04` | `cargo-deny check` (licenses, bans, advisories, sources) |
| spdx | `ubuntu-24.04` | fails if any `.rs` file lacks the SPDX header |

- **Runner labels are pinned, not `-latest`.** `ubuntu-latest` is moving from 24.04 to 26.04 between 2026-10-19 and 2026-11-19 ([runner-images#14748](https://github.com/actions/runner-images/issues/14748)). `windows-latest` is Windows Server 2025 and `macos-latest` is macOS 26 on arm64. I'll confirm the exact `macos-26` label when I write `ci.yml`.
- **Toolchain:** rustup on the runners reads `rust-toolchain.toml`, so no toolchain action is needed. `dtolnay/rust-toolchain` has no semver tags to pin anyway.
- **Actions are pinned by commit SHA**, with the version in a comment: `actions/checkout` v7.0.1, `Swatinem/rust-cache` v2.9.3, `EmbarkStudios/cargo-deny-action` v2.1.1.
- **No apt packages in M0**, because nothing in the workspace links GTK or WebKit yet. Tauri's list (`libwebkit2gtk-4.1-dev`, `libxdo-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, …) arrives with `app/` in M1.
- **The bench regression gate** (fail on more than 20% slower) arrives with `hootkey-bench` fixtures in M2.

`cla.yml` and the CLA bot are covered under Licensing setup below.

## Licensing setup

- **`LICENSE`:** the GPL-3.0 text, fetched from gnu.org rather than retyped.
- **Workspace `Cargo.toml`:**
  - `[workspace.package] license = "GPL-3.0-or-later"`, and every crate uses `license.workspace = true`.
  - All crates have `publish = false` until we decide to publish.
- **SPDX header** on every source file, checked in CI.
- **`deny.toml`.** Since cargo-deny 0.16, anything not in `allow` is denied. Since 0.18.4, GNU licences match only as spelled.

  ```toml
  [licenses]
  allow = [
      "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception",
      "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "0BSD", "CC0-1.0",
      "Unicode-3.0", "BSL-1.0",
  ]
  confidence-threshold = 0.9
  # Our own GPL crates are publish = false, so they are skipped.
  private = { ignore = true }
  ```

  MPL-2.0 and other weak copyleft licences are left out on purpose. A dependency that needs one gets a `DECISIONS.md` entry and a per-crate `exceptions` line.
- **CLA tool: [CLA Assistant](https://github.com/cla-assistant/cla-assistant)**, hosted, run by SAP (agreed 2026-11-10). It is maintained; the latest release is v2.13.2, from 2026-10-13. It stores signatures in its own hosted database in the EU.
  - The GitHub Action alternative, CLA Assistant Lite, was archived on 2026-03-23.
  - It reads the agreement from a GitHub Gist, and runs as a GitHub App, so the repository needs no workflow file.
  - Whether it serves a private repository is stated nowhere in its README or on cla-assistant.io (checked 2026-11-10). That is tested when connecting it to `mathiasi/hootkey`.
- **CLA text:** the [Harmony](https://www.harmonyagreements.org/guide.html) individual agreement, "Option Five" (agreed 2026-11-10), with you personally receiving the rights. It allows relicensing under any licence, with a promise that each contribution stays available under the licence it was contributed under.
  - Harmony has no online generator any more, only static templates, version 1.0 from 2011, under CC BY 3.0. [CLA.md](../CLA.md) records the agreement's settings and how the text is assembled from the official template.
  - The Apache ICLA was the alternative.
  - This is a plan, not legal advice. A lawyer should look at the text once, before the repository goes public or anything is sold.

## Spike A: overlay show-to-first-paint

**Question:** can a pre-created overlay show and paint hints within 2 frames (about 34 ms at 59 Hz) of the hotkey, on all three monitors, without taking focus?

Spike B is built first, because Spike A reuses its Desktop Duplication code to see when pixels actually reach the screen.

**Candidates.** Each candidate pre-creates one hidden overlay per monitor at startup:

1. **Tauri v2 webview window.** Transparent, undecorated, always on top, skipped from the taskbar, with `no_redirection_bitmap` and `focusable(false)` (which adds `WS_EX_NOACTIVATE`). Hints are absolutely positioned DOM nodes, sent in one IPC call.
   - **Click-through:** `set_ignore_cursor_events` applies to the whole window, which is all we need.
   - **Show without focus.** Tauri 2.12.5's `show()` calls `ShowWindow(SW_SHOW)`, and `focused(false)` only protects the very first show. Two variants get timed and focus-tested:
     - **1a:** Tauri's `show()` on the `WS_EX_NOACTIVATE` window.
     - **1b:** our own `ShowWindow(hwnd, SW_SHOWNOACTIVATE)` on Tauri's HWND.
   - **Placement:** builder positions are logical, and Tauri issue #15841 reports the wrong monitor on mixed-DPI setups. So each window is created hidden, then given a physical position and size with `set_position`.
   - **Keyboard:** a non-focusable webview gets no keyboard input (Tauri issue #14386). That's fine, because typed labels come from our low-level hook, not from the webview.
2. **Native DirectComposition + Direct2D + DirectWrite**, through the `windows` crate. Window styles: `WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT`, shown with `SW_SHOWNOACTIVATE`. Each monitor's D3D device is created on the GPU that drives that monitor. Neru's Windows backend uses this stack, and Neverclick's core imports the same libraries.
3. **winit + softbuffer**, as the cross-platform reference. Included only if it can make a per-pixel transparent window on Windows.

**Workload.** 300 hints per monitor, each a rounded box with a 1–2 character label. A sweep at 50 and 1000 hints shows how cost scales.

**Timing.** All three timestamps come from the same QPC clock:

| Mark | Where it is taken |
| --- | --- |
| t0, hotkey | inside the `WH_KEYBOARD_LL` callback |
| t1, submitted | when the renderer has handed the frame off (DirectComposition `Commit` returns; the webview reports its post-update `requestAnimationFrame`) |
| t2, on screen | an observer thread duplicates the same output and watches a 4×4 marker patch the overlay paints in a unique colour; t2 is the `LastPresentTime` of the first frame that contains it |

The result is t2 − t0 at p50, p95 and max over 200 automated triggers per candidate, on each monitor. A driver sends the hotkey with `SendInput` at random 400–900 ms intervals; low-level hooks see injected keys too. The overlay hides 200 ms after it appears.

**Pass/fail checks**, run on every candidate:

- **Focus.** Open Notepad's menu and an Edge dropdown, trigger the overlay, then hide it. `GetForegroundWindow` must be unchanged and both menus must still be open (`GetGUIThreadInfo`, `GUI_INMENUMODE`).
- **Click-through.** While the overlay is visible, a `SendInput` click under it must reach the test window beneath.
- **All three monitors.** This includes the 150% laptop panel on the Intel GPU. Any renderer that draws it on the NVIDIA GPU pays for a cross-adapter copy. As far as I know, we can't choose the webview's GPU per monitor.
- **Cold show.** Measure the first show after 10 minutes hidden, as well as warm shows, because hidden webviews may be throttled.
- **Idle cost.** Working set and CPU over 60 s with all overlays hidden.

**Decision rule.**
- A candidate must pass every check and reach p95 t2 − t0 ≤ 34 ms (2 frames) on every monitor with 300 hints.
- If both Tauri and native pass, and Tauri's p95 is within 5 ms of native, take Tauri: one renderer for three OSes instead of three.
- Otherwise take native, and Tauri stays for tray, settings and calibration.

The numbers and the decision go to `docs/spikes/A-overlay.md` and `docs/DECISIONS.md`.

**Extra check in the same harness: click accuracy.** This was not in the brief. The brief assumes `enigo` for clicks. However, enigo 0.6.1 on Windows normalises absolute coordinates against the primary monitor, without `MOUSEEVENTF_VIRTUALDESK` (its code has a TODO about this; [enigo#40](https://github.com/enigo-rs/enigo/issues/40)). Our left monitor sits at negative x and the laptop panel is at 150%, so the spike clicks a 3×3 px target at 20 positions on each monitor, three ways:
- enigo
- `SendInput` with `MOUSEEVENTF_VIRTUALDESK`
- `SetCursorPos` followed by a `SendInput` click

The test window records where each click actually landed. Any miss rules out that method on Windows.

## Spike B: capture with dirty rects

**Question:** does Desktop Duplication give us usable dirty and move rects on all three monitors across both GPUs, and what does capture cost when idle and when busy?

**Known limits before we start.**
- Desktop Duplication needs a D3D11 device on the adapter wired to that output; a device on the wrong one returns `E_INVALIDARG`.
- Microsoft's [KB3019314](https://learn.microsoft.com/en-us/troubleshoot/windows-client/shell-experience/error-when-dda-capable-app-is-against-gpu) says duplication fails by design on the discrete GPU of a hybrid system. Our external monitors are wired to NVIDIA, so this may not bite, but the spike has to show it.
- Only one duplication per output per process, and at most four duplicating processes per session, so screen recorders and meeting apps compete with us.
- The UAC secure desktop is never visible to us (`E_ACCESSDENIED`).

**Second backend to compare.** Windows.Graphics.Capture now reports dirty regions, but no move rects:
- the API: `Direct3D11CaptureFrame.DirtyRegions` and `GraphicsCaptureSession.DirtyRegionMode`, available from the 26100 SDK
- in the crates: `windows-capture` 2.0.1's `Frame::dirty_regions()`, and the `windows` crate behind the `Graphics_Capture` feature

The spike runs both backends on the same scenarios. Windows.Graphics.Capture may avoid the per-adapter rule. One caveat: `windows-capture`'s duplication wrapper never calls `GetFrameDirtyRects` or `GetFrameMoveRects`, so the Desktop Duplication side is written directly against the `windows` crate.

**Tool.** A console app that does the following:
- At startup it calls `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`. That avoids embedding a manifest in the cross-compiled build.
- It enumerates adapters and their outputs, and creates one D3D11 device per adapter.
- It duplicates every output with `DuplicateOutput1`, falling back to `DuplicateOutput`, and runs one thread per output.
- Each loop: `AcquireNextFrame(100 ms)`, then `GetFrameMoveRects` and `GetFrameDirtyRects`, then log, then `ReleaseFrame`.

**What gets logged.** One JSON line per frame:
- monitor and QPC time
- `AccumulatedFrames`
- whether it was a pointer-only update
- move and dirty rect geometry, and dirty area in px

No pixels are ever written to disk. Raw logs go to a git-ignored `spikes/capture-dirty-rects/logs/`. A `summarize` binary turns them into the tables for `docs/spikes/B-capture.md`.

**Cost.**
- Capture-thread CPU time from `GetThreadTimes`, and Acquire→Release wall time.
- Process working set.
- A `--readback` mode that copies only the dirty rects to a staging texture and maps them, compared with a full-frame copy at 2560×1440 and 2560×1600.
- A `--cross-adapter` mode that prices moving one 256 px tile and one full frame from the Intel device (`DISPLAY1`) to the NVIDIA device through CPU staging.

**Scenarios**, 2 minutes each, then 30 minutes of normal use:

| Scenario | What it tells us |
| --- | --- |
| Idle, no input | Capture should cost about zero when nothing changes |
| Typing in VS Code | Small, frequent dirty rects |
| Scrolling a long page in Edge | Whether browsers send move rects; we expect not, which justifies per-row scroll hashing |
| 1080p video in a window | A tile that changes every frame |
| Dragging a window across all three monitors | Moves, cross-adapter, mixed DPI |
| Lock and unlock (Win+L), a UAC prompt, changing `DISPLAY1` scale 150 → 125 → 150% | `DXGI_ERROR_ACCESS_LOST` and how long recovery takes |

**Per scenario and monitor** we report:
- frames per second delivered and the share that are pointer-only
- dirty area as a share of the screen, at p50 and p95
- move rects per second
- capture CPU %
- Acquire→Release time at p50 and p95
- recovery time

**Decisions it feeds.**
- Desktop Duplication or Windows.Graphics.Capture as the Windows backend.
- The starting tile size.
- Whether move rects are worth handling.
- How `DISPLAY1` frames reach inference: CPU detection, the Intel GPU, or a copy to NVIDIA.

## Pinned versions

Checked against crates.io, npm and the Rust channel manifest on 2026-11-02. `Cargo.lock` is committed, and `cargo update` only happens as its own commit. Pre-releases are pinned exactly with `=`.

| Dependency | Version | Used in M0 by | Notes |
| --- | --- | --- | --- |
| Rust toolchain | 1.99.1 | everything | in `rust-toolchain.toml`; minimum Rust versions: ort 1.92, tauri 1.90, windows 1.82 |
| thiserror | 2.0.21 | all crates | |
| tracing | 0.1.44 | all crates | |
| tracing-subscriber | 0.3.23 | engine tests, spikes, bench | |
| windows | 0.62.2 | Windows backends, both spikes | the same 0.62 line tauri 2.12.5 uses |
| windows-capture | 2.0.1 | Spike B, Windows.Graphics.Capture side | |
| tauri | 2.12.5 | Spike A; `app/` from M1 | tauri-build 2.7.4, @tauri-apps/cli 2.12.4 (npm) |
| winit | 0.30.13 | Spike A, candidate 3 | 0.31 is still in beta |
| softbuffer | 0.4.8 | Spike A, candidate 3 | |
| enigo | 0.6.1 | Spike A click check | |
| cargo-deny | 0.20.2 | CI, devcontainer | |
| devcontainer image | `mcr.microsoft.com/devcontainers/rust:2.1.5-1-trixie` | devcontainer | Microsoft only patches the floating `2-1` tag, so the Dockerfile runs `apt-get upgrade` |
| cargo-xwin | 0.23.1 | devcontainer | |

Checked now but not used until later: uiautomation 0.25.1 (M1), xxhash-rust 0.8.19 (M2), ort `=2.0.0-rc.15` (M2/M5; binds ONNX Runtime 1.31), serde 1.0.229.

## Things the brief may have wrong

Ranked by how much each one changes later milestones.

1. **miru is not a template for the gaze crate.**
   - It has no licence (all rights reserved), and every model it ships fails our licence rule:
     - UltraFace weights are MIT, but they were trained on WIDER FACE, which is CC BY-NC-ND.
     - Its landmark model follows the research-only 300-W terms.
     - Its unused SCRFD file is InsightFace, which is non-commercial.
   - Its "head pose" is a hand-tuned landmark heuristic with an EMA, not PnP.
   - `hootkey-gaze` will be written clean-room, and M4 needs its own model search.
   - The brief's rule that every model *and dataset* be permissive may rule out nearly every face detector, since most are trained on WIDER FACE. Open question 5 settles this: permissive weights are enough for the free edition.
2. **DirectML is in sustained engineering.** [Microsoft Learn](https://learn.microsoft.com/en-us/windows/ai/directml/dml) says new work has moved to Windows ML, which lists DirectML as "legacy".
   - For NVIDIA first, ort ships a Windows build with both TensorRT for RTX and DirectML. The fallback order would be: TensorRT for RTX first (about 200 MB, builds engines in seconds, needs Ampere or newer, and the RTX A2000 is Ampere), then DirectML for AMD and Intel, then CPU.
   - The CUDA and TensorRT execution providers are out: cuDNN alone is a 436 MB download.
   - We decide in M5, with numbers.
3. **The zero-copy GPU path is harder than the brief assumes.** Desktop Duplication hands us D3D11 textures, but:
   - DirectML in ort takes D3D12 resources.
   - CUDA needs the texture registered and then copied into linear memory.
   - On this laptop, the panel's frames live on the Intel GPU.
   - Neverclick meets the speed bar with a CPU-only ONNX Runtime and a SIMD library. So the plan makes the CPU path the default, and treats zero-copy GPU as an M5 experiment.
4. **A Tauri overlay will not "just work".**
   - `show()` takes focus after the first show.
   - Click-through is whole-window only. That is fine for us.
   - Mixed-DPI placement is buggy.
   - Spike A tests the workarounds. If they fail, the native overlay wins by default.
5. **enigo may click on the wrong monitor** on Windows, for any monitor other than the primary. Spike A checks it. A `SendInput` path written against the `windows` crate is about 40 lines if needed.
6. **ort has no stable 2.0 release**, only `2.0.0-rc.15`.
   - Its default build downloads ONNX Runtime from `cdn.pyke.io` at build time. That does not break the no-network-at-runtime rule, but it makes builds depend on that CDN.
   - Proposal for M2: an explicit fetch script that checks SHA-256, like the model script, plus `ORT_LIB_PATH`.
7. **hunt-n-peck (really [hunt-and-peck](https://github.com/zsims/hunt-and-peck)) has no licence.** We take ideas only, and write the label algorithm from scratch or from Vimium's.

## Open questions for you

All answered. Questions 2–5 were answered on 2026-11-10.

1. **Container build and Microsoft licence.**
   - May I start Docker Desktop and build the devcontainer once, to check the Dockerfile works? The image download is large.
   - May I then run the first `cargo xwin` build? It accepts [Microsoft's licence](https://go.microsoft.com/fwlink/?LinkId=2086102) for the MSVC runtime and Windows SDK, which you already use through Visual Studio 2026 Professional.
   - **Answer:** yes to both; the licence was accepted on 2026-11-02.
2. **GitHub repository.** Which owner and name, and is it public from M0? CI and the CLA check both need it. The brief also says to check that "hootkey" is still free on GitHub and crates.io first.
   - **Answer:** `mathiasi/hootkey`, private to start with. The name is checked on crates.io before the repository is created.
3. **CLA.**
   - Who receives the rights: you personally, or a company?
   - Is Harmony Option Five acceptable?
   - Is CLA Assistant's hosted signature store (run by SAP, in the EU) acceptable?
   - **Answer:**
     - The rights go to you personally, and the agreement is governed by Danish law.
     - The text is Harmony Option Five. It allows any outbound licence, which covers the paid or App Store relicensing the brief mentions.
     - The tool is hosted CLA Assistant. It stores GitHub usernames and signature dates.
     - `CONTRIBUTING.md` and the CLA's settings are in. Assembling the text and connecting CLA Assistant were deferred to before the repository goes public or takes an outside contribution ([issue #3](https://github.com/mathiasi/hootkey/issues/3)). You don't sign your own CLA.
4. **Two processes.** Should we plan, from M1, for a small native core process plus a separate Tauri settings/calibration process, as Neverclick does? Only the core would need `uiAccess`, signing and Program Files. The webview would stay off the hot path entirely, and the core would own the tray icon.
   - **Answer:** yes, from M1 (see Workspace layout). The reasons:
     - Spike A put the overlay in the native core (D-011), so the webview has no job on the hot path.
     - The always-running core stays near 100 MB instead of carrying WebView2's ~480 MB and ten processes (Spike A idle cost).
     - A webview crash can't take the hotkey down.

     The costs are a small named-pipe protocol, two binaries to build and install, and a tray icon written outside Tauri.
5. **Gaze model licences.** If no face detector exists whose training data is also permissively licensed, is permissively licensed *weights* enough? This decides whether M4 is feasible as written.
   - **Answer:** yes, for the free GPL edition, so M4 stays feasible as written. The conditions:
     - `MODELS.md` records each model's training datasets and their terms, as well as the weights' licence.
     - Before any paid or App Store edition, the model is replaced or a lawyer is asked. It is legally unsettled whether weights inherit their training data's non-commercial terms, and the risk sits with commercial use.
     - On macOS, M4 first checks whether Apple's Vision framework (face landmarks and head pose) can stand in for shipped models. If it can, an App Store build ships no face model at all.
     - On Windows, the built-in face detector gives only face boxes, so a landmark model is still needed.
6. **Your time for the spikes.** About 20 minutes at the machine for Spike A (mostly automated, plus the menu checks) and about 45 minutes for Spike B (scripted scenarios, then 30 minutes of normal use). I'll give exact commands when each one is built.
   - **Answer:** the spikes were run by the agent, with you hands-off for each run. You confirm each hands-off run first.
