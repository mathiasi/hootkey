#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Runs mac-recording-check.app with someone at the Mac, who switches Screen
# Recording for it when a dialog says so. About 3 minutes. Build first:
#
#   scripts/mac-dev.sh exec bash scripts/mac-build.sh --bundle --release \
#       --manifest-path spikes/mac-recording-check/Cargo.toml
#
#   spikes/mac-recording-check/run.sh [LOG]
#
# The log is printed at the end. --forget takes the app out of macOS's list
# again, for a new run from the start.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
id=dev.hootkey.mac-recording-check
if [[ "${1:-}" == --forget ]]; then
    tccutil reset ScreenCapture "$id"
    exit
fi
# Run where it was built: macOS finds no app in a temporary folder by its id,
# and System Settings then leaves it out of the list.
app="$(cd "$here/../.." && pwd -P)/out/macos/mac-recording-check.app"
[[ -d "$app" ]] || { echo "no $app; build it first" >&2; exit 1; }
base="${TMPDIR:-/tmp/}hootkey-recording-check"
log="${1:-$base/log.txt}"
commands="$base/commands"
pane="x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
rm -rf "$base"
mkdir -p "$base"
: >"$commands"
: >"$log"

tell() { echo "$1" >>"$commands"; }
trap 'tell quit' EXIT

# step TEXT: waits until Next is clicked; Stop ends the run.
step() {
    osascript - "$1" <<'OSA' >/dev/null
on run argv
    activate
    display dialog (item 1 of argv) with title "Hootkey: Screen Recording check" ¬
        buttons {"Stop", "Next"} default button "Next" cancel button "Stop"
end run
OSA
}

open -n --stdout "$log" --stderr "$log" "$app" --args "$commands"
sleep 2
step "This checks what an app notices when Screen Recording is switched on and off. It takes about 3 minutes and uses a small test app, mac-recording-check, not your Hootkey.

Click Next, and System Settings opens."
tell ask
sleep 1
open "$pane"
step "1 of 3. Switch mac-recording-check ON.

If macOS offers to quit and reopen it, choose LATER.

Then click Next."
tell try
step "If macOS asks whether mac-recording-check may bypass the private window picker, choose ALLOW.

When no question is left, click Next."
tell try
sleep 5
open "$pane"
step "2 of 3. Switch mac-recording-check OFF.

If macOS offers to quit it, choose LATER.

Then wait about 5 seconds and click Next."
tell restart
sleep 4
tell try
step "If macOS asks something now, close the question without allowing anything.

Then click Next."
open "$pane"
step "3 of 3. Switch mac-recording-check ON again, and choose LATER if macOS offers to quit it.

Then click Next."
tell restart
sleep 4
tell try
sleep 5
tell quit
trap - EXIT
sleep 1
step "Done, thank you. The test app has quit." || true
cat "$log"
