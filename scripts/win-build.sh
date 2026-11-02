#!/usr/bin/env bash
# Cross-compile for Windows inside the devcontainer and copy the resulting
# .exe files to out/windows/, where the Windows host can run them.
#
#   scripts/win-build.sh [cargo build args...]
#   scripts/win-build.sh --release --manifest-path spikes/capture-dirty-rects/Cargo.toml
set -euo pipefail

target=x86_64-pc-windows-msvc
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"

profile=debug
for arg in "$@"; do
    if [[ "$arg" == "--release" ]]; then
        profile=release
    fi
done

cargo xwin build --target "$target" "$@"

out="$repo_root/out/windows"
mkdir -p "$out"
find "$target_dir/$target/$profile" -maxdepth 1 -name '*.exe' -exec cp -v {} "$out/" \;
