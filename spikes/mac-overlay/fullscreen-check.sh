#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# M3 step 4: does an always-visible, empty Hootkey panel cost a full-screen
# video anything? An empty panel above it might keep macOS from sending the
# video straight to the display.
#
#   spikes/mac-overlay/fullscreen-check.sh [SLICE_S]   (default 30)
#
# Start a video playing full screen first; it is the app in front. Then three
# slices: without the crate's panels, with them (mac-overlay crate-idle,
# started in the background so the video keeps the screen), and without them
# again, so that drift shows. Each reports, as % of a core: WindowServer, the
# app in front, and all processes together.
set -euo pipefail

slice="${1:-30}"
here="$(cd "$(dirname "$0")" && pwd -P)"
app="$here/../../out/macos/mac-overlay.app"
[[ -d "$app" ]] || { echo "no $app; build it first" >&2; exit 1; }

front="$(lsappinfo front)"
front_pid="$(lsappinfo info -only pid "$front" | grep -o 'pid = [0-9]*' | grep -o '[0-9]*$' || true)"
front_name="$(lsappinfo info -only name "$front" | sed -n 's/^"\(.*\)" ASN.*/\1/p' | head -1)"
ws_pid="$(pgrep -x WindowServer | head -1)"
[[ -n "$front_pid" && -n "$ws_pid" ]] || { echo "can't find the app in front or WindowServer" >&2; exit 1; }

# CPU time so far, in seconds: one process, or every process.
seconds() {
    awk '{
        n = split($1, p, ":")
        s += (n == 3) ? p[1] * 3600 + p[2] * 60 + p[3] : p[1] * 60 + p[2]
    } END { printf "%.2f", s }'
}
cpu_of() { ps -o time= -p "$1" | seconds; }
cpu_all() { ps -A -o time= | seconds; }

measure() {
    local what="$1" ws0 fr0 all0 ws1 fr1 all1
    ws0="$(cpu_of "$ws_pid")"
    fr0="$(cpu_of "$front_pid")"
    all0="$(cpu_all)"
    sleep "$slice"
    ws1="$(cpu_of "$ws_pid")"
    fr1="$(cpu_of "$front_pid")"
    all1="$(cpu_all)"
    awk -v w="$what" -v s="$slice" -v a="$ws0" -v b="$ws1" -v c="$fr0" -v d="$fr1" \
        -v e="$all0" -v f="$all1" 'BEGIN {
            printf "%-22s WindowServer %5.1f%%   front app %5.1f%%   all %6.1f%%\n",
                w, (b - a) / s * 100, (d - c) / s * 100, (f - e) / s * 100
        }'
}

echo "front app: $front_name (pid $front_pid); $slice s slices, started $(date '+%H:%M:%S')"
measure "without panels"
open -g -n "$app" --args crate-idle --seconds "$((slice + 6))"
# The panels are up within a second or so.
sleep 3
measure "with empty panels"
# They go when crate-idle ends.
sleep 5
measure "without panels again"
echo "front app at the end: $(lsappinfo info -only name "$(lsappinfo front)" | sed -n 's/^"\(.*\)" ASN.*/\1/p' | head -1)"
