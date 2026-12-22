# Contributing to Hootkey

Thanks for wanting to help. Hootkey is early: hints from accessibility (milestone M1) and vision (M2) are done on Windows, and both are on macOS too (M3). Choosing the monitor with a webcam (M4) is under way. The plan lives in [docs/PLAN.md](docs/PLAN.md), and every design decision, with the measurements behind it, is a file in [docs/decisions/](docs/decisions/) ([docs/DECISIONS.md](docs/DECISIONS.md) says how they are named and added).

## Before your first pull request: the CLA

Hootkey is licensed under GPL-3.0-or-later. Every contributor also signs a contributor licence agreement (CLA) once, before their first pull request is merged. [CLA.md](CLA.md) has the details.

**Not open yet:** the CLA isn't in force ([issue #3](https://github.com/mathiasi/hootkey/issues/3)), so for now only collaborators can open pull requests. Issues are welcome: open one for a bug or an idea.

**Why a CLA:** it lets the project relicense contributions later, for example to publish in the Mac App Store or to offer a paid edition. Neither is possible under the GPL alone.

**What you keep:**
- You keep the copyright in your contribution; the CLA is a licence, not an assignment.
- The CLA promises that anything the project relicenses stays available under the licence it was contributed under, so your contribution can always be used under the GPL.

**How you sign:** CLA Assistant comments on your first pull request with a link. You sign with your GitHub account, and the check turns green.

If your contribution includes material you don't own the copyright to, see "Material you don't own" in [CLA.md](CLA.md) before you open the pull request.

## Development setup

Everything is built inside a devcontainer ([.devcontainer/](.devcontainer/)), so nothing needs to be installed on your own machine except Docker, or Apple's container on a Mac.

- **VS Code:** open the folder and choose "Reopen in Container".
- **Any editor:** `npx @devcontainers/cli up --workspace-folder .`, then run commands inside the container.
- **macOS with Apple's [container](https://github.com/apple/container):** see below.

The container pins the toolchain from [rust-toolchain.toml](rust-toolchain.toml), plus cargo-deny and cargo-xwin.

### macOS with Apple's container

The devcontainers CLI and VS Code don't support Apple's container, so [scripts/mac-dev.sh](scripts/mac-dev.sh) runs the same image, volumes and setup with the `container` CLI. The image adds a Mac layer, [.devcontainer/mac.Dockerfile](.devcontainer/mac.Dockerfile), for building macOS binaries (see below). Start the container once:

```bash
scripts/mac-dev.sh up
```

Then run commands in it from anywhere in the checkout, including worktrees:

```bash
scripts/mac-dev.sh exec cargo test --workspace
```

- `scripts/mac-dev.sh shell` opens a shell in the container, and `down` stops it.
- `rebuild` recreates the container, and builds a new image first if either Dockerfile changed. Run it when `up` warns that the container is out of date. It removes the images it built from older Dockerfiles.
- If the `container` service isn't running, start it with `container system start`.
- The container gets every core and 8 GB of memory, because `container`'s defaults are too small for Rust. `HOOTKEY_DEV_CPUS` and `HOOTKEY_DEV_MEMORY` change that.
- Building the image takes about 7 minutes and peaks at about 17 GB of disk, so the script refuses to start with less than 19 GB free. The builder is deleted afterwards. Once built, the image takes about 7 GB, and the build output grows from there in the `hootkey-target` volume.

### macOS binaries

macOS binaries are cross-compiled in the same container and run on the Mac:

```bash
scripts/mac-dev.sh exec bash scripts/mac-build.sh --release
```

It signs each executable it builds and copies it to `out/macos/`.

- To lint Mac-only code, add `--target aarch64-apple-darwin` to the clippy check below. That needs no SDK.
- Linking needs Apple's macOS SDK. `scripts/mac-dev.sh` mounts the SDKs from your Mac's Command Line Tools (`xcode-select --install`) read-only into the container. They are never copied into the image or the repository.
- The Mac layer adds LLVM 23 from apt.llvm.org, whose linker reads the newest SDK; Debian's LLVM 19 can't read the macOS 27 SDK. LLVM 19 stays the default for the Windows build. The build uses the newest SDK in your Command Line Tools, and `MACOS_SDK` picks another one, such as `MACOS_SDK=MacOSX26.sdk`.

**Signing.** Executables are signed with `rcodesign` and a self-signed development certificate, which is created on first use and kept in the `hootkey-signing` volume. The identifier is `dev.hootkey.<name>`, without a `hootkey-` prefix, so `hootkey-bench` becomes `dev.hootkey.bench`. The signature's designated requirement, the identifier plus that certificate, is the same for every build. That means a permission such as Accessibility, once granted, survives rebuilds; the linker's ad hoc signatures are new each time. [spikes/mac-permission-check](spikes/mac-permission-check/src/main.rs) checked this on macOS 27.0.1 and 27.2.1. Delete the certificate and every grant has to be given again.

**Apps.** A bare binary started from a terminal asks for permissions as that terminal. `--bundle` instead wraps each executable in a minimal `out/macos/<name>.app` with no Dock icon, which asks for them as itself:

```bash
scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle -p hootkey-bench
open -W -n --stdout "$(tty)" --stderr "$(tty)" out/macos/hootkey-bench.app --args ...
```

**Tests.** `scripts/mac-test.sh` builds the tests for macOS in the container, then runs the test programs on the Mac, all at once, each in its package's folder. On an M1 that is about 3 s instead of 17 s, after the build.

- **Arguments before `--`** go to cargo, as in `scripts/mac-test.sh -p hootkey-core`.
- **Those after `--`** go to the test programs, as in `scripts/mac-test.sh -p hootkey-core -- labels`. The programs then run one after another and show their output as it comes, so a measurement has nothing else beside it.
- **Doc tests** only run in the container, with `scripts/mac-dev.sh exec bash scripts/test.sh`.

### Windows binaries

Windows binaries are cross-compiled in the container with cargo-xwin, and run on a Windows host:

```bash
bash scripts/win-build.sh --release
```

It copies each `.exe` to `out/windows/`.

The first cargo-xwin build downloads Microsoft's MSVC runtime and Windows SDK. Running it means you accept [Microsoft's licence](https://go.microsoft.com/fwlink/?LinkId=2086102) for them.

### The uiAccess build on Windows

The default build can't see apps that run as administrator. Windows keeps a normal program from reading their windows, sending them clicks, or even seeing a key typed while one is in front, so the hotkey does nothing over them. Windows' own popups, such as Start and notifications, are drawn above its hints.

A second build fixes both ([D-048](docs/decisions/2026-12-03-D-048.md)). It is the same code with `uiAccess` in its manifest. Windows starts such a program only when a certificate it trusts signed it, and when it runs from Program Files. So you sign it with a key of your own, on the Windows host, with the MSVC toolchain installed:

```powershell
.\scripts\win-uiaccess.ps1 -NewCertificate
```

- **The build:** it builds `hootkey.exe` with `HOOTKEY_UIACCESS=1` in `target\uiaccess`, then signs it to `out\windows\uiaccess\`.
- **The key:** `-NewCertificate` is only needed the first time. It makes "CN=Hootkey local signing" in your own certificate store, with a key that can't be exported, valid for 5 years (`-Years`). The script's header says what that certificate can do.
- **No network:** nothing is sent anywhere, not even to a timestamp server, so the signature stops counting when the certificate expires.

Then, from an administrator's PowerShell:

```powershell
.\scripts\win-uiaccess-install.ps1
```

It puts the certificate in `LocalMachine\Root` the first time, after asking you. Then it copies the signed build to `C:\Program Files\Hootkey\`, checking the signature on the copy there. If any step fails, the old build stays, and a certificate it just trusted is taken out again. Start it from a normal PowerShell or from Explorer, not from the administrator's shell. Only one Hootkey runs at a time, so quit the default build first.

- **What it runs as:** High integrity, but not as administrator.
- **Clicks on the tray icon** come from Explorer, a normal program, and so does the default build's `hootkey quit`. The build lets both messages through.
- **While the session is locked,** nothing runs, in either build.
- **Starting it:** scripts that start it with `std::process::Command` (`CreateProcess`) get error 740; it needs `ShellExecute`, which Explorer uses. PowerShell falls back to it, so its own `hootkey quit` runs with `uiAccess` too. It doesn't fall back when the output is captured, as in `$out = & hootkey.exe quit`.

## Checks

CI runs these on Windows, macOS and Linux. Run them before you push:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
bash scripts/test.sh
cargo deny check
bash scripts/check-spdx.sh
python3 scripts/crate-notices.py check
```

[scripts/test.sh](scripts/test.sh) runs the same tests as `cargo test --workspace --all-features --locked`, but every test program at once, with the doc tests beside them. cargo runs them one after another, and most of them wait on timers. On an i7-12700H that is about 4 s instead of 10 s, after the build.

- **`crate-notices.py`** needs Python 3.11 or later, which may be `python` on Windows, and both released targets' standard libraries: `rustup target add aarch64-apple-darwin x86_64-pc-windows-msvc`.
- **For one crate or one test,** use `cargo test -p <crate> [name]`.
- **Quit a Hootkey that runs from `target\debug` first,** as `cargo run` starts it: on Windows, the tests build `hootkey.exe` there too, and can't replace it while it runs.
- **A test must be able to run beside every other one,** also those of other crates. Put the process id in the name of a temporary folder, and don't count on a wait ending on time: a busy computer wakes threads late.

## Code rules

- **Licence header:** every `.rs` file starts with `// SPDX-License-Identifier: GPL-3.0-or-later`.
- **No `unwrap` or `expect`** outside tests. Return errors instead.
- **`unsafe` is denied** by the workspace lints. A file that needs it says so at its top, with the reason: `#![allow(unsafe_code, reason = "...")]`. Crates without any forbid it.
- **Every `unsafe` block** gets a `// SAFETY:` comment saying why it is sound.
- **Clippy warnings fail CI.** The lints are set in the workspace `Cargo.toml`.
- **Dependencies must be permissively licensed** (MIT, Apache-2.0, BSD and similar; see [deny.toml](deny.toml)). That keeps relicensing possible. A dependency that needs anything else needs a decision in `docs/decisions/` first.
- **A crate that ships no licence file** needs its text in `assets/crate-licenses/`, and an entry in [scripts/crate-notices.py](scripts/crate-notices.py) saying where it is from. CI fails without it.
- **Models and datasets** follow the same rule. Each model is recorded in [docs/MODELS.md](docs/MODELS.md) with its source, licence, training data and SHA-256.
- **Hot-path changes need numbers.** Anything that could change hotkey-to-hints latency comes with a measurement.

## Pull requests

- **Review the change before you open the pull request,** and review every fix too, before or after it is open. In Claude Code, run [`/pre-pr-review`](.claude/skills/pre-pr-review/SKILL.md); without it, go through the questions in that file yourself. Fix what the review finds, or say in the description why not. Pull requests from release-please and Dependabot don't need it.
- **The title is a [Conventional Commit](https://www.conventionalcommits.org/),** such as `feat: hints on the taskbar's previews` or `fix(a11y): a restart while vision holds the provider (D-059)`. Pull requests are squash-merged, so the title becomes the commit on main, and release-please builds the changelog and the next version from it. The PR title check fails a title without a type.
  - `feat` (a new feature), `fix` (a bug fix) and `perf` (faster) go in the changelog.
  - `docs`, `refactor`, `test`, `build`, `ci`, `chore`, `style` and `revert` don't.
  - A `!` after the type, as in `feat!:`, or a `BREAKING CHANGE:` line in the description, marks a breaking change.
  - A PR for a decision is titled by what it changes, with the decision's number at the end.
- The PR's description becomes the commit's body. Describe what changed and why, and how you tested it. For anything you could only test on particular hardware, say which machine and monitors.
- Keep commits small, and make each one compile.
- Spikes in `spikes/` are throwaway measurement tools. They sit outside the workspace and outside CI ([D-003](docs/decisions/2026-11-02-D-003.md)).

## Releases

Releases are made by [release-please](https://github.com/googleapis/release-please) and [.github/workflows/release.yml](.github/workflows/release.yml) ([D-060](docs/decisions/2026-12-09-D-060.md)):

1. Each merge to main updates a release PR, `chore(main): release <version>`, with the next version in `Cargo.toml` and `Cargo.lock` and its entry in `CHANGELOG.md`. Only `feat`, `fix` and `perf` changes start one. Before 1.0, `feat` bumps the minor version, and so does a breaking change.
2. Merging the release PR tags `v<version>` and publishes the GitHub Release. Before you do, check that [CodeQL](https://github.com/mathiasi/hootkey/actions/workflows/codeql.yml) has passed on main's newest commit, and that [code scanning](https://github.com/mathiasi/hootkey/security/code-scanning) has no open alerts. Pull requests don't get its Rust scan ([D-dv6q3](docs/decisions/2026-12-19-D-dv6q3.md)), and a run passes even when it finds something, so look at both.
3. The workflow then builds and attaches:
   - `hootkey-<version>-windows-x64.zip`: `hootkey.exe`, unsigned and with the C runtime inside it ([D-x6e8d](docs/decisions/2026-12-22-D-x6e8d.md)), and `models`, with the ONNX Runtime and face models that "Camera" needs. `scripts/fetch-models.ps1` downloads them, and the build fails if one is missing or doesn't match its SHA-256 ([docs/MODELS.md](docs/MODELS.md)).
   - `hootkey-<version>-macos-arm64.zip`: `Hootkey.app`, signed with the release certificate.
   - `SHA256SUMS.txt`, and a build-provenance attestation: `gh attestation verify <zip> --repo mathiasi/hootkey`.

Each zip also has `LICENSE`, `THIRD_PARTY_NOTICES.md`, and two files that [scripts/crate-notices.py](scripts/crate-notices.py) makes during the build: `THIRD_PARTY_CRATES.txt`, with the licences of the crates built into that platform's Hootkey, and `RUST_STANDARD_LIBRARY.html`, the Rust project's notices for its standard library.

- **The release certificate** is a self-signed one, in the `MACOS_SIGNING_PEM` secret as a PEM file with its key. Its designated requirement stays the same from release to release, so macOS keeps the permissions given to the last one. A new certificate means every user grants them again. Without the secret, the app is signed ad hoc, with a warning.
- **A failed build** can be run again for an existing release: Actions → Release → Run workflow, with the tag. It replaces the release's assets. For an older release, whose tag lacks files the workflow now uses, also pick its tag under "Use workflow from"; the build fails otherwise.
- **A PR that changes the release files** runs the builds and zips as a dry run, with nothing published. The zips are on the run's page.
