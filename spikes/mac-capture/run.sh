#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Spike L's runs on the Mac (docs/plans/M3.md, Part B, step 9). Build first:
#
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release \
#       --manifest-path spikes/mac-capture/Cargo.toml
#
# then, on the Mac:
#
#   spikes/mac-capture/run.sh check [--prompt]   Screen Recording, displays
#   spikes/mac-capture/run.sh COMMAND [ARGS...]  one part, as src/main.rs lists
#   spikes/mac-capture/run.sh handsoff           rects, hints, points, reads,
#                                                depth, open, busy, fullscreen
#   spikes/mac-capture/run.sh idle               the idle slices, 12 minutes
#
# Each part runs as mac-capture.app, started with `open`, since Screen
# Recording is the app's own. The app and the pages are copied to a folder
# on the internal disk and run from there, as scripts/measure-run.sh does: a
# new app has no access to files on an external disk. Its lines of JSON go
# to logs/<run>/ there, with what it printed, and are copied to
# spikes/mac-capture/logs/<run>/ (git-ignored) after each part.
# `caffeinate` keeps the Mac and its displays awake while a part runs. Keep
# off the keyboard and mouse during hands-off parts.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
built="$here/../../out/macos/mac-capture.app"
[[ -d "$built" ]] || { echo "no $built; build it first" >&2; exit 1; }
run="${RUN:-$(date '+%Y%m%d-%H%M%S')}"
base="${TMPDIR:-/tmp/}hootkey-spike-l"
app="$base/mac-capture.app"
pages="$base/pages"
out="$base/logs/$run"
keep="$here/logs/$run"
mkdir -p "$out" "$keep"
rm -rf "$app" "$pages"
ditto "$built" "$app"
ditto "$here/pages" "$pages"
caffeinate -d -i -w $$ &

part() {
    local cmd="$1"
    shift
    echo "== $cmd $* ($(date '+%H:%M:%S'))"
    open -W -n --stdout "$out/$cmd.out" --stderr "$out/$cmd.err" "$app" \
        --args "$cmd" --out "$out" --pages "$pages" "$@"
    tail -40 "$out/$cmd.out" "$out/$cmd.err" 2>/dev/null || true
    ditto "$out" "$keep"
}

case "${1:-}" in
    check)
        shift
        open -W -n --stdout "$out/check.out" --stderr "$out/check.err" "$app" --args check "$@"
        cat "$out/check.out" "$out/check.err"
        ditto "$out" "$keep"
        ;;
    handsoff)
        "$here/render.sh" "$out/renders"
        part rects
        part hints
        part points --renders "$out/renders"
        part reads --res pixels,points
        part depth
        part open --n 10
        part busy --rounds 2 --slice 30
        part fullscreen --rounds 3 --slice 11
        ;;
    idle)
        part idle --rounds 3 --slice 60
        ;;
    "")
        sed -n '3,22p' "$0" >&2
        exit 2
        ;;
    *)
        part "$@"
        ;;
esac
echo "logs in $keep"
