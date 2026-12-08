#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# How well hint labels stand apart from what is under them, for D-056 and
# D-057: each look's labels placed on a grid over white and dark pages, dark
# IDEs, photos, video and flat fields, on the Mac.
#
#   spikes/label-contrast/run.sh OUT_DIR
#
# 1. Gathers the backgrounds in OUT_DIR/bg: hootkey-bench's fixture pages,
#    light and dark, at 100% and 150%; two dark IDEs drawn by ide.py from
#    this repo's win.rs and screenshot by headless Chrome at 100% and 150%;
#    macOS's own wallpapers (its default aerial, Sonoma Horizon, and 8
#    thumbnails scaled to 1440 × 1440) and 6 frames of its Golden Gate aerial
#    video, at 1× and 2×. Nothing is downloaded and no screen is captured.
# 2. Runs contrast.py over them and 8 flat fields into OUT_DIR/contrast.json,
#    and prints its table.
# 3. Draws OUT_DIR/keyline-sheet.png and, if the app's Nunito is there,
#    OUT_DIR/soft-sheet.png: each look over the spots where today's label
#    fares worst. The Mac's system font stands in for Segoe UI.
#
# Needs Python 3 with Pillow and NumPy, Swift, and Google Chrome. About
# half a minute on an M-series Mac.
set -euo pipefail

out="${1:?usage: run.sh OUT_DIR}"
here="$(cd "$(dirname "$0")" && pwd -P)"
repo="$(cd "$here/../.." && pwd -P)"
fixtures="$repo/crates/hootkey-bench/fixtures"
chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
aerial="/System/Library/Wallpapers/.default/DefaultAerial.jpg"
horizon="/System/Library/Desktop Pictures/.wallpapers/Sonoma Horizon/Sonoma Horizon.heic"
thumbs="/System/Library/Desktop Pictures/.thumbnails"
video="/System/Library/Wallpapers/.default/Golden Gate.mov"
sf="/System/Library/Fonts/SFNS.ttf"
nunito="$repo/crates/hootkey-overlay/fonts/Nunito-ExtraBold.ttf"
for f in "$chrome" "$aerial" "$horizon" "$thumbs" "$video" "$sf"; do
    [[ -e "$f" ]] || { echo "missing: $f" >&2; exit 1; }
done
bg="$out/bg"
mkdir -p "$bg"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Dark IDEs, at 2560 × 1440 physical px.
for theme in vscode jetbrains; do
    first=$([[ $theme == vscode ]] && echo 380 || echo 560)
    python3 "$here/ide.py" "$repo/crates/hootkey-overlay/src/win.rs" "$theme" "$first" \
        > "$work/ide-$theme.html"
    for s in 1 1.5; do
        w=$(python3 -c "print(int(2560 / $s))")
        h=$(python3 -c "print(int(1440 / $s))")
        "$chrome" --headless=new --disable-gpu --hide-scrollbars --no-first-run \
            --no-default-browser-check --disable-extensions --mute-audio \
            "--user-data-dir=$work/profile" "--force-device-scale-factor=$s" \
            "--window-size=$w,$h" "--screenshot=$bg/ide-$theme-$s.png" \
            "file://$work/ide-$theme.html" >/dev/null 2>&1
    done
done

# Photos and video.
sips -s format png "$aerial" --out "$bg/aerial.png" >/dev/null
sips -s format png "$horizon" --out "$bg/horizon.png" >/dev/null
names=("Big Sur Coastline" "Catalina Sunset" "The Beach" "Tree"
    "Big Sur Night Grasses" "Catalina Clouds" "Big Sur Road" "Big Sur Mountains")
for n in "${names[@]}"; do
    sips -s format png -z 1440 1440 "$thumbs/$n.heic" --out "$bg/thumb-${n// /-}.png" >/dev/null
done
swift "$here/frames.swift" "$video" "$bg" 6

specs=()
for page in elements canvas; do
    for s in 100 150; do
        scale=$([[ $s == 100 ]] && echo 1 || echo 1.5)
        specs+=("white page:$scale:$fixtures/$page-light-$s.png")
        specs+=("dark page:$scale:$fixtures/$page-dark-$s.png")
    done
done
for theme in vscode jetbrains; do
    for s in 1 1.5; do specs+=("dark IDE:$s:$bg/ide-$theme-$s.png"); done
done
for f in "$bg"/aerial.png "$bg"/horizon.png "$bg"/thumb-*.png; do
    for s in 1 2; do specs+=("photo:$s:$f"); done
done
for f in "$bg"/video-*.png; do
    for s in 1 2; do specs+=("video:$s:$f"); done
done
for c in '#FFFFFF' '#1E1F22' '#8A4B2A' '#F5CF3A' '#5E5E5E' '#808080' '#8C6B00' '#FFD91A'; do
    specs+=("flat:1:$c")
done
python3 "$here/contrast.py" "$out/contrast.json" "${specs[@]}"
python3 "$here/contrast.py" --table "$out/contrast.json"

worst=("white page:1.5:$fixtures/elements-light-150.png"
    "dark page:1.5:$fixtures/elements-dark-150.png"
    "dark IDE:1.5:$bg/ide-vscode-1.5.png"
    "photo:2:$bg/aerial.png" "photo:2:$bg/horizon.png"
    "photo:2:$bg/thumb-Catalina-Sunset.png"
    "video:2:$bg/video-2.png" "video:2:$bg/video-4.png")
python3 "$here/sheet.py" "$out/keyline-sheet.png" "today,keyline,keyline+shadow" \
    "today=$sf,keyline=$sf,keyline+shadow=$sf" "${worst[@]}"
if [[ -f "$nunito" ]]; then
    python3 "$here/sheet.py" "$out/soft-sheet.png" "today,keyline,soft" \
        "today=$sf,keyline=$sf,soft=$nunito" "${worst[@]}"
fi
