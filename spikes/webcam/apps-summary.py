# SPDX-License-Identifier: GPL-3.0-or-later
"""Summarises one run of apps-check.ps1 from its logs: for each case, which
side opened, frames, and error codes. Numbers and codes only.

    python spikes/webcam/apps-summary.py spikes/webcam/logs/apps-<stamp>.jsonl
"""
import json
import sys
from pathlib import Path


def lines(path):
    if not path.exists():
        return []
    out = []
    for raw in path.read_text(encoding="utf-8-sig").splitlines():
        try:
            out.append(json.loads(raw))
        except ValueError:
            pass
    return out


def spike_summary(path):
    ls = lines(path)
    ev = lambda name: [l for l in ls if l.get("event") == name]
    opened = ev("opened")
    failed = ev("open_failed")
    first = ev("first_frame")
    frames = ev("frames")
    statuses = ev("status")
    notes = [l["what"] for l in ev("note") if "stream tick" not in l["what"]]
    errors = [f'{e["error"]["step"]} {e["error"]["code"]}' for e in ev("read_error")]
    first_ms = None
    if opened and first:
        first_ms = round((first[0]["at_us"] - opened[0]["t0_us"]) / 1000)
    return {
        "opened": bool(opened),
        "open_error": (f'{failed[0]["error"]["step"]} {failed[0]["error"]["code"]}' if failed else None),
        "first_frame_ms": first_ms,
        "frames_in": frames[0]["frames_in"] if frames else None,
        "format": (opened[0]["format"]["subtype"] + f' {opened[0]["format"]["width"]}x{opened[0]["format"]["height"]}'
                   f' {opened[0]["format"]["fps_num"]}/{opened[0]["format"]["fps_den"]}') if opened else None,
        "statuses": statuses,
        "notes": notes,
        "read_errors": errors,
    }


def window(points, a, b):
    """(count, seconds) between the last status at or before a and the last at
    or before b, from (at_us, count) pairs; None if there aren't two."""
    before = [p for p in points if p[0] <= a]
    by_b = [p for p in points if p[0] <= b]
    if not before or not by_b or by_b[-1][0] <= before[-1][0]:
        return None
    return by_b[-1][1] - before[-1][1], round((by_b[-1][0] - before[-1][0]) / 1e6, 1)


def frames_in_window(statuses, a, b):
    """Frames the spike counted between QPC times a and b, from its status lines."""
    return window([(s["at_us"], s["frames_in"]) for s in statuses], a, b)


def page_frames(page, case, a, b):
    st = [p for p in page if p["data"].get("case") == case and p["data"].get("phase") == "status"]
    return window([(p["at_us"], p["data"]["frames"]) for p in st], a, b)


def main():
    main_log = Path(sys.argv[1])
    stamp = main_log.stem.split("-", 1)[1]
    d = main_log.parent
    steps = lines(main_log)
    page = [p for p in lines(d / f"apps-{stamp}-page.jsonl") if p.get("event") == "page"]
    cases = []
    for s in steps:
        if s.get("kind") == "case" and s["case"] not in cases:
            cases.append(s["case"])
    for case in cases:
        st = {s["step"]: s for s in steps if s.get("kind") == "case" and s["case"] == case}
        sp = spike_summary(d / f"apps-{stamp}-{case}.jsonl")
        print(f"== {case}")
        print(f"   spike: opened {sp['opened']}, error {sp['open_error']}, first frame {sp['first_frame_ms']} ms,"
              f" frames {sp['frames_in']}, format {sp['format']}")
        if sp["notes"]:
            print(f"   spike notes: {sp['notes'][:6]}")
        if sp["read_errors"]:
            print(f"   spike read errors: {sp['read_errors'][:5]}")
        if case.endswith("-first") and not case.startswith(("camera-app", "chrome")):
            a, b = st["camera app start"]["at_us"], st["camera app checked"]["at_us"]
            w = st["camera app checked"]
            print(f"   camera app: running {w['state']['running']},"
                  f" window codes {w['window'].get('codes')}, texts {w['window'].get('texts')};"
                  f" spike (frames, s) while it was open {frames_in_window(sp['statuses'], a, b)}")
            a2 = st["camera app closed"]["at_us"]
            print(f"   spike (frames, s) after the camera app closed, until chrome started:"
                  f" {frames_in_window(sp['statuses'], a2, st['chrome start']['at_us'])}")
            pc = st["chrome start"]["page_case"]
            a, b = st["chrome start"]["at_us"], st["chrome closed"]["at_us"]
            ph = [p["data"] for p in page if p["data"].get("case") == pc and p["data"]["phase"] != "status"]
            print(f"   chrome: {[(x['phase'], x.get('name'), x.get('open_ms') or x.get('first_ms'), x.get('width'), x.get('frameRate')) for x in ph]}")
            stt = [p["data"]["frames"] for p in page if p["data"].get("case") == pc and p["data"]["phase"] == "status"]
            print(f"   chrome frames by second: {stt}; spike (frames, s) while chrome ran {frames_in_window(sp['statuses'], a, b)}")
            a3 = st["chrome closed"]["at_us"]
            print(f"   spike (frames, s) after chrome closed: {frames_in_window(sp['statuses'], a3, st['spike stopped']['at_us'])}")
        elif case.startswith("camera-app-first"):
            o, d2 = st["camera app open"], st["spike done"]
            print(f"   camera app before: codes {o['window'].get('codes')};"
                  f" after the spike: running {d2['state']['running']}, codes {d2['window'].get('codes')}")
        elif case.startswith("chrome-first"):
            o = st["chrome open"]["result"] or {}
            a = st["chrome open"]["at_us"]
            b = st["spike done"]["at_us"]
            ph = [p["data"] for p in page if p["data"].get("case") == case and p["data"]["phase"] != "status"]
            print(f"   chrome: {[(x['phase'], x.get('name'), x.get('open_ms') or x.get('first_ms'), x.get('width'), x.get('frameRate')) for x in ph]}")
            stt = [(p["data"]["frames"], p["data"]["muted"]) for p in page
                   if p["data"].get("case") == case and p["data"]["phase"] == "status"]
            print(f"   chrome frames by second (frames, muted): {stt}")
            print(f"   chrome (frames, s) while the spike ran: {page_frames(page, case, a + 2_000_000, b)}")


if __name__ == "__main__":
    main()
