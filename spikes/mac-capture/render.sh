#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Spike L: hootkey-bench's fixture pages rendered by headless Chrome at 2×,
# light and dark, each with its truth, for `mac-capture points`, which shows
# them on each display and captures them at points and at pixels. Our own
# pages only: headless Chrome opens no window and sends no input.
#
#   spikes/mac-capture/render.sh OUT_DIR
#
# Writes OUT_DIR/<page>-<theme>.png (2560×1600) and .json (the truth that
# the page writes, in its 2× pixels), as scripts/fixtures.ps1 does at 100%
# and 150% on Windows.
set -euo pipefail

out="${1:?usage: render.sh OUT_DIR}"
here="$(cd "$(dirname "$0")" && pwd -P)"
pages="$here/../../crates/hootkey-bench/fixtures/pages"
chrome="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
[[ -x "$chrome" ]] || { echo "no Chrome at $chrome" >&2; exit 1; }
mkdir -p "$out"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

common=(
    --headless=new --disable-gpu --hide-scrollbars --no-first-run
    --no-default-browser-check --disable-extensions --mute-audio
    "--user-data-dir=$work/profile" --window-size=1280,800
    --virtual-time-budget=2000 --force-device-scale-factor=2
)
for page in elements canvas; do
    for theme in light dark; do
        url="file://$pages/$page.html?theme=$theme"
        "$chrome" "${common[@]}" "--screenshot=$out/$page-$theme.png" "$url" >/dev/null 2>&1
        "$chrome" "${common[@]}" --dump-dom "$url" 2>/dev/null >"$work/dom.html"
        /usr/bin/python3 -I -c '
import re, sys
text = open(sys.argv[1]).read()
m = re.search(r"<script type=\"application/json\" id=\"truth\">(.*?)</script>", text, re.S)
if not m:
    sys.exit("no truth in the page")
open(sys.argv[2], "w").write(m.group(1))
' "$work/dom.html" "$out/$page-$theme.json"
        echo "$page-$theme done"
    done
done
