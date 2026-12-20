#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# What an app notices when someone lets it control one app, then the whole
# Mac, then nothing (macOS 27.3; D-hht88). About 4 minutes, with someone
# at the Mac who does the switching.
#
# Three apps run at once under one identity of their own, dev.hootkey.
# mac-access-check, so one switch counts for all three, and the permission of
# the Hootkey in daily use is never touched:
#
#   probe    this spike: every answer macOS gives, and the keys a tap gets
#   before   Hootkey without D-hht88, on Ctrl+Option+B
#   after    Hootkey with it, on Ctrl+Option+N
#
# Quit the daily Hootkey first to see hints: each Hootkey leaves only its own
# overlays out of its listing, and another's cover the whole screen for it.
#
# Build the spike, and Hootkey with and without D-hht88 (a checkout of the
# commit before it, for "before"), each with scripts/mac-build.sh --bundle
# --release in the devcontainer. Then give each its identity, in the
# devcontainer too, from the repository's root, with the executable in the
# bundle it built:
#
#   spikes/mac-access-check/run.sh --prepare probe out/macos/mac-access-check.app/Contents/MacOS/mac-access-check
#   spikes/mac-access-check/run.sh --prepare before|after out/macos/Hootkey.app/Contents/MacOS/hootkey
#
#   spikes/mac-access-check/run.sh /FOLDER   the run; its logs go to FOLDER,
#                                            an absolute path on the
#                                            internal disk
#   spikes/mac-access-check/run.sh --forget  takes them out of macOS's list
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd -P)"
id=dev.hootkey.mac-access-check
apps="$root/out/macos/access"
pane="x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"

case "${1:-}" in
    --prepare)
        app="$apps/$2/Hootkey Test.app"
        mkdir -p "$apps/$2"
        bash "$root/scripts/mac-bundle.sh" "$3" "$app" "$id"
        rcodesign sign --pem-file /home/vscode/signing/hootkey-development.pem "$app"
        exit
        ;;
    --forget)
        # Single apps are a service of their own.
        tccutil reset Accessibility "$id"
        tccutil reset AccessibilityPerTarget "$id"
        exit
        ;;
    /*) out="$1" ;;
    *)
        sed -n '3,30p' "$0" >&2
        exit 2
        ;;
esac
for a in probe before after; do
    [[ -d "$apps/$a/Hootkey Test.app" ]] || { echo "no $a; see the top of $0" >&2; exit 1; }
done
mkdir -p "$out"
commands="$out/commands"
: >"$commands"
tell() { echo "$1" >>"$commands"; }

# The process ids of what this script started, by their path.
ours() { pgrep -f "^$apps/(probe|before|after)/Hootkey Test.app/" || true; }
if [[ -n "$(ours)" ]]; then
    echo "a run is under way already" >&2
    exit 1
fi
finish() {
    tell quit
    local pids
    pids="$(ours)"
    # Hootkey quits normally on this.
    [[ -z "$pids" ]] || xargs kill -INT <<<"$pids" 2>/dev/null || true
}
trap finish EXIT

# hootkey NAME KEY: starts one with a home of its own, so it has its own
# settings, logs and lock.
hootkey() {
    local home="$out/$1" support
    support="$home/Library/Application Support/Hootkey"
    mkdir -p "$support"
    printf 'hotkey = "Ctrl+Option+%s"\nvision = "off"\n' "$2" >"$support/config.toml"
    : >"$support/screen-recording-asked"
    open -g -n --env HOME="$home" "$apps/$1/Hootkey Test.app"
}

# step TEXT: waits until Next is clicked; Stop ends the run.
step() {
    osascript - "$1" <<'OSA' >/dev/null
on run argv
    activate
    display dialog (item 1 of argv) with title "Hootkey: Accessibility check" ¬
        buttons {"Stop", "Next"} default button "Next" cancel button "Stop"
end run
OSA
}

: >"$out/probe.txt"
open -g -n --stdout "$out/probe.txt" --stderr "$out/probe.txt" \
    "$apps/probe/Hootkey Test.app" --args watch "$commands"
step "This checks what Hootkey notices when it may control one app only, and then the whole Mac. It takes about 4 minutes. It uses test copies called Hootkey Test, not your Hootkey. Your Hootkey can keep running, but then the copies show no hints.

Click Next. A window from Hootkey Test comes up, and so does System Settings. Leave both open."
# Opened here first: started by a test copy, it would get that copy's home.
open "$pane"
sleep 2
tell "1: the fixed Hootkey starts, with nothing allowed"
hootkey after KeyN
step "1 of 4. In the window from Hootkey Test, click OPEN SYSTEM SETTINGS.

Let Hootkey Test control ONE app only, such as Calculator: choose CHOOSE APPS if macOS asks, or add it with the + button. Don't allow the whole Mac yet.

Please remember what macOS showed when you clicked the button: a question, Hootkey Test in the list, or nothing.

Then click Next."
tell "2: one app is allowed"
hootkey before KeyB
sleep 3
step "2 of 4. Press CTRL+OPTION+B, then CTRL+OPTION+N, in any window. No hints should come.

Is the window from Hootkey Test still open? It should be.

Then click Next."
open "$pane"
tell "3: the whole Mac is about to be allowed"
step "3 of 4. Remove Hootkey Test from the list, then add it again with the + button and choose OVERRIDE SYSTEM PROTECTIONS, so that it controls the whole Mac.

Its window should close by itself within a second or two.

Click a Finder window. Press CTRL+OPTION+N: hints should come. Press ESC. Then CTRL+OPTION+B, and ESC.

Then click Next."
tell "4: everything is about to be removed"
open "$pane"
step "4 of 4. Remove Hootkey Test from the list again.

Wait 3 seconds, then click Next."
tell "done"
sleep 1
finish
trap - EXIT
step "Done, thank you. The test copies have quit." || true
cat "$out/probe.txt"
