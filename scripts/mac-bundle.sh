#!/usr/bin/env bash
# Wraps a macOS executable in a minimal agent app, with no Dock icon:
#
#   scripts/mac-bundle.sh <executable> <app-path> <identifier> [version]
#
# The app's name is the app path's, without .app: Hootkey.app is "Hootkey".
# The version goes in Info.plist; without one, it is the workspace's, from
# Cargo.toml. MACOSX_DEPLOYMENT_TARGET, 14.0 if unset, is the app's minimum
# macOS. Anything at the app path is replaced.
#
# It doesn't sign the app. scripts/mac-build.sh signs it with the
# development certificate (D-029), and the release workflow with the release
# certificate (D-060).
set -euo pipefail

if [[ $# -lt 3 || $# -gt 4 ]]; then
    echo "usage: mac-bundle.sh <executable> <app-path> <identifier> [version]" >&2
    exit 2
fi
exe="$1"
app="$2"
id="$3"
repo_root="$(cd "$(dirname "$0")/.." && pwd)"

# The version in Cargo.toml's [workspace.package], which every crate
# inherits and release-please bumps.
workspace_version() {
    awk '
        /^\[/ { section = $0 }
        section == "[workspace.package]" && $1 == "version" {
            gsub(/"/, "", $3)
            print $3
            exit
        }' "$repo_root/Cargo.toml"
}
version="${4:-$(workspace_version)}"
if [[ -z "$version" ]]; then
    echo "mac-bundle: no version given, and none in Cargo.toml's [workspace.package]" >&2
    exit 1
fi

name="$(basename "$exe")"
title="$(basename "$app" .app)"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$exe" "$app/Contents/MacOS/$name"
# Hootkey's icon, which System Settings shows beside its permissions
# (D-055). scripts/brand-icons.py draws it.
icon=""
if [[ "$name" == hootkey ]]; then
    mkdir -p "$app/Contents/Resources"
    cp "$repo_root/assets/brand/app-icon/Hootkey.icns" "$app/Contents/Resources/"
    icon="<key>CFBundleIconFile</key><string>Hootkey</string>"
fi
# Why the app wants the camera, which macOS shows when it asks. macOS ends an
# app that asks without this line.
camera=""
if [[ "$name" == mac-headpose ]]; then
    camera="<key>NSCameraUsageDescription</key><string>This test finds out which display you face. The picture stays in memory and is never saved.</string>"
elif [[ "$name" == hootkey ]]; then
    camera="<key>NSCameraUsageDescription</key><string>Hootkey shows hints on the display you face, which the camera tells. The picture stays in memory and is never saved.</string>"
fi
cat >"$app/Contents/Info.plist" <<EOF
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
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>LSMinimumSystemVersion</key>
    <string>${MACOSX_DEPLOYMENT_TARGET:-14.0}</string>
    <key>LSUIElement</key>
    <true/>
    $icon
    $camera
</dict>
</plist>
EOF
echo "$app"
