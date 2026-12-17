#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Hootkey's screen capture on the Mac's real screen (docs/plans/M3.md, Part
# B, step 11). Build first:
#
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release -p hootkey-bench
#
# then, on the Mac, unlocked:
#
#   scripts/capture-run.sh check      Screen Recording, a frame from each
#                                     display, our own window left out of it
#   scripts/capture-run.sh fixtures   the Mac's fixtures, captured again
#   scripts/capture-run.sh measure    frames, reads and openings, 7 minutes
#   scripts/capture-run.sh hold SECONDS
#                                     streams open on whatever is on screen,
#                                     beside scripts/measure-run.sh, for t2
#
# Each part runs as hootkey-bench.app, started with `open`, since Screen
# Recording is the app's own. The app is copied to a folder on the internal
# disk and run from there, as scripts/measure-run.sh does: a new app has no
# access to files on an external disk. The first run, and one
# 30 days later, may raise a dialog that asks whether the app may capture
# without the system's window picker. It captures meanwhile, but answer it
# before scripts/measure-run.sh, whose driver won't start under a dialog.
#
# `fixtures` renders hootkey-bench's pages at 2× in headless Chrome, shows
# each on the main display, which has to be a 2× one, and captures it at the
# display's points. It saves nothing but our own pages: a capture that
# differs from its render is refused. The golden files change with the
# images: run `cargo test -p hootkey-bench` with HOOTKEY_UPDATE_GOLDEN=1
# afterwards, and look at the diff.
#
# `measure` covers both displays with a plain grey, and with a page that
# scrolls. Keep off the keyboard and mouse. It prints counts and times, and
# pixels stay in memory.
set -euo pipefail

usage() {
    sed -n '3,35p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

repo="$(cd "$(dirname "$0")/.." && pwd -P)"
pages="$repo/crates/hootkey-bench/fixtures/pages"
fixtures="$repo/crates/hootkey-bench/fixtures/mac"
built="$repo/out/macos/hootkey-bench.app"
chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"

part="${1:-}"
case "$part" in
    check | fixtures | measure) [[ $# -eq 1 ]] || usage ;;
    hold) [[ $# -eq 2 ]] || usage ;;
    *) usage ;;
esac
if [[ ! -d "$built" ]]; then
    echo "capture-run: no $built; build it first (see the top of this script)" >&2
    exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp/}hootkey-capture.XXXXXX")"
trap 'rm -rf "$work"' EXIT
# Always in the same place, since macOS asks once for each path.
apps="${TMPDIR:-/tmp}/hootkey-apps"
mkdir -p "$apps"
rm -rf "${apps:?}/hootkey-bench.app"
ditto "$built" "$apps/hootkey-bench.app"
# The displays stay awake, and the Mac unlocked, while this runs.
caffeinate -d -i -u -w $$ &

# One part of `hootkey-bench capture`. `open` doesn't pass on how it ended,
# so anything but log lines on stderr counts as a failure.
bench() {
    rm -f "$work/out.txt" "$work/err.txt"
    open -W -n -g --stdout "$work/out.txt" --stderr "$work/err.txt" \
        "$apps/hootkey-bench.app" --args capture "$@"
    cat "$work/out.txt"
    if grep -Ev '^[0-9-]+T[0-9:.]+Z +(DEBUG|INFO|TRACE) ' "$work/err.txt" >&2; then
        return 1
    fi
}

# Each page at 2×, as a PNG and the truth it writes about itself. Headless
# Chrome opens no window and sends no input.
render() {
    local common=(
        --headless=new --disable-gpu --hide-scrollbars --no-first-run
        --no-default-browser-check --disable-extensions --mute-audio
        --window-size=1280,800 --virtual-time-budget=2000
        --force-device-scale-factor=2
    )
    [[ -x "$chrome" ]] || { echo "capture-run: no Chrome at $chrome" >&2; exit 1; }
    mkdir -p "$work/renders"
    local page theme name url
    for page in canvas elements; do
        for theme in dark light; do
            name="$work/renders/$page-$theme"
            url="file://$pages/$page.html?theme=$theme"
            # A profile for each start, as the last one may still be in use.
            # Chrome can write its output and then fail while it quits, so
            # what it wrote counts, not how it ended.
            "$chrome" "${common[@]}" "--user-data-dir=$name.profile-1" \
                "--screenshot=$name.png" "$url" >/dev/null 2>"$work/chrome.txt" || true
            "$chrome" "${common[@]}" "--user-data-dir=$name.profile-2" \
                --dump-dom "$url" >"$work/dom.html" 2>>"$work/chrome.txt" || true
            if [[ ! -s "$name.png" || ! -s "$work/dom.html" ]]; then
                echo "capture-run: Chrome rendered no $page-$theme:" >&2
                tail -5 "$work/chrome.txt" >&2
                exit 1
            fi
            /usr/bin/python3 -I -c '
import re, sys
m = re.search(r"<script type=\"application/json\" id=\"truth\">(.*?)</script>",
              open(sys.argv[1], encoding="utf-8").read(), re.S)
if not m:
    sys.exit("no truth in the page")
open(sys.argv[2], "w", encoding="utf-8").write(m.group(1))
' "$work/dom.html" "$name.json"
        done
    done
}

case "$part" in
    check) bench check ;;
    hold) bench frames --seconds "$2" ;;
    fixtures)
        render
        bench pages --renders "$work/renders" --out "$work/mac"
        mkdir -p "$fixtures"
        cp "$work/mac/"* "$fixtures/"
        echo "in $fixtures"
        ;;
    measure)
        render
        scroll=(--scene scroll --image "$work/renders/elements-light.png")
        echo "Still, 60 s:"
        bench frames --scene still --seconds 60
        echo "Scrolling, 60 s:"
        bench frames "${scroll[@]}" --seconds 60
        echo "Reads, still:"
        bench reads --scene still --n 30
        echo "Reads, scrolling:"
        bench reads "${scroll[@]}" --n 30
        echo "Opening:"
        bench opens --scene still --n 10
        ;;
esac
