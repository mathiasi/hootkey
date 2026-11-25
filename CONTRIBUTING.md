# Contributing to Hootkey

Thanks for wanting to help. Hootkey is early: the first usable version (milestone M1: hints from accessibility, on Windows) is done, and vision (M2) is being planned. The plan lives in [docs/PLAN.md](docs/PLAN.md), and every design decision, with the measurements behind it, is in [docs/DECISIONS.md](docs/DECISIONS.md).

## Before your first pull request: the CLA

Hootkey is licensed under GPL-3.0-or-later. Every contributor also signs a contributor licence agreement (CLA) once, before their first pull request is merged. [CLA.md](CLA.md) has the details.

**Why a CLA:** it lets the project relicense contributions later, for example to publish in the Mac App Store or to offer a paid edition. Neither is possible under the GPL alone.

**What you keep:**
- You keep the copyright in your contribution; the CLA is a licence, not an assignment.
- The CLA promises that anything the project relicenses stays available under the licence it was contributed under, so your contribution can always be used under the GPL.

**How you sign:** CLA Assistant comments on your first pull request with a link. You sign with your GitHub account, and the check turns green.

If your contribution includes material you don't own the copyright to, see "Material you don't own" in [CLA.md](CLA.md) before you open the pull request.

## Development setup

Everything is built inside a devcontainer ([.devcontainer/](.devcontainer/)), so nothing needs to be installed on your own machine except Docker.

- **VS Code:** open the folder and choose "Reopen in Container".
- **Any editor:** `npx @devcontainers/cli up --workspace-folder .`, then run commands inside the container.

The container pins the toolchain from [rust-toolchain.toml](rust-toolchain.toml), plus cargo-deny and cargo-xwin.

### Windows binaries

Windows binaries are cross-compiled in the container with cargo-xwin, and run on a Windows host:

```bash
bash scripts/win-build.sh --release
```

It copies each `.exe` to `out/windows/`.

The first cargo-xwin build downloads Microsoft's MSVC runtime and Windows SDK. Running it means you accept [Microsoft's licence](https://go.microsoft.com/fwlink/?LinkId=2086102) for them.

## Checks

CI runs these on Windows, macOS and Linux. Run them before you push:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo deny check
bash scripts/check-spdx.sh
```

## Code rules

- **Licence header:** every `.rs` file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- **No `unwrap` or `expect`** outside tests. Return errors instead.
- **`unsafe` is denied** by the workspace lints. A file that needs it says so at its top, with the reason: `#![allow(unsafe_code, reason = "...")]`. Crates without any forbid it.
- **Every `unsafe` block** gets a `// SAFETY:` comment saying why it is sound.
- **Clippy warnings fail CI.** The lints are set in the workspace `Cargo.toml`.
- **Dependencies must be permissively licensed** (MIT, Apache-2.0, BSD and similar; see [deny.toml](deny.toml)). That keeps relicensing possible. A dependency that needs anything else needs an entry in `docs/DECISIONS.md` first.
- **Models and datasets** follow the same rule. Each model is recorded in [docs/MODELS.md](docs/MODELS.md) with its source, licence, training data and SHA-256.
- **Hot-path changes need numbers.** Anything that could change hotkey-to-hints latency comes with a measurement.

## Pull requests

- Keep commits small, and make each one compile.
- Describe what changed and why, and how you tested it. For anything you could only test on particular hardware, say which machine and monitors.
- Spikes in `spikes/` are throwaway measurement tools. They sit outside the workspace and outside CI ([D-003](docs/DECISIONS.md)).
