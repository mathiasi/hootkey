#!/usr/bin/env bash
# Cross-compile for macOS inside the devcontainer and put the results in
# out/macos/, where the Mac host runs them. Run it through scripts/mac-dev.sh,
# which mounts the Mac's SDK and the signing volume into the container:
#
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh [--bundle] [cargo build args...]
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --release --manifest-path spikes/x/Cargo.toml
#
# Executables are signed with a self-signed development certificate, created
# on first use in the hootkey-signing volume. Their designated requirement is
# then the identifier (dev.hootkey.<name>, without a hootkey- prefix) plus
# that certificate. It's the same for every build, so permissions granted to
# one build carry over to the next (spikes/mac-permission-check checked it),
# which the linker's ad hoc signatures, new with every build, don't allow.
#
# --bundle wraps each executable in out/macos/<name>.app, a minimal agent app
# with no Dock icon; the app's own is Hootkey.app. macOS charges permissions
# such as Accessibility to the app a binary runs in: for a bare binary
# started from a terminal, that's the terminal. A bundle started with open
# gets its own.
#
# --test-binaries builds the tests instead, for scripts/mac-test.sh: it copies
# them to out/macos/tests/ and lists each one with the folder to run it in.
#
# clang-23 drives LLVM 23's Mach-O linker (ld64.lld-23) against the SDK; both
# come from .devcontainer/mac.Dockerfile.
set -euo pipefail

target=aarch64-apple-darwin
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
out="$repo_root/out/macos"
llvm=23
signing_dir=/home/vscode/signing
cert="$signing_dir/hootkey-development.pem"

mode=build
bundle=false
cargo_args=()
for arg in "$@"; do
    case "$arg" in
        --bundle) bundle=true ;;
        --test-binaries) mode=test ;;
        *) cargo_args+=("$arg") ;;
    esac
done

# The newest SDK by default. MACOS_SDK picks another from /opt/macos-sdks.
sdk="/opt/macos-sdks/${MACOS_SDK:-MacOSX.sdk}"
if [[ ! -d "$sdk" ]]; then
    echo "mac-build: no macOS SDK at $sdk; run this through scripts/mac-dev.sh," \
        "and see 'ls /opt/macos-sdks' for the SDKs there" >&2
    exit 1
fi
ld64="/usr/bin/ld64.lld-$llvm"
if [[ ! -x "$ld64" ]]; then
    echo "mac-build: $ld64 not found; run 'scripts/mac-dev.sh rebuild'" \
        "to get the image with LLVM $llvm" >&2
    exit 1
fi

# rustc and clang both read SDKROOT. Rust's minimum for this target is 11.0.
export SDKROOT="$sdk"
export MACOSX_DEPLOYMENT_TARGET=11.0
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="clang-$llvm"
# -fuse-ld=lld plus --ld-path, not -fuse-ld=<path>: the linker is named
# ld64.lld-23, and given a path with that name clang doesn't recognise it as
# lld and passes flags ld64.lld rejects ("must specify -platform_version").
export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS="-C link-arg=--target=arm64-apple-macos$MACOSX_DEPLOYMENT_TARGET -C link-arg=-fuse-ld=lld -C link-arg=--ld-path=$ld64"

# Fields of cargo's JSON messages, one message per line.
re_executable='"executable":"([^"]*)"'
re_manifest='"manifest_path":"([^"]*)"'
# A test binary's profile says test; a target's own "test":true only says
# that cargo test builds it, as it does a program its tests run.
re_test='"profile":[{][^}]*"test":true'

# Runs a command, showing its output only if it fails.
quiet() {
    local output
    if ! output="$("$@" 2>&1)"; then
        echo "$output" >&2
        return 1
    fi
}

ensure_certificate() {
    if [[ ! -d "$signing_dir" ]]; then
        echo "mac-build: $signing_dir isn't mounted; run 'scripts/mac-dev.sh rebuild'" >&2
        exit 1
    fi
    if [[ ! -f "$cert" ]]; then
        (umask 077 && quiet rcodesign generate-self-signed-certificate \
            --person-name "Hootkey Development" --validity-days 3650 \
            --pem-unified-file "$cert")
        echo "mac-build: created the signing certificate $cert"
    fi
}

sign_executable() {
    local exe="$1" name="$2" id="$3"
    local dest="$out/$name"
    # A new file rather than an overwrite: macOS caches a binary's signature,
    # and SIGKILLs one that was changed in place (exit 137).
    quiet rcodesign sign --pem-file "$cert" --binary-identifier "$id" "$exe" "$dest.tmp"
    mv -f "$dest.tmp" "$dest"
    echo "$dest"
}

make_bundle() {
    local exe="$1" name="$2" id="$3"
    # The app itself is Hootkey.app, the name System Settings lists it by.
    # Spikes and examples keep their executable's name.
    local title="$name"
    [[ "$name" == hootkey ]] && title=Hootkey
    local app="$out/$title.app" tmp="$out/.$title.app.tmp"
    rm -rf "$tmp"
    mkdir -p "$tmp/Contents/MacOS"
    cp "$exe" "$tmp/Contents/MacOS/$name"
    # Hootkey's icon, which System Settings shows beside its permissions
    # (D-055). scripts/brand-icons.py draws it.
    local icon=""
    if [[ "$name" == hootkey ]]; then
        mkdir -p "$tmp/Contents/Resources"
        cp "$repo_root/assets/brand/app-icon/Hootkey.icns" "$tmp/Contents/Resources/"
        icon="<key>CFBundleIconFile</key><string>Hootkey</string>"
    fi
    cat >"$tmp/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>$id</string>
    <key>CFBundleName</key>
    <string>$title</string>
    <key>CFBundleExecutable</key>
    <string>$name</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.0.0</string>
    <key>CFBundleVersion</key>
    <string>0</string>
    <key>LSMinimumSystemVersion</key>
    <string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>LSUIElement</key>
    <true/>
    $icon
</dict>
</plist>
EOF
    # The identifier comes from Info.plist.
    quiet rcodesign sign --pem-file "$cert" "$tmp"
    rm -rf "$app"
    mv "$tmp" "$app"
    echo "$app"
}

build() {
    ensure_certificate
    local line exe name short id
    # Only the executables this build produced, as cargo reports them: the
    # target directory is shared, so it also holds other builds' executables.
    cargo build --target "$target" --message-format=json-render-diagnostics "${cargo_args[@]}" |
        while IFS= read -r line; do
            [[ $line =~ $re_executable ]] || continue
            exe="${BASH_REMATCH[1]}"
            name="$(basename "$exe")"
            # hootkey-bench becomes dev.hootkey.bench. Identifiers allow
            # letters, digits, hyphens and dots, not underscores.
            short="${name#hootkey-}"
            id="dev.hootkey.${short//_/-}"
            if [[ "$bundle" == true ]]; then
                make_bundle "$exe" "$name" "$id"
            else
                sign_executable "$exe" "$name" "$id"
            fi
        done
}

build_tests() {
    local tests="$out/tests" line exe dir name
    # Emptied first, so a removed test doesn't linger, and every binary is a
    # new file (see sign_executable).
    rm -rf "$tests"
    mkdir -p "$tests"
    : >"$tests/manifest.tsv"
    cargo test --no-run --target "$target" --message-format=json-render-diagnostics "${cargo_args[@]}" |
        while IFS= read -r line; do
            [[ $line =~ $re_test ]] || continue
            [[ $line =~ $re_executable ]] || continue
            exe="${BASH_REMATCH[1]}"
            [[ $line =~ $re_manifest ]] || continue
            # cargo test runs each test binary in its package's folder.
            dir="$(dirname "${BASH_REMATCH[1]}")"
            name="$(basename "$exe")"
            cp "$exe" "$tests/$name"
            printf '%s\t%s\n' "$name" "$dir" >>"$tests/manifest.tsv"
        done
    echo "mac-build: $(wc -l <"$tests/manifest.tsv") test binaries in $tests"
}

mkdir -p "$out"
case "$mode" in
    build) build ;;
    test) build_tests ;;
esac
