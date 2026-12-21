#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Runs mac-headpose.app, Spike O (docs/plans/M4.md, Part B, step 9). Build it
# first:
#
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release \
#       --manifest-path spikes/mac-headpose/Cargo.toml
#
# then, on the Mac:
#
#   spikes/mac-headpose/run.sh list          the cameras; none is turned on
#   spikes/mac-headpose/run.sh permission    with someone at the Mac, who
#                                            answers macOS's question and
#                                            switches Camera when a dialog says
#                                            so; about 3 minutes
#   spikes/mac-headpose/run.sh times [ARGS]  opens and closes the camera 5 times
#   spikes/mac-headpose/run.sh live [ARGS]   a minute with someone at the desk,
#                                            who looks at four places in turn;
#                                            --camera drawn tries it on drawn
#                                            heads, with no camera
#   spikes/mac-headpose/run.sh pass [ARGS]   under 3 minutes with someone at the
#                                            desk, who looks at red dots on both
#                                            displays, in three positions;
#                                            --camera drawn --unseen yes tries it
#                                            with no camera and nothing to see
#   spikes/mac-headpose/run.sh try           a minute of the same, to find
#                                            faults, ended with Esc
#   spikes/mac-headpose/run.sh cost [ARGS]   what Hootkey's webcam part would
#                                            cost, a minute for each of four
#                                            setups, with someone at the desk
#                                            who works as usual
#                                            --name SETUP runs one only
#   spikes/mac-headpose/run.sh share [ARGS]  whether Chrome can use the camera
#                                            at the same time, in both orders:
#                                            about 5 minutes; someone clicks
#                                            Allow in Chrome first. --fake tries
#                                            it with no camera and no window
#   spikes/mac-headpose/run.sh share --signs whether Hootkey can tell that Chrome
#                                            uses the camera too, and that it has
#                                            left: about 4 minutes, as above
#   spikes/mac-headpose/run.sh sizes         whether the head reads the same at
#                                            640x480 and 1280x720: about 2
#                                            minutes with someone at the desk who
#                                            keeps still
#   spikes/mac-headpose/run.sh source        Hootkey's own gaze source, as step
#                                            10 built it: a minute with someone
#                                            at the desk who looks at each
#                                            display, then about 12 in which they
#                                            can work on. --camera nosuch tries
#                                            it with no camera and no window;
#                                            add --speed 20 to make that 40 s
#   spikes/mac-headpose/run.sh scroll [ARGS] scrolling by tilting the head while
#                                            right Command is held, beside J and
#                                            K with it; up to 10 minutes with
#                                            someone at the desk, ended with
#                                            right Command and Esc. --speed 1200
#                                            and --dead 7 make it calmer, and
#                                            --fps 30 quicker to follow.
#                                            --camera drawn --unseen yes tries it
#                                            with no camera, no keys and nothing
#                                            to see
#   spikes/mac-headpose/run.sh idle [ARGS]   what the open camera costs; with
#                                            INSIDE=FILE it also samples the
#                                            app's threads into that file
#   spikes/mac-headpose/run.sh ways [ARGS]   what Vision costs in several ways,
#                                            on drawn heads, no camera; about
#                                            100 s a round
#   spikes/mac-headpose/run.sh bench         Vision on a drawn face, no camera
#   spikes/mac-headpose/run.sh --forget      takes the app out of macOS's list,
#                                            for a new run from the start
#
# The app runs where it was built: macOS finds no app in a temporary folder by
# its id, and System Settings then leaves it out of the list. Its output goes
# to a folder on the internal disk, since `open` can't write it to another
# one, and is copied to logs/ here, which git ignores.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
id=dev.hootkey.mac-headpose
app="$(cd "$here/../.." && pwd -P)/out/macos/mac-headpose.app"
pane="x-apple.systempreferences:com.apple.preference.security?Privacy_Camera"
accessibility="x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"

what="${1:-}"
[[ $# -eq 0 ]] || shift
case "$what" in
    list | permission | times | live | pass | try | cost | share | sizes | source | scroll | idle | ways | bench) ;;
    --forget)
        tccutil reset Camera "$id"
        tccutil reset Accessibility "$id"
        exit
        ;;
    *)
        sed -n '9,70p' "$0" >&2
        exit 2
        ;;
esac
[[ -d "$app" ]] || { echo "no $app; build it first" >&2; exit 1; }
if pgrep -x mac-headpose >/dev/null; then
    echo "mac-headpose is already running" >&2
    exit 1
fi

out="$(mktemp -d "${TMPDIR:-/tmp/}hootkey-spike-o.XXXXXX")"
said="$out/$what.txt"
commands="$out/commands"
: >"$said"
: >"$commands"

keep() {
    # A test Chrome that a stopped run left, by its own profile only. It is
    # ended first, so it no longer writes there, as share.py's quit() does.
    local chrome="user-data-dir=$out/chrome-profile" sign
    for sign in TERM KILL; do
        pkill -"$sign" -f "$chrome" 2>/dev/null || true
        for _ in {1..50}; do
            pgrep -f "$chrome" >/dev/null || break 2
            sleep 0.1
        done
    done
    if compgen -G "$out/*.jsonl" >/dev/null; then
        mkdir -p "$here/logs"
        cp "$out"/*.jsonl "$here/logs/"
    fi
    cat "$said"
    rm -rf "$out"
}

# For `scroll`: after Ctrl-C or a closed terminal, the app goes on, since
# it isn't this shell's child. So it's told to end as Command and Esc end it,
# also if `open` is only starting it, and its log is kept once it has. `open
# -W` lasts as long as the app does.
stop_trial() {
    local pid left=50
    while ((left-- > 0)); do
        pid="$(pgrep -f "$app/Contents/MacOS/mac-headpose")" || true
        if [[ -z "$pid" ]] && ! { [[ -n "${trial:-}" ]] && kill -0 "$trial" 2>/dev/null; }; then
            keep
            return
        fi
        # shellcheck disable=SC2086 # one ID a line
        [[ -z "$pid" ]] || kill -TERM $pid 2>/dev/null || true
        sleep 0.1
    done
    echo "mac-headpose didn't end within 5 s; its log stays in $out" >&2
}

# step TEXT: waits until Next is clicked; Stop ends the run.
step() {
    osascript - "$1" <<'OSA' >/dev/null
on run argv
    activate
    display dialog (item 1 of argv) with title "Hootkey: Camera check" ¬
        buttons {"Stop", "Next"} default button "Next" cancel button "Stop"
end run
OSA
}

if [[ "$what" != permission ]]; then
    trap keep EXIT
    if [[ "$what" == share ]]; then
        [[ "$*" == *--fake* ]] || step "This takes 4 to 5 minutes, and you're only needed at the start.

1. Click Next. A small Chrome window opens, with a new profile made for this test. Your own Chrome isn't touched.
2. Chrome asks to use your camera. Click ALLOW. If macOS asks about Chrome and the camera too, that one is yours to answer.
3. Leave the small window open. You can work on, but start no calls: the StreamCam goes on and off by itself.

A sound tells you that it's done, and the window closes by itself. The picture stays in memory and is never saved.

Click Next to start."
        ended=0
        "$here/share.py" --app "$app" --out "$out" "$@" >"$said" 2>&1 || ended=$?
        [[ "$*" == *--fake* ]] || afplay /System/Library/Sounds/Glass.aiff
        exit "$ended"
    fi
    if [[ "$what" == source ]]; then
        [[ "$*" == *nosuch* ]] || step "This takes about 13 minutes, and you're only needed for the first one.

1. Click Next. A small Chrome window opens, with a new profile made for this test. Chrome asks to use your camera: click ALLOW. Then sit as you usually do.
2. First sound: look at the Dell, and let your eyes wander over it, until the next sound 10 seconds later.
3. Second sound: the same with the MacBook's display.
4. Then a sound every 5 seconds, eight in all: look at the Dell, the MacBook, the Dell, and so on.
5. A different sound: you can work on. Leave the small window open, and please start no calls.

A last sound tells you that it's done, and the window closes by itself. The picture stays in memory and is never saved.

Click Next to start."
        ended=0
        "$here/source.py" --app "$app" --out "$out" "$@" >"$said" 2>&1 || ended=$?
        [[ "$*" == *nosuch* ]] || afplay /System/Library/Sounds/Glass.aiff
        exit "$ended"
    fi
    if [[ "$what" == sizes && "$*" != *drawn* ]]; then
        step "This takes about two minutes. Sit as you usually do, and keep your head as still as you can.

1. First sound: look at the middle of the Dell, until the next sound, about a minute.
2. Second sound: look at the middle of the MacBook's display, until the last sound.

The StreamCam goes on and off many times. Please start no calls. The picture stays in memory and is never saved.

Click Next to start."
    fi
    if [[ "$what" == cost && "$*" == *--name* ]]; then
        [[ "$*" == *drawn* ]] || step "This takes just over a minute. Work as you usually do, at this desk, with the StreamCam on. There is nothing to look at.

Please start no big builds, and no calls, until a sound tells you that it's done. The picture stays in memory and is never saved.

Click Next to start."
        open -W -n --stdout "$said" --stderr "$said" "$app" --args cost --log "$out" "$@"
        [[ "$*" == *drawn* ]] || afplay /System/Library/Sounds/Glass.aiff
        exit
    fi
    if [[ "$what" == cost ]]; then
        [[ "$*" == *drawn* ]] || step "This takes about four and a half minutes. Work as you usually do, at this desk, with the StreamCam on.

The test opens the camera four times, a minute each, so its light goes off and on in between. There is nothing to look at.

Please start no big builds, and no calls, until a sound tells you that it's done. The picture stays in memory and is never saved.

Click Next to start."
        i=0
        while read -r -a setup; do
            i=$((i + 1))
            one="$out/one-$i.txt"
            : >"$one"
            open -W -n --stdout "$one" --stderr "$one" "$app" --args \
                cost --log "$out" "${setup[@]}" "$@" </dev/null
            cat "$one" >>"$said"
            # With no camera there is no point in the others.
            grep -q '% of a core' "$one" || exit 1
        done <<'SETUPS'
--name follow-found --fps 5
--name follow-found --fps 10
--name follow-found --fps 5 --camera-fps 30
--name vision --fps 5
SETUPS
        [[ "$*" == *drawn* ]] || afplay /System/Library/Sounds/Glass.aiff
        exit
    fi
    if [[ "$what" == try ]]; then
        step "This takes about a minute. Red dots come up on both displays, one at a time.

1. Look at each dot as you naturally would, until it moves. There are ten.
2. Then a banner says: lean back in your chair. Press Esc while you see it. The test should stop at once.

You don't need the mouse. The picture stays in memory and is never saved.

Click Next to start."
        what=pass
        set -- "$@" --postures sit,back
        tried=1
    fi
    args=("$what")
    # As Spike N's passes, whose analysis gets 5 fps from every other frame.
    [[ "$what" != pass ]] || args+=(--fps 10)
    # The camera's 10 frames a second are all read here, not every other one.
    [[ "$what" != scroll ]] || args+=(--fps 10 --secs 600)
    [[ "$what" == list || "$what" == bench ]] || args+=(--log "$out" "$@")
    [[ "$what" != live || "$*" == *drawn* ]] || step "This takes a minute. Sit as you usually do, and turn your head as you normally would.

For the first 40 seconds, just look at your displays as you like.

Then you hear four sounds, 5 seconds apart. Look at one place for each, starting with the first sound:

1. first sound: the middle of the Dell
2. second: the middle of the MacBook's display
3. third: the top edge of the Dell
4. fourth: the bottom edge of the Dell

A different sound tells you that it's done. The picture stays in memory and is never saved.

Click Next to start."
    [[ "$what" != pass || "$*" == *drawn* || -n "${tried:-}" ]] || step "This takes just under 3 minutes. Red dots come up on both displays, one at a time.

Look at each dot as you naturally would, until it moves. A banner on the main display first says how to sit: as usual, leaning back, then leaning in.

You don't need the mouse or the keyboard. Esc stops it. The picture stays in memory and is never saved.

Click Next to start."
    [[ "$what" != scroll || "$*" == *drawn* ]] || step "This is a trial of scrolling by tilting your head. It runs for 10 minutes, or until you press RIGHT COMMAND and ESC together.

Open a long page first and leave the mouse over it: what is under the mouse scrolls.

1. Hold RIGHT COMMAND and tilt your head down or up. Further is faster. Back to where you started is a stop, and so is letting go of the key.
2. To compare, hold RIGHT COMMAND and press J for down or K for up. Add SHIFT to go faster. Your head then does nothing until you let go of Command.

The first time, System Settings opens. Click mac-headpose there and switch on "Styre hele din Mac og alle apps" (Control Your Entire Mac and All Apps). Allowing it for single apps isn't enough: its keys don't work then. You can switch it off again after the trial.

A sound tells you that it's ready. The StreamCam is on all the time, so please start no calls. The picture stays in memory and is never saved.

Click Next to start."
    if [[ "$what" == scroll ]]; then
        trap stop_trial EXIT
        # Twice at most: once it's allowed, it has to start afresh.
        for round in 1 2; do
            ended=0
            : >"$said"
            # In the background, so that the page stays in front.
            open -g -W -n --stdout "$said" --stderr "$said" "$app" --args "${args[@]}" &
            trial=$!
            until [[ -s "$said" ]] || ! kill -0 "$trial" 2>/dev/null; do sleep 0.2; done
            # macOS doesn't always ask: on 2026-12-20 its log had the question
            # as "noShow, recentlyDenied". So the switch is brought up here.
            if [[ "$round" == 1 ]] && grep -q '^waiting for' "$said"; then
                open "$accessibility"
            fi
            wait "$trial" || ended=$?
            grep -q '^switched on' "$said" || break
        done
        # `open` doesn't pass the app's own exit code on. Without its last
        # line, it ended with an error.
        ! grep -q '^WRONG' "$said" || ended=1
        grep -q '^ended:' "$said" || ended=1
        [[ "$*" == *drawn* ]] || afplay /System/Library/Sounds/Glass.aiff
        exit "$ended"
    fi
    if [[ "$what" == pass ]]; then
        # Nobody touches the Mac for minutes: the displays must stay on.
        caffeinate -d open -W -n --stdout "$said" --stderr "$said" "$app" --args "${args[@]}"
        exit
    fi
    if [[ "$what" == idle && -n "${INSIDE:-}" ]]; then
        open -n --stdout "$said" --stderr "$said" "$app" --args "${args[@]}"
        until grep -q '^measuring' "$said"; do
            sleep 0.1
            pgrep -x mac-headpose >/dev/null || exit 1
        done
        sample mac-headpose 3 1 -file "$INSIDE" >/dev/null 2>&1 &
        # Apple's own camera processes, over the same 3 s.
        top -l 2 -s 3 -stats command,cpu | awk '/^COMMAND/ {n++} n == 2' |
            grep -iE 'camera|uvc|cmio|vdc|headpose' || true
        wait
        while pgrep -x mac-headpose >/dev/null; do sleep 0.1; done
        exit
    fi
    open -W -n --stdout "$said" --stderr "$said" "$app" --args "${args[@]}"
    exit
fi

tell() { echo "$1" >>"$commands"; }
finish() {
    tell quit
    # The app closes the camera before it ends.
    for _ in {1..50}; do
        pgrep -x mac-headpose >/dev/null || break
        sleep 0.1
    done
    keep
}
trap finish EXIT

# Notes it if macOS, or the user, ended the app.
alive() {
    pgrep -x mac-headpose >/dev/null && return
    echo "run.sh: the app has ended ($1)" | tee -a "$said"
    exit 1
}

open -n --stdout "$said" --stderr "$said" "$app" --args \
    watch --log "$out" --commands "$commands" "$@"
sleep 1
alive "at the start"
step "This checks what an app notices when the Camera permission is switched on and off. It takes about 3 minutes and uses a small test app, mac-headpose, not your Hootkey.

The StreamCam's light comes on during the check. The picture stays in memory and is never saved.

Click Next, and macOS asks whether mac-headpose may use the camera. Choose ALLOW."
tell ask
step "When you have answered macOS's question, click Next. The camera then opens."
tell open
sleep 5
alive "after the permission was given"
open "$pane"
step "1 of 2. Switch mac-headpose OFF in System Settings.

If macOS offers to quit it, choose LATER.

Then wait about 5 seconds and click Next."
alive "after Camera was switched off"
tell close
tell open
sleep 5
alive "after it tried to open the camera without the permission"
open "$pane"
step "2 of 2. Switch mac-headpose ON again, and choose LATER if macOS offers to quit it.

Then wait about 5 seconds and click Next."
alive "after Camera was switched on again"
tell close
tell open
sleep 5
tell close
sleep 2
