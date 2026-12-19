#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# A measured, driven Hootkey run on the Mac, for M3 Part A's done table
# (docs/plans/M3.md, step 7): the Mac's counterpart of measure-run.ps1 and
# of check-run.ps1's actions check. Run it on the Mac, unlocked, with
# Hootkey not running, after building both apps:
#
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release -p hootkey
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release -p hootkey --example drive
#   scripts/measure-run.sh [--minutes M] [--apps finder,chrome,claude,canvas]
#       [--buttons 100] [--displays 2,1] [--latency N] [--again MS,MS]
#       [--app Hootkey.app] [--driver drive.app] [--dry-run]
#
# It starts `hootkey --measure`, then the driver, `drive.app`
# (crates/hootkey/examples/drive.rs), which does the run: on each display,
# for each app, it puts the app's window there and does the four actions on
# targets of its own, each an invoke with injected keys: the cursor a few
# points from the target, the hotkey (Caps Lock or ⌘⇧Space, as your config has
# it; the driver refuses any other), then the first label's key with the
# action's modifier (none, ⇧ for a right click, ⌃ for a double click, ⌥ to
# move only). It also refuses a config with another first label key, other
# modifiers or restore_cursor on.
# Then --latency invokes that only show and cancel the hints,
# for t2. --again adds two invokes in a row for each of its waits: the second
# that many ms after the first's hints went, when capture's frames may still
# show them. Vision should have no more boxes then than just before
# (D-n8e97). Under 250 ms it mostly may not read yet, and can't find ours
# whatever the frames show. Just over that it often can't read all in time, so
# test with about 350 ms: there it had at 29 of 32 pairs, at 260 ms at 6 of 32.
# The run fails if a display has no such pair. The second invokes
# aren't in the times the driver sums up, nor in the report. It repeats the
# rounds until --minutes have passed (one round if 0).
#
# - Finder: a folder of its own under $TMPDIR, in a window of its own: a
#   click selects a file, a right click opens its menu (closed with Esc), a
#   double click opens a folder, a move changes nothing.
# - Chrome: an instance of its own, on a throwaway profile, showing
#   crates/hootkey-bench/fixtures/pages/elements.html from 127.0.0.1 with
#   scripts/check-page.js added, which reports what each click hit.
# - Claude: your Claude window, moved to each display and put back at the
#   end. A click and a double click in its message box, a right click on it
#   (its menu closed with Esc), and a move onto a button above it.
# - canvas, only if --apps names it: canvas.html in another Chrome of its
#   own, as `check-run.ps1 -Check canvas` has it on Windows (D-044). Each of
#   its 100 buttons is clicked once a round, or --buttons of them, spread
#   over the page. Accessibility sees none of them, so it is vision's done
#   check: `--minutes 0 --apps canvas --latency 0` clicks each once on each
#   display. A button counts if the page saw the click land on it and
#   Hootkey logged a click; it needn't be within 1 point of the centre. It
#   clicks only once a move, which clicks nothing, has landed on a button by
#   vision's hint, and stops if a click lands outside the page.
#
# A target counts when the app did what the action should, Hootkey logged
# the same action, the cursor ended within 1 point of the target's centre,
# and the click watch saw the click within 1 point of Hootkey's click point.
# The driver won't start while a window above the apps, such as a system
# alert, covers a display, since Hootkey rightly leaves out what it covers;
# a target one covers later is left out of the counts. The run fails if that
# leaves an app with nothing tested on a display. A target Chrome reports no
# element for, after 5 s of looking, counts as failed.
#
# For an action, it shows the hints and types each label key only with the
# target's own window on top there and its app in front. A label key also needs
# Hootkey's keyboard tap on, and Hootkey's log to say that the hints are up and
# have had the keys before it, which it says only with --measure. Otherwise the
# driver stops, leaves the target out or, if the hints went by themselves,
# counts it as failed. What changes between that look and the key can still go
# wrong, so an action that lands outside its window is the run's last. The
# moves that only try whether the hints are right yet, in a new Finder window
# and on the canvas page, click nothing and may land elsewhere. The invokes of
# --latency and --again click and type nothing, so they are made without that
# look, as is the hotkey that takes hints down.
#
# The driver is an app of its own because a process started from a shell
# gets the shell's app's permissions: allow drive.app once under Privacy &
# Security, Accessibility (`--dry-run` lists it there). Both apps are copied
# to a folder on the internal disk and run from there: a Hootkey run from the
# SSD would freeze with its labels up if the SSD went. The first run may raise
# a dialog that asks whether Hootkey may see the screen directly, for
# `--measure`: answer it and start again, as the driver won't start under it.
#
# It records executable names, roles, counts, positions and times: never
# titles, names or text. The results, Hootkey's invoke lines for the run,
# `hootkey report` over them, and Hootkey's log lines for its keyboard tap
# with their sums go to a folder under $TMPDIR, printed at the end.
#
# Keep off the keyboard and mouse while it runs: about 2 minutes a round
# with the three apps on two displays, 1 on one. The canvas page's 100
# buttons take about 2.5 minutes a display.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"
app="$repo/out/macos/Hootkey.app"
driver="$repo/out/macos/drive.app"
dry_run=false
drive_args=()
while (($#)); do
    case "$1" in
        --app) app="$2"; shift 2 ;;
        --driver) driver="$2"; shift 2 ;;
        --dry-run) dry_run=true; shift ;;
        --minutes | --apps | --buttons | --displays | --latency | --again) drive_args+=("$1" "$2"); shift 2 ;;
        *) echo "measure-run: unknown argument $1" >&2; exit 2 ;;
    esac
done

for bundle in "$app" "$driver"; do
    if [[ ! -d "$bundle" ]]; then
        echo "measure-run: no $bundle; build it first (see the top of this script)" >&2
        exit 1
    fi
done

logs="$HOME/Library/Logs/Hootkey"
invokes="$logs/invokes.jsonl"
results="${TMPDIR:-/tmp}/hootkey-measure-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$results"
# Copies keep their signatures, so their permissions too. They are always in
# the same place, since macOS asks once for each path, and again after 30
# days, whether the app may capture without the system's window picker.
work="${TMPDIR:-/tmp}/hootkey-apps"
mkdir -p "$work"
for bundle in Hootkey.app drive.app; do
    rm -rf "${work:?}/$bundle"
done
ditto "$app" "$work/Hootkey.app"
ditto "$driver" "$work/drive.app"
hootkey="$work/Hootkey.app/Contents/MacOS/hootkey"

# Runs the driver with its arguments, its output to files named by the
# first, and waits for it to end.
drive() {
    local name="$1"
    shift
    open -W -n -o "$results/$name.txt" --stderr "$results/$name.err" \
        "$work/drive.app" --args "$@"
}

if [[ "$dry_run" == true ]]; then
    drive check check || true
    cat "$results/check.txt" "$results/check.err"
    echo "Would run: drive run ${drive_args[*]:-} with $app; results to $results"
    exit 0
fi

if pgrep -x hootkey >/dev/null; then
    echo "measure-run: Hootkey is running; quit it first (hootkey quit)" >&2
    exit 1
fi

started=false
tailing=
cleanup() {
    if [[ "$started" == true ]]; then
        "$hootkey" quit >/dev/null 2>&1 || true
    fi
    if [[ -n "$tailing" ]]; then
        kill "$tailing" 2>/dev/null || true
    fi
}
trap cleanup EXIT

# The display stays awake, and the Mac unlocked, while this runs.
caffeinate -d -i -u -w $$ &

from=0
[[ -f "$invokes" ]] && from=$(wc -c <"$invokes" | tr -d ' ')
log_lines=0
# Hootkey names its log by the UTC date.
log_file="$logs/hootkey.$(date -u +%Y-%m-%d).log"
[[ -f "$log_file" ]] && log_lines=$(wc -l <"$log_file" | tr -d ' ')

open -n "$work/Hootkey.app" --args --measure
started=true
for _ in $(seq 1 60); do
    if [[ -f "$log_file" ]] && tail -n +"$((log_lines + 1))" "$log_file" | grep -q "hints are ready"; then
        break
    fi
    sleep 0.25
done
# Its first walks.
sleep 3

: >"$results/drive.txt"
tail -n +1 -f "$results/drive.txt" &
tailing=$!
disown "$tailing"
status=0
# bash 3.2, the Mac's own, takes an empty array for an unset one.
drive drive run ${drive_args[@]+"${drive_args[@]}"} \
    --pages "$repo/crates/hootkey-bench/fixtures/pages" \
    --reporter "$repo/scripts/check-page.js" \
    --out "$results/results.jsonl" || status=$?
sleep 0.5
kill "$tailing" 2>/dev/null || true
tailing=
if [[ -s "$results/drive.err" ]]; then
    cat "$results/drive.err" >&2
    status=1
fi

"$hootkey" quit >/dev/null || true
started=false

# A full log is renamed to invokes.1.jsonl, and the next line starts a new one.
if (($(wc -c <"$invokes") < from)); then
    tail -c +"$((from + 1))" "${invokes%.jsonl}.1.jsonl"
    cat "$invokes"
else
    tail -c +"$((from + 1))" "$invokes"
fi >"$results/invokes.jsonl"
# The report without the second invokes of --again: they mostly read nothing,
# so the times would look better with them.
reported="$results/invokes.jsonl"
if grep -o '"unix_ms":[0-9]*' "$results/results.jsonl" >"$results/again.txt" 2>/dev/null; then
    reported="$results/invokes-reported.jsonl"
    grep -v -F -f "$results/again.txt" "$results/invokes.jsonl" >"$reported" || true
    echo "The report leaves out $(grep -c . "$results/again.txt") invokes right after a hide (--again)."
fi
"$hootkey" report "$reported" | tee "$results/report.txt"

# Hootkey's own lines for its keyboard tap: each minute's numbers, and each
# time macOS switched the tap off.
if [[ -f "$log_file" ]]; then
    # A run past midnight, UTC, goes on in the next day's log.
    next_log="$logs/hootkey.$(date -u +%Y-%m-%d).log"
    {
        tail -n +"$((log_lines + 1))" "$log_file"
        if [[ "$next_log" != "$log_file" && -f "$next_log" ]]; then cat "$next_log"; fi
    } | grep "keyboard tap" >"$results/tap.txt" || true
    awk '
        /keyboard tap in the last minute/ {
            lines++
            for (i = 1; i <= NF; i++) {
                if (split($i, kv, "=") != 2) continue
                gsub(/"/, "", kv[2])
                if (kv[1] ~ /_ms$/) { if (kv[2] + 0 > max[kv[1]]) max[kv[1]] = kv[2] + 0 }
                else sum[kv[1]] += kv[2]
            }
        }
        /switched the keyboard tap off/ { off++ }
        END {
            printf "Hootkey'"'"'s keyboard tap, from its log (%d minute lines):\n", lines
            printf "  events %d; callback longest %.1f ms, %d of 5 ms or more\n", \
                sum["events"], max["callback_max_ms"], sum["callbacks_slow"]
            printf "  events late when the callback got them: %d of 20 ms or more, the oldest %.1f ms\n", \
                sum["late"], max["age_max_ms"]
            printf "  hotkeys %d, the oldest %.1f ms; the system'"'"'s live key state had a modifier up at %d\n", \
                sum["hotkeys"], max["hotkey_age_max_ms"], sum["hotkeys_state_up"]
            printf "  switched off by macOS: %d for a timeout, %d for user input (%d warnings)\n", \
                sum["timeouts"], sum["user_input"], off
            printf "  Accessibility check, on its own thread: longest %.1f ms\n", max["trust_max_ms"]
        }' "$results/tap.txt" | tee "$results/tap-summary.txt"
fi
echo "Results: $results"
exit "$status"
