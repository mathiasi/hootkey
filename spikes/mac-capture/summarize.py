#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-3.0-or-later
"""Spike L's tables from one run's logs (docs/spikes/L-capture.md).

    spikes/mac-capture/summarize.py spikes/mac-capture/logs/RUN

Reads the lines of JSON each part wrote and prints Markdown tables. It
reads only counts, rects, times and executable names: the logs hold no
pixels.
"""

import json
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def lines(path):
    if not path.exists():
        return []
    out = []
    for line in path.read_text().splitlines():
        try:
            out.append(json.loads(line))
        except json.JSONDecodeError:
            pass
    return out


def pct(values, p):
    v = sorted(x for x in values if x is not None)
    if not v:
        return None
    k = min(len(v) - 1, max(0, round(p / 100 * (len(v) - 1))))
    return v[k]


def fmt(v, digits=1):
    if v is None:
        return "–"
    if isinstance(v, bool):
        return "yes" if v else "no"
    if isinstance(v, int):
        return f"{v:,}"
    return f"{v:,.{digits}f}"


def table(head, rows):
    print("| " + " | ".join(head) + " |")
    print("|" + "|".join(" --- " for _ in head) + "|")
    for r in rows:
        print("| " + " | ".join(str(c) for c in r) + " |")
    print()


def displays(log):
    for x in log:
        if x["kind"] == "start":
            return x["displays"]
    return []


def name_of(ds, d):
    if d is None or d >= len(ds):
        return str(d)
    return "Dell" if ds[d]["frame"][2] > 2000 else "built-in"


def out_area(ds, d, res):
    disp = ds[d]
    if res == "points":
        return disp["frame"][2] * disp["frame"][3]
    return disp["px"][0] * disp["px"][1]


def rects(run):
    log = lines(run / "rects.jsonl")
    if not log:
        return
    ds = displays(log)
    print("## Dirty rects by scene\n")
    groups = defaultdict(list)
    for x in log:
        if x["kind"] == "frame":
            groups[(x["d"], x["res"], x["scene"])].append(x)
    rows = []
    for (d, res, scene), fs in sorted(groups.items(), key=lambda kv: (kv[0][0], kv[0][1], ["still", "caret", "typing", "scroll", "video"].index(kv[0][2]))):
        span = fs[-1]["t"] - fs[0]["t"]
        done = [f for f in fs if f["s"] == 0 and f["area"] > 0]
        idle = [f for f in fs if f["s"] == 1]
        share = [f["area"] / out_area(ds, d, res) * 100 for f in done]
        boxes = defaultdict(int)
        for f in done:
            boxes[tuple(round(v) for v in f["bbox"])] += 1
        common = max(boxes, key=boxes.get) if boxes else None
        rows.append([
            name_of(ds, d), res, scene, fmt(span, 0),
            fmt(len(done) / span if span else None), fmt(len(idle) / span if span else None),
            fmt(statistics.mean(f["n"] for f in done) if done else None),
            fmt(pct(share, 50), 2), fmt(pct(share, 95), 2),
            ",".join(str(v) for v in common) if common else "–",
            fmt(pct([f["lag_ms"] for f in done], 50)),
        ])
    table(["display", "res", "scene", "s", "complete/s", "idle/s", "rects a frame", "area % p50", "area % p95", "commonest box", "lag ms p50"], rows)


def hints(run):
    log = lines(run / "hints.jsonl")
    if not log:
        return
    ds = displays(log)
    print("## Our hints' frames, our app left out of the filter or not\n")
    events = [x for x in log if x["kind"] in ("show", "hide", "pass")]
    frames = [x for x in log if x["kind"] == "frame" and x["s"] == 0]
    rows = []
    for pass_ in ("excluded", "included"):
        evs = [e for e in events if e.get("pass") == pass_]
        start = next((e["t"] for e in evs if e["kind"] == "pass"), None)
        acts = [e for e in evs if e["kind"] in ("show", "hide")]
        if start is None or not acts:
            continue
        for d in range(len(ds)):
            fs = [f for f in frames if f.get("pass") == pass_ and f["d"] == d]
            base = [f for f in fs if start + 1 <= f["t"] < acts[0]["t"]]
            base_s = acts[0]["t"] - start - 1
            per = {"show": [], "hide": []}
            area = {"show": [], "hide": []}
            differ = {"show": 0, "hide": 0}
            checked = {"show": 0, "hide": 0}
            for i, e in enumerate(acts):
                end = acts[i + 1]["t"] if i + 1 < len(acts) else e["t"] + 1.5
                inside = [f for f in fs if e["t"] <= f["t"] < end and f["area"] > 0]
                per[e["kind"]].append(len(inside))
                for f in inside:
                    area[e["kind"]].append(f["area"] / out_area(ds, d, "points") * 100)
                    differ[e["kind"]] += f.get("differ_px") or 0
                    checked[e["kind"]] += f.get("checked_px") or 0
            for kind in ("show", "hide"):
                rows.append([
                    pass_, name_of(ds, d), kind, fmt(len(base) / base_s if base_s > 0 else None),
                    fmt(statistics.mean(per[kind]) if per[kind] else None),
                    fmt(pct(area[kind], 50)), fmt(checked[kind]),
                    fmt(differ[kind] / checked[kind] * 100 if checked[kind] else None, 2),
                ])
    table(["pass", "display", "event", "still complete/s", "complete frames an event", "dirty % of display p50", "px checked", "% changed"], rows)


def reads(run):
    log = lines(run / "reads.jsonl")
    if not log:
        return
    ds = displays(log)
    print("## Pixels on demand: ms a read\n")
    groups = defaultdict(list)
    for x in log:
        if x["kind"] == "read" and x["ok"]:
            groups[(x["d"], x["res"], x["scene"], x["reader"], x["size"])].append(x["ms"])
    order = {"1": 0, "4": 1, "16": 2, "16 box": 3, "whole": 4}
    readers = {"held": 0, "copy": 1, "shot": 2}
    rows = []
    for (d, res, scene, reader, size), ms in sorted(groups.items(), key=lambda kv: (kv[0][0], kv[0][1], kv[0][2], readers[kv[0][3]], order[kv[0][4]])):
        rows.append([name_of(ds, d), res, scene, reader, size, len(ms), fmt(pct(ms, 50), 2), fmt(pct(ms, 95), 2), fmt(max(ms), 2)])
    table(["display", "res", "scene", "reader", "tiles", "n", "p50", "p95", "max"], rows)
    fails = [x for x in log if x["kind"] == "read" and not x["ok"]]
    if fails:
        print(f"Failed reads: {len(fails)}\n")
    print("### The passes' streams\n")
    rows = []
    for x in log:
        if x["kind"] == "pass":
            c = x["counts"]
            rows.append([
                name_of(ds, x["d"]), x["res"], x["scene"], x["reader"], fmt(x["start_ms"], 0),
                fmt(x["complete_per_s"]), x["gaps_over_25ms"], fmt(x["gap_max_ms"], 0),
                fmt(x["copy_us"][0], 0), fmt(x["copy_us"][1], 0), fmt(x["copy_us"][2], 0),
                fmt(x["copy_px_mean"], 0), fmt(x["copy_cpu_s"] / x["seconds"] * 100 if x["seconds"] else None, 2),
            ])
    table(["display", "res", "scene", "reader", "start ms", "complete/s", "gaps > 25 ms", "gap max ms", "copy µs p50", "p95", "max", "px a copy", "copy % core"], rows)
    print("### The copy against whole frames, while scrolling\n")
    rows = [[name_of(ds, x["d"]), x["res"], x["checked"], x["frames_differing"], fmt(x["bytes_differing"]), fmt(x["bytes_checked"])]
            for x in log if x["kind"] == "verify"]
    table(["display", "res", "frames checked", "differing", "bytes differing", "bytes checked"], rows)


def depth(run):
    log = lines(run / "depth.jsonl")
    if not log:
        return
    ds = displays(log)
    print("## Queue depth, memory and dropped frames, while scrolling\n")
    rows = []
    for x in log:
        if x["kind"] == "depth":
            rd = x["top_after"].get("replayd")
            n = x.get("surfaces")
            pool = x.get("surface_bytes")
            rows.append([
                name_of(ds, x["d"]), x["res"], x["depth"], fmt(x["hold"]), "×".join(str(v) for v in x["size"]),
                fmt(x["complete_per_s"]), x["gaps_over_25ms"], fmt(x["gap_max_ms"], 0),
                fmt(n), fmt(pool / n / 1_048_576 if n else None, 1), fmt(pool / 1_048_576 if pool is not None else None, 0),
                fmt(x["own_after"] / 1_048_576, 0), fmt(rd, 0),
            ])
    table(["display", "res", "depth", "hold", "size", "complete/s", "gaps > 25 ms", "gap max ms", "surfaces", "MiB each", "pool MiB", "own MiB", "replayd MB"], rows)


def points(run):
    log = lines(run / "points.jsonl")
    if not log:
        return
    ds = displays(log)
    print("## Points against pixels: our pages captured\n")
    rows = []
    for x in log:
        if x["kind"] == "captured":
            v = x.get("vs_render") or {}
            rows.append([name_of(ds, x["d"]), x["res"], x["page"], f'{x["w"]}×{x["h"]}', fmt(v.get("mean_abs"), 2), fmt(v.get("share_over_2"), 4)])
    table(["display", "res", "page", "size", "mean |Δ| vs Chrome's render", "share > 2"], rows)
    print("## A tile's search by QoS\n")
    rows = []
    for x in log:
        if x["kind"] == "qos":
            rows.append([x["qos"], fmt(x["set"]), x["res"], x["tiles"], fmt(x["tile_us"][0], 0), fmt(x["tile_us"][1], 0), fmt(x["tile_us"][2], 0),
                         fmt(x["search_us"][0], 0), fmt(x["search_us"][1], 0), fmt(x["cpu_s"], 3), fmt(x["cycles"] / 1e6, 0)])
    table(["QoS", "set", "res", "tiles", "tile µs p50", "p95", "max", "search µs p50", "p95", "CPU s", "Mcycles"], rows)


def busy_hz(log):
    for x in log:
        if x["kind"] == "busy_hz":
            return x["hz"]
    return None


def core_pct(x, hz):
    if not hz:
        return None
    return x["own_cycles"] / (hz * x["secs"]) * 100


def frames_of(x):
    f = x.get("frames")
    if not f:
        return None
    return sum(e["counts"]["complete"] for e in f), sum(e["counts"]["idle"] for e in f)


def idle(run):
    log = lines(run / "idle.jsonl")
    if not log:
        return
    hz = busy_hz(log)
    print(f"## An open stream at rest (busy clock {fmt(hz / 1e9 if hz else None, 2)} GHz)\n")
    slices = [x for x in log if x["kind"] == "slice"]
    rows = []
    for x in slices:
        fr = frames_of(x)
        rows.append([
            x["what"]["round"], x["what"]["state"], fmt(x["secs"], 0), fmt(core_pct(x, hz), 3), fmt(x["own_cpu_pct"], 3),
            fmt(x["own_wakeups"] / x["secs"]), fmt(x["windowserver_pct"], 3), fmt(x["replayd_pct"], 3), fmt(x["all_pct"], 2),
            fmt(fr[0] / x["secs"], 2) if fr else "–", fmt(fr[1] / x["secs"], 1) if fr else "–", fmt(x["input"]),
        ])
    table(["round", "state", "s", "own % core (cycles)", "own % (time)", "wakeups/s", "WindowServer %", "replayd %", "all %", "complete/s", "idle/s", "input"], rows)
    print("Means over the rounds, slices without input:\n")
    groups = defaultdict(list)
    for x in slices:
        if not x["input"] and not x["locked"]:
            groups[x["what"]["state"]].append(x)
    rows = []
    for state in ("none", "stopped", "slowed", "open"):
        xs = groups.get(state, [])
        if not xs:
            continue
        m = lambda f: statistics.mean(f(x) for x in xs)
        rows.append([state, len(xs), fmt(m(lambda x: core_pct(x, hz) or 0), 3), fmt(m(lambda x: x["own_wakeups"] / x["secs"])),
                     fmt(m(lambda x: x["windowserver_pct"]), 3), fmt(m(lambda x: x["replayd_pct"]), 3), fmt(m(lambda x: x["all_pct"]), 2)])
    table(["state", "slices", "own % core", "wakeups/s", "WindowServer %", "replayd %", "all %"], rows)
    print("Top executables by slice, % of a core:\n")
    for x in slices:
        top = ", ".join(f"{n} {v}" for n, v in x["top_pct"][:6])
        print(f"- round {x['what']['round']} {x['what']['state']}: {top}")
    print()


def busy(run):
    log = lines(run / "busy.jsonl")
    if not log:
        return
    ds = displays(log)
    hz = busy_hz(log)
    print("## An open stream while Chrome scrolls\n")
    rows = []
    for x in log:
        if x["kind"] == "slice":
            fr = frames_of(x)
            rows.append([
                x["what"]["round"], name_of(ds, x["what"]["d"]), x["what"]["state"], fmt(core_pct(x, hz), 3), fmt(x["own_cpu_pct"], 3),
                fmt(x["windowserver_pct"], 2), fmt(x["replayd_pct"], 3), fmt(x["chrome_pct"], 2), fmt(x["all_pct"], 1),
                fmt(fr[0] / x["secs"]) if fr else "–", fmt(x["input"]),
            ])
    table(["round", "display", "state", "own % core", "own % (time)", "WindowServer %", "replayd %", "our Chrome %", "all %", "complete/s", "input"], rows)


def opening(run):
    log = lines(run / "open.jsonl")
    if not log:
        return
    ds = displays(log)
    print("## Opening a stream\n")
    groups = defaultdict(list)
    for x in log:
        if x["kind"] == "open":
            groups[(x["d"], x["res"], x["how"])].append(x)
    rows = []
    for (d, res, how), xs in sorted(groups.items()):
        for key in ("content_ms", "made_ms", "start_ms", "first_ms", "stop_ms"):
            v = [x.get(key) for x in xs if x.get(key) is not None]
            if not v:
                continue
            rows.append([name_of(ds, d), res, how, key, len(v), fmt(pct(v, 50)), fmt(pct(v, 95)), fmt(max(v)), fmt(min(v))])
    table(["display", "res", "how", "measure", "n", "p50", "p95", "max", "min"], rows)
    print("### Slowing to 1 a second and back, while scrolling\n")
    rows = []
    for x in log:
        if x["kind"] == "update":
            slow = x["slow_frames_ms"]
            after = [t for t in slow if t > 200]
            rows.append([name_of(ds, x["d"]), x["k"], fmt(x["slow_ms"]), fmt(x["fast_ms"]), len(slow), len(after),
                         fmt(x["first_fast_ms"]), fmt(max(x["fast_gaps_ms"]) if x["fast_gaps_ms"] else None)])
    table(["display", "k", "update to 1/s ms", "back to 60 ms", "frames in 3.5 s slow", "after the first 200 ms", "first fast frame ms", "fast gap max ms"], rows)


def fullscreen(run):
    log = lines(run / "fullscreen.jsonl")
    if not log:
        return
    ds = displays(log)
    hz = busy_hz(log)
    print("## A full-screen video\n")
    for x in log:
        if x["kind"] == "full":
            p = x.get("page", x)
            print(f"- round {x.get('round', 0)}: our page's window {p.get('frame')}, covers the display: {fmt(p.get('covers_display'))}, title: {p.get('title', p.get('video_element'))}")
    print()
    rows = []
    for x in log:
        if x["kind"] == "slice":
            per = {e["d"]: e["counts"]["complete"] / x["secs"] for e in (x.get("frames") or [])}
            rows.append([
                f'{x["what"].get("round", 0)}.{x["what"]["k"]}', x["what"]["state"], fmt(core_pct(x, hz), 3), fmt(x["own_cpu_pct"], 3),
                fmt(x["windowserver_pct"], 2), fmt(x["replayd_pct"], 3), fmt(x["chrome_pct"], 2), fmt(x["all_pct"], 1),
                " / ".join(f"{name_of(ds, d)} {fmt(v)}" for d, v in sorted(per.items())),
                fmt(x["page"]["covers_display"]) if "page" in x else fmt(x.get("still_full")),
                f'{(x.get("page_before") or {}).get("title")} → {(x.get("page") or {}).get("title")}' if "page" in x else "–",
                fmt(x["input"]),
            ])
    table(["round.k", "state", "own % core", "own % (time)", "WindowServer %", "replayd %", "our Chrome %", "all %", "complete/s", "full screen", "page's title, before → after", "input"], rows)
    print("Means, by state, of slices whose video played:\n")
    groups = defaultdict(list)
    for x in log:
        if x["kind"] == "slice":
            t0 = ((x.get("page_before") or {}).get("title") or "")
            t1 = ((x.get("page") or {}).get("title") or "")
            moved = t0.startswith("video element") and t1.startswith("video element") and t0.split()[2] != t1.split()[2]
            if moved:
                groups[x["what"]["state"]].append(x)
    rows = []
    for state, xs in sorted(groups.items()):
        m = lambda f: statistics.mean(f(x) for x in xs)
        rows.append([state, len(xs), fmt(m(lambda x: core_pct(x, hz) or 0), 3), fmt(m(lambda x: x["windowserver_pct"]), 2),
                     fmt(m(lambda x: x["replayd_pct"]), 3), fmt(m(lambda x: x["chrome_pct"]), 2)])
    table(["state", "slices", "own % core", "WindowServer %", "replayd %", "our Chrome %"], rows)


def watch(run):
    log = lines(run / "watch.jsonl")
    if not log:
        return
    print("## What macOS showed\n")
    for x in log:
        if x["kind"] == "shown":
            print(f"- t {x['t']:.0f} s {x.get('phase', x.get('at'))}: came {x.get('came', x.get('windows'))}, went {x.get('went', [])}")
        elif x["kind"] == "power":
            print(f"- t {x['t']:.0f} s power: asleep {x['asleep']}, locked {x['locked']}")
        elif x["kind"] == "say":
            print(f"- t {x['t']:.0f} s {x['what']}")
    print()
    rows = []
    for x in log:
        if x["kind"] == "second" and x.get("frames"):
            c = [(e["d"], e["counts"]) for e in x["frames"]]
            if x["locked"] or any(x["asleep"]) or any(v["suspended"] or v["blank"] or v["stopped"] for _, v in c):
                rows.append([fmt(x["t"], 0), x["phase"], fmt(x["locked"]), str(x["asleep"]),
                             "; ".join(f"{d}: {v['complete']} complete {v['idle']} idle {v['blank']} blank {v['suspended']} suspended {v['stopped']} stopped" for d, v in c)])
    if rows:
        table(["t s", "phase", "locked", "asleep", "frames"], rows)
    events = [x for x in log if x["kind"] == "stream_event"]
    for x in events:
        print(f"- t {x['t']:.0f} s stream {x['d']}: {x['what']} {x.get('detail') or ''}")
    print()


def main():
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    run = Path(sys.argv[1])
    for part in (rects, hints, points, reads, depth, opening, idle, busy, fullscreen, watch):
        part(run)
    return 0


if __name__ == "__main__":
    sys.exit(main())
