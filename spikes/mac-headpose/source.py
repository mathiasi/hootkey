#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Hootkey's own gaze source on the Mac, live (M4, Part B, step 10).
`run.sh source` starts it.

First with someone at the desk, about a minute: they look at each display, for
a calibration, and then at one after the other. Then without them: pauses, and
Chrome joining and leaving a camera that Hootkey reads. Hootkey looks every 5
minutes whether it is alone again, so that part takes about 12 minutes.

--camera nosuch tries the script with no camera and no Chrome. --speed 20
takes it at 20 times the pace.
"""

import argparse
import json
import subprocess
import sys
import threading
import time
from pathlib import Path
from statistics import median

from share import App, Chrome

# Hootkey's own times, in mac_camera.rs.
LOOK_EVERY = 300
TURNS = 8


def sound(name, silent):
    if not silent:
        subprocess.Popen(["afplay", f"/System/Library/Sounds/{name}.aiff"])


def load(out, kind):
    files = sorted(out.glob(f"{kind}-*.jsonl"))
    return [json.loads(l) for f in files for l in f.read_text().splitlines()]


def report(out, theirs):
    lines = load(out, "source")
    ready = next((l for l in lines if l["k"] == "ready"), None)
    if not ready:
        sys.exit("the trial app logged nothing")
    print(f"before a calibration the check says {ready['check']}")
    for l in lines:
        if l["k"] == "lost":
            print(f"the camera was lost while calibrating: {l['why']}")
        if l["k"] == "calibrated":
            print(f"calibrated: {l['points']} frames and poses a display; the check says {l['check']}")

    print("\nWhat GazeSource gave, read 20 times a second:")
    seconds = [l for l in lines if l["k"] == "second" and l["phase"]]
    for phase in dict.fromkeys(l["phase"] for l in seconds):
        its = [l for l in seconds if l["phase"] == phase]
        n, secs = sum(l["reads"] for l in its), sum(l["secs"] for l in its)
        states = dict.fromkeys(l["status"] for l in its)
        # At one clock, 3.2 GHz, as every run is compared.
        core = sum(l["mcycles"] for l in its) * 1e6 / secs / 3.2e9 * 100
        line = f"  {phase}: {100 * sum(l['usable'] for l in its) / n:.1f}% usable over {secs:.0f} s"
        line += f"; {core:.2f}% of a core at 3.2 GHz; {', '.join(states)}"
        if asked := sum(l["asked"] for l in its):
            sure, right = (sum(l[k] for l in its) for k in ("sure", "right"))
            line += f"\n    once the head had settled: {100 * sure / asked:.1f}% with an estimate"
            line += f", {100 * right / max(sure, 1):.1f}% of those right"
        print(line)

    print("\nThe commands, the states and the camera, with the seconds since the start:")
    start = ready["t"]
    for l in lines:
        at = (l["t"] - start) / 1e6
        if l["k"] == "command":
            print(f"  {at:7.2f}  > {l['what']}")
        elif l["k"] == "status":
            print(f"  {at:7.2f}    {l['status']}")
        elif l["k"] in ("camera", "closed") and l["camera"]:
            c = l["camera"]
            who = "read by an app" if c["running"] else "read by nobody"
            print(f"  {at:7.2f}      {c['format']} at {c['rate']}, {who}")

    print("\nHootkey's own log:")
    for l in load(out, "hootkey"):
        fields = dict(l["fields"])
        print(f"  {l['timestamp'][11:23]} {l['level']:5} {fields.pop('message', '')} {fields or ''}")

    if theirs:
        print("\nChrome, while it had the camera:")
        for phase in dict.fromkeys(l["phase"] for l in theirs):
            its = [l for l in theirs if l["phase"] == phase and l["open"]][3:]
            if its:
                fps = sum(l["frames"] for l in its) / sum(l["secs"] for l in its)
                sizes = sorted({s for l in its for s in l["sizes"]})
                print(
                    f"  {phase}: {fps:.1f} fps of {sizes}, "
                    f"longest gap {max(l['gap_ms'] for l in its):.0f} ms, "
                    f"median of each second's {median(l['gap_ms'] for l in its):.0f}"
                )


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--app", required=True)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--camera", default="StreamCam")
    p.add_argument("--speed", type=float, default=1.0)
    p.add_argument("--no-chrome", action="store_true")
    o = p.parse_args()
    fake = o.camera == "nosuch"

    file = (o.out / f"chrome-{int(time.time())}.jsonl").open("w")
    lock, theirs = threading.Lock(), []

    def log(kind, **more):
        line = {"k": kind, "t": int(time.monotonic() * 1e6), **more}
        with lock:
            if kind == "chrome":
                theirs.append(line)
            file.write(json.dumps(line) + "\n")
            file.flush()

    chrome = None if fake or o.no_chrome else Chrome(o.out, log, o.camera, False)
    app = None

    def phase(name):
        if chrome:
            chrome.phase = name
        app.tell(f"phase {name}")

    def rest(secs):
        until = time.monotonic() + secs / o.speed
        while (left := until - time.monotonic()) > 0:
            if not app.running():
                sys.exit(f"the trial app ended: {app.said.read_text()}")
            time.sleep(min(left, 1))

    def ask(what, wait=30):
        if chrome and (why := chrome.tell(what, wait)):
            sys.exit(f"Chrome couldn't {what}: {why}")

    try:
        # Someone has to click Allow.
        ask("allow", 180)
        app = App(o.app, o.out, o.camera, mode="source")
        # With someone at the desk.
        phase("calibrating")
        for display in (0, 1):
            app.tell(f"sample {display}")
            sound("Ping", fake)
            rest(10)
            app.tell("sampled")
        app.tell("on" if fake else "save")
        phase("turning between the displays")
        for turn in range(TURNS):
            app.tell(f"look {turn % 2}")
            sound("Ping", fake)
            rest(5)
        app.tell("looked")
        sound("Glass", fake)
        # They can work on.
        phase("working, alone with the camera")
        rest(60)
        phase("pausing")
        for _ in range(3):
            app.tell("pause")
            rest(3)
            app.tell("resume")
            rest(5)
        if chrome or fake:
            phase("Chrome joins")
            ask("open")
            rest(60)
            phase("Chrome stays, and Hootkey looks")
            rest(LOOK_EVERY - 50)
            phase("Chrome has left, and Hootkey can't know")
            ask("close")
            rest(LOOK_EVERY - 20)
            phase("Hootkey looks again")
            rest(30)
        phase("off")
        app.tell("off")
        rest(5)
    finally:
        if app:
            app.quit()
        if chrome:
            chrome.quit()
        file.close()
    report(o.out, theirs)


if __name__ == "__main__":
    main()
