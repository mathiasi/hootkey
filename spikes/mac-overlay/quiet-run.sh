#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# One hands-off `mac-overlay run`, only on a quiet desktop.
#
#   spikes/mac-overlay/quiet-run.sh NAME [DELAY_S] -- RUN_ARGS...
#   spikes/mac-overlay/quiet-run.sh dell-3008 30 -- --kind layers --mode always --triggers 100
#   spikes/mac-overlay/quiet-run.sh crate-300 0 -- crate-run --hints 300 --triggers 100
#
# RUN_ARGS go to `mac-overlay run`, unless the first names another command.
#
# 1. Refuses if the screen is locked or a display is asleep: nothing reaches
#    a sleeping display, so t2 would mean nothing.
# 2. Prints when the run starts, then waits DELAY_S seconds (default 30), so
#    whoever is at the Mac can read it and take their hands off.
# 3. Refuses if WindowServer used more than 20% of a core over 10 s. An
#    animated page kept it at 44% once and doubled some numbers (J-overlay.md).
# 4. Runs, writing to a scratch folder on the internal disk, and copies
#    NAME.out, NAME.err, NAME.jsonl and NAME.load into logs/. NAME.load has
#    each display's resolution, the load average and WindowServer's CPU
#    before and after.
#
# Then: python3 -I spikes/mac-overlay/t2.py spikes/mac-overlay/logs/NAME.jsonl
set -euo pipefail

usage() {
    echo "usage: quiet-run.sh NAME [DELAY_S] -- RUN_ARGS..." >&2
    exit 2
}

[[ $# -ge 2 ]] || usage
name="$1"
shift
delay=30
if [[ "$1" != "--" ]]; then
    delay="$1"
    shift
fi
[[ "${1:-}" == "--" ]] || usage
shift

here="$(cd "$(dirname "$0")" && pwd -P)"
repo="$(cd "$here/../.." && pwd -P)"
app="$repo/out/macos/mac-overlay.app"
[[ -d "$app" ]] || { echo "no $app; build it first" >&2; exit 1; }

# WindowServer's CPU time so far, in seconds.
cpu_s() {
    ps -axo time=,comm= | awk '/WindowServer$/ {
        n = split($1, p, ":")
        s = (n == 3) ? p[1] * 3600 + p[2] * 60 + p[3] : p[1] * 60 + p[2]
        print s
        exit
    }'
}

# WindowServer's share of a core over $1 seconds, in %.
ws_cpu() {
    local a b
    a="$(cpu_s)"
    sleep "$1"
    b="$(cpu_s)"
    awk -v a="$a" -v b="$b" -v t="$1" 'BEGIN { printf "%.1f", (b - a) / t * 100 }'
}

locked="$(ioreg -n Root -d1 -a | plutil -extract IOConsoleUsers.0.CGSSessionScreenIsLocked raw -o - - 2>/dev/null || echo false)"
displays="$(system_profiler SPDisplaysDataType 2>/dev/null)"
if [[ "$locked" == "true" ]]; then
    echo "quiet-run: the screen is locked; not running" >&2
    exit 1
fi
if grep -q 'Display Asleep: Yes' <<<"$displays"; then
    echo "quiet-run: a display is asleep; not running" >&2
    exit 1
fi

echo "quiet-run: $name starts at $(date -v+"${delay}"S '+%H:%M:%S') and takes 1-2 minutes; hands off from then"
sleep "$delay"

before="$(ws_cpu 10)"
if awk -v c="$before" 'BEGIN { exit !(c > 20) }'; then
    echo "quiet-run: WindowServer used $before% of a core over 10 s, over 20%; not running" >&2
    exit 1
fi

scratch="$(mktemp -d "${TMPDIR:-/tmp}/quiet-run.XXXXXX")"
{
    echo "started $(date '+%Y-%m-%d %H:%M:%S')"
    grep -E '^ {8}[^ ].*:$|UI Looks like|Resolution' <<<"$displays"
    echo "load average: $(sysctl -n vm.loadavg)"
    echo "WindowServer before, over 10 s: $before% of a core"
} >"$scratch/$name.load"

status=0
command=run
if [[ $# -gt 0 && "$1" != --* ]]; then
    command="$1"
    shift
fi
open -g -W -n --stdout "$scratch/$name.out" --stderr "$scratch/$name.err" "$app" \
    --args "$command" "$@" --log "$scratch/$name.jsonl" || status=$?

{
    echo "ended $(date '+%Y-%m-%d %H:%M:%S'), open exited $status"
    echo "WindowServer after, over 10 s: $(ws_cpu 10)% of a core"
} >>"$scratch/$name.load"

mkdir -p "$here/logs"
cp "$scratch/$name".* "$here/logs/"
echo "quiet-run: $name ended; logs in $here/logs/$name.*"
cat "$here/logs/$name.out"
exit "$status"
