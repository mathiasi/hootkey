#!/usr/bin/env bash
# Runs the devcontainer on macOS with Apple's container CLI
# (https://github.com/apple/container), which the devcontainers CLI and VS Code
# don't support. It follows .devcontainer/devcontainer.json: the same
# Dockerfile, named volumes, environment and post-create step.
#
#   scripts/mac-dev.sh up            build the image if needed, start the container
#   scripts/mac-dev.sh exec CMD...   run CMD in the container, in the current directory
#   scripts/mac-dev.sh shell         open a shell in the container
#   scripts/mac-dev.sh rebuild       recreate the container, building the image
#                                    first if a Dockerfile changed
#   scripts/mac-dev.sh down          stop the container
#
# exec and shell start the container first if needed. The main checkout is
# mounted at its own path, so the current directory is the same inside and
# out, and git works in worktrees too (their .git points into the main
# checkout by absolute path). Build output stays in the hootkey-target volume.
#
# The image is .devcontainer/Dockerfile with .devcontainer/mac.Dockerfile
# appended: LLVM 23, Rust's aarch64-apple-darwin target and rcodesign. The
# container also gets the Mac's Command Line Tools SDKs, read-only at
# /opt/macos-sdks; they are never copied into the image. scripts/mac-build.sh
# links macOS binaries with them.
#
# HOOTKEY_DEV_CPUS and HOOTKEY_DEV_MEMORY size the container and the image
# builder. They default to every core and 8g: container's own defaults
# (4 CPUs and 1 GB per container, 2 CPUs and 2 GB for the builder) are too
# small to compile Rust.
set -euo pipefail

name=hootkey-dev
cpus="${HOOTKEY_DEV_CPUS:-$(sysctl -n hw.ncpu)}"
memory="${HOOTKEY_DEV_MEMORY:-8g}"
# A build with the Mac layer peaked at 17 GB (2026-11-14).
need_gb=19

repo_root="$(cd "$(dirname "$0")/.." && pwd -P)"
main_root="$(dirname "$(git -C "$repo_root" rev-parse --path-format=absolute --git-common-dir)")"
dockerfile="$repo_root/.devcontainer/Dockerfile"
mac_dockerfile="$repo_root/.devcontainer/mac.Dockerfile"
# Tagged by both files' content, so a change to either is noticed.
image="$name:$(cat "$dockerfile" "$mac_dockerfile" | shasum -a 256 | cut -c1-12)"
sdks=/Library/Developer/CommandLineTools/SDKs
# Bump when create() changes, so up notices containers made before the change.
made_from="$image config 4"

usage() {
    echo "usage: scripts/mac-dev.sh up | exec CMD... | shell | rebuild | down" >&2
    exit 2
}

container_exists() { container ls --all --quiet | grep -qx "$name"; }
container_running() { container ls --quiet | grep -qx "$name"; }

# Set by build, so the EXIT trap can clean up after a failed build too: the
# builder's state before the build, and a scratch folder. A builder this
# script creates is deleted along with its cache: the image already holds
# everything, and the cache took 7.4 GB.
builder_before=
scratch=

restore_builder() {
    case "$builder_before" in
        absent) container builder delete --force >/dev/null 2>&1 || true ;;
        stopped) container builder stop >/dev/null 2>&1 || true ;;
    esac
    builder_before=
}

cleanup() {
    restore_builder
    if [[ -n "$scratch" ]]; then rm -rf "$scratch"; fi
}

# Where container keeps its images: its app root, which may be a link to
# another disk. container's own default if it doesn't say.
container_store() {
    local root
    root="$(container system status 2>/dev/null | sed -n 's/^paths\.appRoot[[:space:]]*//p')" || true
    echo "${root:-$HOME/Library/Application Support/com.apple.container}"
}

build() {
    # The builder's cache, the image and its unpacked copy all exist at once
    # near the end of a build; a build of the shared Dockerfile alone ran out
    # of space with 14 GB free. Exporting the image to a file and loading it
    # after deleting the builder would avoid that, but container 1.5.0 never
    # writes the file for --output type=oci,dest=..., and type=tar is a plain
    # filesystem that image load rejects.
    local store free_kb free_gb
    store="$(container_store)"
    free_kb="$(df -k "$store/" 2>/dev/null | awk 'NR == 2 { print $4 }')" || true
    if [[ -z "$free_kb" ]]; then
        store="$HOME"
        free_kb="$(df -k "$store" | awk 'NR == 2 { print $4 }')"
    fi
    free_gb=$((free_kb / 1024 / 1024))
    if ((free_gb < need_gb)); then
        echo "mac-dev: building the image needs about $need_gb GB free;" \
            "only $free_gb GB is, on the disk with $store" >&2
        exit 1
    fi
    if container ls --quiet | grep -qx buildkit; then
        builder_before=running
    elif container ls --all --quiet | grep -qx buildkit; then
        builder_before=stopped
    else
        builder_before=absent
    fi
    scratch="$(mktemp -d)"
    trap cleanup EXIT
    { cat "$dockerfile"; echo; cat "$mac_dockerfile"; } >"$scratch/Dockerfile"
    # The sizes only apply when this starts the builder.
    container build --cpus "$cpus" --memory "$memory" \
        --tag "$image" --file "$scratch/Dockerfile" "$repo_root/.devcontainer"
    cleanup
    scratch=
}

# Images this script built from older Dockerfiles. Each holds about 5 GB.
remove_old_images() {
    local old
    for old in $(container image ls | awk -v name="$name" -v tag="${image#*:}" \
        '$1 == name && $2 != tag { print $1 ":" $2 }'); do
        container image rm "$old" >/dev/null && echo "mac-dev: removed $old"
    done
}

create() {
    local volume
    # hootkey-signing holds mac-build.sh's development certificate, apart from
    # build output so that cargo clean can't delete it.
    for volume in hootkey-target hootkey-xwin-cache hootkey-signing; do
        container volume inspect "$volume" >/dev/null 2>&1 \
            || container volume create "$volume" >/dev/null
    done
    local sdk_mount=()
    if [[ -d "$sdks" ]]; then
        sdk_mount=(--mount "type=bind,source=$sdks,target=/opt/macos-sdks,readonly")
    else
        echo "mac-dev: no Command Line Tools SDK at $sdks;" \
            "scripts/mac-build.sh won't be able to link" >&2
    fi
    container run --detach --init --name "$name" --user vscode \
        --label "hootkey.made-from=$made_from" \
        --cpus "$cpus" --memory "$memory" \
        --volume "$main_root:$main_root" \
        ${sdk_mount[@]+"${sdk_mount[@]}"} \
        --mount type=volume,source=hootkey-target,target=/home/vscode/target \
        --mount type=volume,source=hootkey-xwin-cache,target=/home/vscode/xwin-cache \
        --mount type=volume,source=hootkey-signing,target=/home/vscode/signing \
        --env CARGO_TARGET_DIR=/home/vscode/target \
        --env XWIN_CACHE_DIR=/home/vscode/xwin-cache \
        --workdir "$main_root" \
        "$image" sleep infinity >/dev/null
    # devcontainer.json's postCreateCommand. The checkout shows up owned by
    # root inside, so git needs it and every worktree under it marked safe.
    container exec --user vscode "$name" bash -c "
        sudo chown vscode:vscode /home/vscode/target /home/vscode/xwin-cache /home/vscode/signing &&
        chmod 700 /home/vscode/signing &&
        sudo git config --system --add safe.directory '$main_root' &&
        sudo git config --system --add safe.directory '$main_root/*'"
}

recreate() {
    if container_exists; then
        container_running && container stop "$name" >/dev/null
        container rm "$name" >/dev/null
    fi
    create
}

up() {
    container image inspect "$image" >/dev/null 2>&1 || build
    if ! container_exists; then
        create
        return
    fi
    if ! container inspect "$name" | grep -qF "\"$made_from\""; then
        echo "mac-dev: $name was made from an older Dockerfile or script;" \
            "run 'scripts/mac-dev.sh rebuild' to update it" >&2
    fi
    container_running || container start "$name" >/dev/null
}

run_in_container() {
    up
    local dir="$PWD"
    case "$(pwd -P)/" in
        "$main_root"/*) dir="$(pwd -P)" ;;
        *) dir="$repo_root" ;;
    esac
    local flags=(--user vscode --workdir "$dir")
    if [[ -t 0 ]]; then flags+=(--interactive); fi
    if [[ -t 0 && -t 1 ]]; then flags+=(--tty); fi
    container exec "${flags[@]}" "$name" "$@"
}

# Without the service every container command fails, and up would take a
# missing image for a reason to build.
case "${1:-}" in
    up | exec | shell | rebuild | down)
        if ! container system status >/dev/null 2>&1; then
            echo "mac-dev: Apple's container service isn't running;" \
                "start it with 'container system start'" >&2
            exit 1
        fi
        ;;
esac

case "${1:-}" in
    up) up ;;
    exec)
        shift
        [[ $# -gt 0 ]] || usage
        run_in_container "$@"
        ;;
    shell) run_in_container bash ;;
    rebuild)
        # Build first, so a failed build leaves the old container usable.
        container image inspect "$image" >/dev/null 2>&1 || build
        recreate
        remove_old_images
        ;;
    down) container_running && container stop "$name" >/dev/null || true ;;
    *) usage ;;
esac
