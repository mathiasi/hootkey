#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Whether Chrome and an app like Hootkey can read one camera at once, in
either order, and what each then gets (Spike O). `run.sh share` starts it.

Chrome runs with a profile of its own, made for this and deleted after, on a
page that this script serves on 127.0.0.1. The page counts the frames it gets,
drops them, and sends back numbers only. The user answers Chrome's question
for the camera, and macOS's if it asks one.

--fake tries the script itself: Chrome has no window and its own made-up
camera, and the app draws heads, so no camera is turned on.
"""

import argparse
import json
import queue
import subprocess
import sys
import threading
import time
from collections import Counter, OrderedDict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from statistics import median

CHROME = "/Applications/Google Chrome.app"

# What to do, for how many seconds, and to whom: h for Hootkey's stand-in, c
# for Chrome.
ROUND = [
    ("Hootkey alone", [("h", "open")], 12),
    ("Hootkey first, Chrome joins", [("c", "open")], 20),
    ("Hootkey first, Chrome has left", [("c", "close")], 12),
    ("both off", [("h", "close")], 5),
    ("Chrome alone", [("c", "open")], 12),
    ("Chrome first, Hootkey joins and sets the camera", [("h", "open")], 20),
    ("Chrome first, Hootkey has left", [("h", "close")], 12),
    ("both off again", [("c", "close")], 5),
    ("Chrome alone again", [("c", "open")], 12),
    ("Chrome first, Hootkey joins and changes nothing", [("h", "open-keep")], 20),
    ("Chrome first, Hootkey has left again", [("h", "close")], 12),
    ("both off at the end", [("c", "close")], 5),
]
# With --signs: can Hootkey tell, while it reads the camera, that Chrome has it
# too, that Chrome has left, and that nobody else has it? And two changes that
# Spike O left out: Hootkey setting the camera again once it's alone, and
# leaving a call that joined after it.
SIGNS = [
    ("Hootkey alone", [("h", "open")], 10),
    ("Hootkey first, Chrome joins", [("c", "open")], 12),
    ("Chrome has left, Hootkey goes on", [("c", "close")], 10),
    ("Hootkey sets the camera again", [("h", "set")], 10),
    ("Chrome joins with Hootkey's own size and rate", [("c", "same")], 12),
    ("Chrome has left again", [("c", "close")], 8),
    ("Chrome joins, for Hootkey to leave", [("c", "open")], 10),
    ("Hootkey leaves, and puts nothing back", [("h", "close-leave")], 10),
    ("Hootkey joins and changes nothing", [("h", "open-keep")], 10),
    ("Chrome leaves Hootkey alone", [("c", "close")], 10),
    ("both off", [("h", "close")], 5),
]
# Left out of a phase's numbers: the change itself.
SETTLE = 3.0

PAGE = """<!doctype html><meta charset="utf-8"><title>Hootkey: camera test</title>
<style>body{font:16px system-ui;margin:24px}</style>
<p id="say">Click Allow, so that this page may use the camera.</p>
<script>
const NAME = "@NAME@";
const post = (what, o) => fetch("/" + what, {method: "POST", body: JSON.stringify(o)});
let track = null, id = null, frames = 0, sizes = new Set(), gap = 0, last = 0, since = 0;

async function allow() {
  const any = await navigator.mediaDevices.getUserMedia({video: true});
  any.getTracks().forEach(t => t.stop());
  const all = (await navigator.mediaDevices.enumerateDevices()).filter(d => d.kind === "videoinput");
  // The same camera as the trial app's, or none: Chrome knows only names,
  // so "built-in" and a name that fits several aren't guessed at.
  const want = NAME.trim().toLowerCase();
  if (want === "built-in") throw new Error("give Chrome the built-in camera's name with --camera");
  const fits = all.filter(d => d.label.toLowerCase().includes(want));
  if (fits.length > 1) throw new Error("more than one camera is called " + NAME);
  const it = fits[0];
  if (!it) throw new Error("Chrome lists no camera called " + NAME);
  id = it.deviceId;
  document.getElementById("say").textContent =
    "The test is running. Leave this window open; it closes by itself.";
}

// As a call asks for it.
async function open(width = 1280, height = 720, rate = 30) {
  const s = await navigator.mediaDevices.getUserMedia({video: {deviceId: {exact: id},
    width: {ideal: width}, height: {ideal: height}, frameRate: {ideal: rate}}});
  track = s.getVideoTracks()[0];
  const mine = track;
  last = performance.now();
  const reader = new MediaStreamTrackProcessor({track: mine}).readable.getReader();
  (async () => {
    for (;;) {
      const {done, value} = await reader.read();
      if (done) break;
      frames += 1;
      sizes.add(value.displayWidth + "x" + value.displayHeight);
      value.close();
      const now = performance.now();
      gap = Math.max(gap, now - last);
      last = now;
    }
  })();
}

const same = () => open(640, 480, 10);

function close() {
  if (track) track.stop();
  track = null;
}

function second() {
  const now = performance.now(), s = track ? track.getSettings() : {};
  if (track) gap = Math.max(gap, now - last);
  post("second", {open: !!track, secs: (now - since) / 1000, frames, sizes: [...sizes],
    gap_ms: gap, says: track ? [s.width, s.height, s.frameRate] : null,
    muted: track ? track.muted : null, state: track ? track.readyState : null});
  frames = 0; sizes = new Set(); gap = 0; since = now;
}

(async () => {
  for (;;) {
    const c = await (await fetch("/next")).json();
    if (!c.what) continue;
    try {
      second();
      await {allow, open, same, close}[c.what]();
      await post("did", {what: c.what});
    } catch (e) {
      await post("did", {what: c.what, error: String(e)});
    }
    if (c.what === "allow") setInterval(second, 1000);
  }
})();
</script>
"""


class Chrome:
    """The page's side: commands to it, and what it sends back."""

    def __init__(self, out, log, name, fake):
        self.todo, self.did = queue.Queue(), queue.Queue()
        self.log, self.phase = log, ""
        self.profile = out / "chrome-profile"
        chrome = self

        class Page(BaseHTTPRequestHandler):
            def answer(self, body, kind="application/json"):
                self.send_response(200)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path != "/next":
                    page = PAGE.replace("@NAME@", "fake" if fake else name)
                    return self.answer(page.encode(), "text/html; charset=utf-8")
                try:
                    what = chrome.todo.get(timeout=10)
                except queue.Empty:
                    what = None
                self.answer(json.dumps({"what": what}).encode())

            def do_POST(self):
                said = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if self.path == "/did":
                    chrome.did.put(said)
                else:
                    chrome.log("chrome", phase=chrome.phase, **said)
                self.answer(b"{}")

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Page)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{self.server.server_port}/"
        args = [
            f"--user-data-dir={self.profile}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--use-mock-keychain",
            # Its timers must go on when its window is covered.
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows",
        ]
        if fake:
            # No one is asked for a camera that isn't one.
            args += ["--headless=new", "--use-fake-device-for-media-stream"]
            args += ["--use-fake-ui-for-media-stream", url]
            quiet = subprocess.DEVNULL
            exe = f"{CHROME}/Contents/MacOS/Google Chrome"
            subprocess.Popen([exe, *args], stdout=quiet, stderr=quiet)
        else:
            # Through `open`, so that macOS asks for Chrome and not for the
            # app that this script runs in.
            args += ["--window-size=520,220", f"--app={url}"]
            subprocess.run(["open", "-na", CHROME, "--args", *args], check=True)

    def tell(self, what, timeout):
        self.todo.put(what)
        try:
            said = self.did.get(timeout=timeout)
        except queue.Empty:
            sys.exit(f"Chrome didn't answer to {what} in {timeout} s")
        self.log("did", **said)
        return said.get("error")

    def running(self):
        find = ["pgrep", "-f", f"user-data-dir={self.profile}"]
        return subprocess.run(find, stdout=subprocess.DEVNULL).returncode == 0

    def quit(self):
        # Only the Chrome with our own profile, never the user's.
        for sign in ("-TERM", "-KILL"):
            subprocess.run(["pkill", sign, "-f", f"user-data-dir={self.profile}"])
            for _ in range(50):
                if not self.running():
                    return
                time.sleep(0.1)


class App:
    """The trial app in a mode that takes commands from a file."""

    def __init__(self, app, out, camera, rates=(), mode="share"):
        self.commands, self.said = out / "commands", out / "app.txt"
        self.commands.write_text("")
        self.said.write_text("")
        args = [mode, "--log", str(out), "--commands", str(self.commands)]
        to = ["--stdout", str(self.said), "--stderr", str(self.said)]
        run = ["open", "-n", *to, app, "--args", *args, "--camera", camera]
        subprocess.run([*run, *rates], check=True)
        until = time.monotonic() + 15
        while not list(out.glob(f"{mode}-*.jsonl")):
            if time.monotonic() > until:
                # It may only be slow, and must not stay then.
                self.tell("quit")
                sys.exit(f"the trial app didn't start: {self.said.read_text()}")
            time.sleep(0.05)

    def tell(self, what):
        with self.commands.open("a") as f:
            f.write(what + "\n")

    @staticmethod
    def running():
        return subprocess.run(["pgrep", "-qx", "mac-headpose"]).returncode == 0

    def quit(self):
        self.tell("quit")
        for _ in range(100):
            if not self.running():
                return
            time.sleep(0.1)
        subprocess.run(["pkill", "-x", "mac-headpose"])


def summary(theirs, ours, settle):
    """Per phase and app: frames a second, sizes, and the longest gap, once
    settled (after `settle` seconds) and from the phase's start."""
    names = list(OrderedDict.fromkeys(l["phase"] for l in ours if l.get("phase")))
    for phase in names:
        print(f"\n{phase}")
        for who, lines in (("Hootkey", ours), ("Chrome", theirs)):
            # A phase comes once a round, so each round's start is left out.
            kept, every, spent, before = [], [], 0.0, None
            for l in lines:
                if l.get("phase") != before:
                    spent, before = 0.0, l.get("phase")
                spent += l["secs"]
                if l.get("phase") == phase and l["open"]:
                    every.append(l["gap_ms"])
                    if spent > settle:
                        kept.append(l)
            if not kept:
                print(f"  {who:8} off")
                continue
            fps = sum(l["frames"] for l in kept) / sum(l["secs"] for l in kept)
            sizes = sorted({s for l in kept for s in l["sizes"]})
            gap = max(l["gap_ms"] for l in kept)
            ages = [l["age_ms"] for l in kept if l.get("age_ms") is not None]
            age = f", {median(ages):.0f} ms old" if ages else ""
            says = kept[-1].get("says")
            says = f"; it says {says}" if says else ""
            print(f"  {who:8} {fps:5.1f} fps of {sizes}, longest gap {gap:.0f} ms, {max(every):.0f} from the start{age}{says}")
        ran = [l["camera"] for l in ours if l.get("phase") == phase and l.get("camera")]
        if ran:
            seen = OrderedDict.fromkeys(f"{c['format']} at {c['rate']}" for c in ran)
            print(f"  the camera itself: {', then '.join(seen)}")


def told(ours):
    """What macOS said about the camera, and when, from each phase's start."""
    print("\nWhat macOS said, with the seconds since the phase began:")
    began, signs, rounds = None, None, Counter()
    for l in ours:
        what = l.get("what", "")
        if l["k"] == "command" and what.startswith("phase "):
            began = l["t"]
            rounds[what] += 1
            print(f"\n{what[6:]}, round {rounds[what]}\n    0.00  {signs}")
        elif l["k"] == "signs" and l["signs"]:
            s = l["signs"]
            signs = (
                f"in use by another app: {s['other']}; runs anywhere: {s['running']}; "
                f"runs here: {s['here']}; {s['format']} at {s['rate']}"
            )
            if began is not None:
                print(f"  {(l['t'] - began) / 1e6:6.2f}  {signs}")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--signs", action="store_true")
    p.add_argument("--app", required=True)
    p.add_argument("--out", required=True, type=Path)
    p.add_argument("--camera", default="StreamCam")
    p.add_argument("--rounds", type=int, default=2)
    p.add_argument("--fake", action="store_true")
    p.add_argument("--speed", type=float, default=1.0)
    o = p.parse_args()

    file = (o.out / f"chrome-{int(time.time())}.jsonl").open("w")
    lock, theirs = threading.Lock(), []

    def log(kind, **more):
        line = {"k": kind, "t": int(time.monotonic() * 1e6), **more}
        with lock:
            if kind == "chrome":
                theirs.append(line)
            file.write(json.dumps(line) + "\n")
            file.flush()

    chrome = Chrome(o.out, log, o.camera, o.fake)
    app = None
    try:
        if why := chrome.tell("allow", 180):
            sys.exit(f"Chrome got no camera: {why}")
        rates = ["--fps", "5", "--camera-fps", "10"] if o.signs else []
        app = App(o.app, o.out, "drawn" if o.fake else o.camera, rates)
        for n in range(1, o.rounds + 1):
            for name, steps, secs in SIGNS if o.signs else ROUND:
                chrome.phase = name
                app.tell(f"phase {name}")
                log("phase", what=name, round=n)
                for who, what in steps:
                    if who == "h":
                        app.tell(what)
                    elif why := chrome.tell(what, 20):
                        print(f"round {n}, {name}: Chrome couldn't {what}: {why}")
                if not app.running():
                    sys.exit(f"the trial app ended: {app.said.read_text()}")
                time.sleep(secs / o.speed)
    finally:
        if app:
            app.quit()
        chrome.quit()
        file.close()
    lines = [l for f in o.out.glob("share-*.jsonl") for l in f.read_text().splitlines()]
    ours = [json.loads(l) for l in lines]
    for l in ours:
        if l["k"] == "refused":
            print(f"the app couldn't open the camera: {l['why']}")
    summary(theirs, [l for l in ours if l["k"] == "second"], SETTLE / o.speed)
    if o.signs:
        told(ours)


if __name__ == "__main__":
    main()
