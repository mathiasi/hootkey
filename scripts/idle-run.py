#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-3.0-or-later
"""What a running Hootkey costs on the Mac while nothing happens: the
Mac's counterpart of idle-run.ps1, for M3 Part B's step 8 and the idle row
of its done table (docs/plans/M3.md). Run it on the Mac, unlocked, with
Hootkey running:

    scripts/idle-run.py [--minutes 10] [--slice 60] [--settle 70]
        [--name hootkey] [--also WindowServer,replayd] [--out result.txt]

It only reads: it starts nothing but `caffeinate`, which keeps the Mac and
its displays awake until the run ends, stops nothing, sends no input and
changes no setting. Keep off the keyboard and mouse, with nothing playing or
updating on either display. It measures in slices, and counts only the ones
that are truly still (D-045): no input, not locked, and not in or right
after a burst of more than 100 accessibility notices a minute, read from
the worker's line in Hootkey's log. So coming back early spoils only those.

With vision on, a slice counts only if capture was parked all through it, by
vision's lines in the same log since this Hootkey started. Capture parks
after 60 s without input, which is why it settles for longer than that first.
If capture is open though there was no input for that long, the result says
so: that is a fault in Hootkey, not in the run. Only the last input is known,
so in a slice with some, the time before it isn't checked for that.

The share of a core comes from the process's cycle counter
(`proc_pid_rusage`), at a busy thread's pace, as `live quiet` counts it.
CPU time reads higher on the Mac's efficiency cores, so it is shown beside
cycles, not instead. Wakeups are the process's interrupt and package-idle
wakeups, added up. A timer's wake is always one interrupt wakeup. It is a
package-idle one too only if the whole chip was idle then, so the two are
also shown apart. Threads have CPU time only: the kernel keeps no cycles per
thread.
Processes of other users, such as WindowServer, can't be read that way
without root, so `--also` gives their CPU time from `ps`: WindowServer and
`replayd` are what an open stream costs beside Hootkey itself (D-050).

Logs nothing and keeps no names but executables' and threads'.
"""

import argparse
import ctypes
import glob
import math
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone

LIBPROC = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
LIBC = ctypes.CDLL(None)

RUSAGE_INFO_V4 = 4
PROC_PIDTBSDINFO = 3
PROC_PIDTHREADINFO = 5
PROC_PIDLISTTHREADS = 6

# Offsets into rusage_info_v4's 64-bit fields, after its 16-byte UUID
# (<sys/resource.h>).
RU_USER, RU_SYSTEM, RU_IDLE_WAKEUPS, RU_INTERRUPT_WAKEUPS = 0, 1, 2, 3
RU_FOOTPRINT = 7
RU_INSTRUCTIONS, RU_CYCLES = 29, 30

BURST = 100  # notices a minute (D-045)
PARKS_AFTER = 60  # seconds without input (`power::IDLE`)
PARKS_SLACK = 5  # seconds more: Hootkey looks once a second


class RusageV4(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16), ("v", ctypes.c_uint64 * 40)]


class ThreadInfo(ctypes.Structure):
    """`struct proc_threadinfo` (<sys/proc_info.h>); times in ns."""

    _fields_ = [
        ("user", ctypes.c_uint64),
        ("system", ctypes.c_uint64),
        ("cpu_usage", ctypes.c_int32),
        ("policy", ctypes.c_int32),
        ("run_state", ctypes.c_int32),
        ("flags", ctypes.c_int32),
        ("sleep_time", ctypes.c_int32),
        ("curpri", ctypes.c_int32),
        ("priority", ctypes.c_int32),
        ("maxpriority", ctypes.c_int32),
        ("name", ctypes.c_char * 64),
    ]


class BsdInfo(ctypes.Structure):
    """`struct proc_bsdinfo` (<sys/proc_info.h>), whose end is when the
    process started."""

    _fields_ = [
        ("before", ctypes.c_uint8 * 120),
        ("start_s", ctypes.c_uint64),
        ("start_us", ctypes.c_uint64),
    ]


def timebase_ns():
    tb = (ctypes.c_uint32 * 2)()
    LIBC.mach_timebase_info(tb)
    return tb[0] / tb[1]


TICK_NS = timebase_ns()


def rusage(pid):
    r = RusageV4()
    if LIBPROC.proc_pid_rusage(pid, RUSAGE_INFO_V4, ctypes.byref(r)) != 0:
        return None
    v = r.v
    return {
        "cpu_s": (v[RU_USER] + v[RU_SYSTEM]) * TICK_NS / 1e9,
        "wakeups": v[RU_IDLE_WAKEUPS] + v[RU_INTERRUPT_WAKEUPS],
        "idle_wakeups": v[RU_IDLE_WAKEUPS],
        "footprint": v[RU_FOOTPRINT],
        "instructions": v[RU_INSTRUCTIONS],
        "cycles": v[RU_CYCLES],
    }


def threads(pid):
    """Each live thread's name and CPU time in seconds, by thread id."""
    ids = (ctypes.c_uint64 * 1024)()
    n = LIBPROC.proc_pidinfo(pid, PROC_PIDLISTTHREADS, 0, ids, ctypes.sizeof(ids))
    out = {}
    for i in range(max(n, 0) // 8):
        t = ThreadInfo()
        got = LIBPROC.proc_pidinfo(
            pid, PROC_PIDTHREADINFO, ctypes.c_uint64(ids[i]), ctypes.byref(t), ctypes.sizeof(t)
        )
        if got == ctypes.sizeof(t):
            name = t.name.decode(errors="replace") or "-"
            out[ids[i]] = (name, (t.user + t.system) / 1e9)
    return out


def started_at(pid):
    """When the process started, as `time.time` counts."""
    info = BsdInfo()
    size = ctypes.sizeof(info)
    if LIBPROC.proc_pidinfo(pid, PROC_PIDTBSDINFO, ctypes.c_uint64(0), ctypes.byref(info), size) != size:
        return None
    return info.start_s + info.start_us / 1e6


def pid_path(pid):
    buf = ctypes.create_string_buffer(4096)
    n = LIBPROC.proc_pidpath(pid, buf, ctypes.sizeof(buf))
    return buf.value.decode(errors="replace") if n > 0 else "?"


def ps_cpu_seconds(pid):
    """A process's CPU time so far, from ps, for processes we can't read."""
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout
    parts = out.strip().split(":")
    if len(parts) < 2:
        return None
    s = float(parts[-1]) + 60 * float(parts[-2])
    if len(parts) == 3:
        s += 3600 * float(parts[0])
    return s


def input_idle_seconds():
    out = subprocess.run(
        ["ioreg", "-c", "IOHIDSystem", "-d", "4", "-r", "-k", "HIDIdleTime"],
        capture_output=True,
        text=True,
    ).stdout
    m = re.search(r'"HIDIdleTime" = (\d+)', out)
    return int(m.group(1)) / 1e9 if m else None


def locked():
    out = subprocess.run(["ioreg", "-n", "Root", "-d1", "-a"], capture_output=True, text=True).stdout
    return bool(re.search(r"<key>CGSSessionScreenIsLocked</key>\s*<true/>", out))


def busy_hz():
    """Cycles a second of a busy thread, the best of five tries."""
    me = os.getpid()
    best = 0.0
    for _ in range(5):
        a = rusage(me)["cycles"]
        t0 = time.perf_counter()
        x = 0
        while time.perf_counter() - t0 < 0.3:
            x += 1
        b = rusage(me)["cycles"]
        best = max(best, (b - a) / (time.perf_counter() - t0))
    return best


def parent(pid):
    out = subprocess.run(["ps", "-o", "ppid=", "-p", str(pid)], capture_output=True, text=True).stdout
    return int(out) if out.strip() else None


def one(name):
    """The process with this name. One that it started itself doesn't count:
    with Caps Lock as the hotkey, Hootkey's guard (D-072) has the same name."""
    out = subprocess.run(["pgrep", "-x", name], capture_output=True, text=True).stdout.split()
    pids = [int(p) for p in out]
    pids = [p for p in pids if parent(p) not in pids]
    if len(pids) != 1:
        sys.exit(f"{len(pids)} processes are named {name}; need one.")
    return pids[0]


def sample(pid, also):
    ru = rusage(pid)
    if ru is None:
        sys.exit(f"pid {pid} can't be read any more; did it quit?")
    return {
        "t": time.time(),
        "ru": ru,
        "threads": threads(pid),
        "also": {name: ps_cpu_seconds(p) for name, p in also.items()},
        "idle_s": input_idle_seconds(),
        "locked": locked(),
    }


WORKER = re.compile(
    r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?Z\s+INFO hootkey_a11y::mac::worker: "
    r"worker in the last minute (.*)$"
)


# Vision's lines: when its power changed, and once a minute.
VISION = re.compile(
    r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?Z\s+INFO hootkey::vision: "
    r"vision(?:'s power changed| in the last minute) .*?\bcapture=((?:\d+:[a-z]+ ?)+)"
)


def log_time(m):
    """The time of a log line, from its first two groups."""
    t = datetime.fromisoformat(m.group(1)).replace(tzinfo=timezone.utc).timestamp()
    return t + float(m.group(2) or 0)


def log_lines(log_dir, pattern):
    """The matches in the two newest logs, oldest first."""
    for path in sorted(glob.glob(os.path.join(log_dir, "hootkey.*.log")), key=os.path.getmtime)[-2:]:
        with open(path, errors="replace") as f:
            for line in f:
                m = pattern.match(line)
                if m:
                    yield m


def worker_minutes(log_dir, start, end):
    """The worker's minute lines between start and end: (time, notices,
    the apps behind the most of them)."""
    out = []
    for m in log_lines(log_dir, WORKER):
        t = log_time(m)
        if not (start - 120 <= t <= end + 120):
            continue
        fields = m.group(3)
        notices = re.search(r"\bnotices=(\d+)", fields)
        top = re.search(r"\btop=(.*)$", fields)
        apps = []
        if top:
            for part in top.group(1).split(", "):
                words = part.split()
                if len(words) >= 3:
                    app = " ".join(words[:-2])
                    if app not in apps:
                        apps.append(app)
        out.append((t, int(notices.group(1)) if notices else 0, apps[:2]))
    return out


def capture_states(log_dir, start, end):
    """What vision's lines from start, when this Hootkey started, up to end
    say of capture: (time, whether it was parked on every display). Each holds
    until the next. An earlier Hootkey's say nothing of this one."""
    out = []
    for m in log_lines(log_dir, VISION):
        t = log_time(m)
        if start <= t <= end:
            states = [d.split(":")[1] for d in m.group(3).split()]
            out.append((t, all(s == "parked" for s in states)))
    return sorted(out)


def not_parked(states, a, b):
    """Whether capture wasn't parked at some time from a to b. Nothing known
    yet counts as parked: without vision there are no lines."""
    before = [parked for t, parked in states if t <= a]
    during = [parked for t, parked in states if a < t <= b]
    return not all(before[-1:] + during)


def burst_in(minutes, a, b):
    """Why a slice from a to b is in or right after a burst, if it is: the
    largest burst it touches."""
    hits = [(n, apps) for t, n, apps in minutes if n > BURST and t - 60 < b and a < t + 60]
    if not hits:
        return None
    notices, apps = max(hits, key=lambda h: h[0])
    return f"burst of {notices}: {', '.join(apps) or '?'}"


def wakeups_a_second(wakeups, idle, seconds):
    return (
        f"{wakeups / seconds:.1f} wakeups a second "
        f"({(wakeups - idle) / seconds:.1f} interrupt, {idle / seconds:.1f} package-idle)"
    )


def pct(seconds_of_work, seconds):
    return 100.0 * seconds_of_work / seconds if seconds > 0 else 0.0


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--minutes", type=float, default=10)
    ap.add_argument("--slice", type=int, default=60, help="seconds")
    ap.add_argument("--settle", type=int, default=70, help="seconds before the first slice")
    ap.add_argument("--name", default="hootkey")
    ap.add_argument("--also", default="WindowServer,replayd", help="other processes, by name, comma-separated")
    ap.add_argument("--log-dir", default=os.path.expanduser("~/Library/Logs/Hootkey"))
    ap.add_argument("--out")
    args = ap.parse_args()

    pid = one(args.name)
    started = started_at(pid)
    if rusage(pid) is None or started is None:
        sys.exit(f"can't read {args.name}'s usage (pid {pid})")
    also = {}
    for name in filter(None, args.also.split(",")):
        found = subprocess.run(["pgrep", "-x", name], capture_output=True, text=True).stdout.split()
        if found:
            also[name] = int(found[0])
    if locked():
        sys.exit("the screen is locked; unlock it and start again")

    hz = busy_hz()
    awake = subprocess.Popen(["caffeinate", "-d", "-i", "-w", str(os.getpid())])
    print(f"{args.name} (pid {pid}); a busy thread runs at {hz / 1e9:.2f} GHz; settling {args.settle} s")
    time.sleep(args.settle)

    first = sample(pid, also)
    seen = dict(first["threads"])
    started_during = 0
    slices = []
    n = max(1, math.ceil(args.minutes * 60 / args.slice))
    prev = first
    for i in range(1, n + 1):
        until = first["t"] + min(i * args.slice, args.minutes * 60)
        time.sleep(max(0.0, until - time.time()))
        now = sample(pid, also)
        for tid, v in now["threads"].items():
            if tid not in seen:
                started_during += 1
            seen[tid] = v
        took = now["t"] - prev["t"]
        slices.append(
            {
                "a": prev["t"],
                "b": now["t"],
                "s": took,
                "cycles": now["ru"]["cycles"] - prev["ru"]["cycles"],
                "cpu_s": now["ru"]["cpu_s"] - prev["ru"]["cpu_s"],
                "wakeups": now["ru"]["wakeups"] - prev["ru"]["wakeups"],
                "idle_wakeups": now["ru"]["idle_wakeups"] - prev["ru"]["idle_wakeups"],
                "input": now["idle_s"] is None or now["idle_s"] < took,
                "idle_s": now["idle_s"] or 0.0,
                "locked": prev["locked"] or now["locked"],
                "also": {
                    k: (now["also"][k] - prev["also"][k])
                    if now["also"].get(k) is not None and prev["also"].get(k) is not None
                    else None
                    for k in also
                },
            }
        )
        print(f"slice {i} of {n}: {pct(slices[-1]['cycles'] / hz, took):.3f}% of a core")
        prev = now
    awake.terminate()

    last = prev
    seconds = last["t"] - first["t"]
    minutes = worker_minutes(args.log_dir, first["t"], last["t"])
    states = capture_states(args.log_dir, started, last["t"])
    for s in slices:
        s["burst"] = burst_in(minutes, s["a"], s["b"])
        s["open"] = not_parked(states, s["a"], s["b"])
        # From here on it should have been parked, going by the last input.
        due = max(s["a"], s["b"] - s["idle_s"] + PARKS_AFTER + PARKS_SLACK)
        s["late"] = due < s["b"] and not_parked(states, due, s["b"])
        s["still"] = not (s["input"] or s["locked"] or s["burst"] or s["open"])
    still = [s for s in slices if s["still"]]
    still_s = sum(s["s"] for s in still)

    cycles = last["ru"]["cycles"] - first["ru"]["cycles"]
    instructions = last["ru"]["instructions"] - first["ru"]["instructions"]
    cpu_s = last["ru"]["cpu_s"] - first["ru"]["cpu_s"]
    wakeups = last["ru"]["wakeups"] - first["ru"]["wakeups"]
    idle_wakeups = last["ru"]["idle_wakeups"] - first["ru"]["idle_wakeups"]

    def mark(s):
        if s["locked"]:
            return " (locked)"
        if s["input"]:
            return " (input)"
        if s["burst"]:
            return f" ({s['burst']})"
        if s["open"]:
            return " (capture open)"
        return ""

    lines = [
        f"{datetime.now():%Y-%m-%d %H:%M}: {args.name} (pid {pid}), {pid_path(pid)}",
        f"{seconds:.1f} s: {pct(cycles / hz, seconds):.3f}% of a core by cycles "
        f"({cycles / 1e6:.1f} M cycles, {instructions / 1e6:.1f} M instructions, at {hz / 1e9:.2f} GHz); "
        f"{pct(cpu_s, seconds):.3f}% by CPU time; {wakeups_a_second(wakeups, idle_wakeups, seconds)}; "
        f"{last['ru']['footprint'] / 2**20:.0f} MB footprint; {len(last['threads'])} threads, "
        f"{started_during} of them started during the run",
    ]
    if still:
        still_cycles = sum(s["cycles"] for s in still)
        lines.append(
            f"Still slices: {len(still)} of {len(slices)}, {still_s:.0f} s: "
            f"{pct(still_cycles / hz, still_s):.3f}% of a core by cycles, "
            f"{pct(sum(s['cpu_s'] for s in still), still_s):.3f}% by CPU time, "
            + wakeups_a_second(
                sum(s["wakeups"] for s in still), sum(s["idle_wakeups"] for s in still), still_s
            )
        )
    else:
        lines.append("No slice was still: each had input, a lock, a burst, or capture open.")
    lines.append(
        "Per slice, % of a core by cycles: "
        + ", ".join(f"{pct(s['cycles'] / hz, s['s']):.3f}{mark(s)}" for s in slices)
    )
    for name in also:
        vals = [s["also"][name] for s in slices]
        per = ", ".join("?" if v is None else f"{pct(v, s['s']):.1f}" for v, s in zip(vals, slices))
        known = [(v, s) for v, s in zip(vals, slices) if v is not None and s["still"]]
        on_still = (
            f"; still slices {pct(sum(v for v, _ in known), sum(s['s'] for _, s in known)):.2f}%"
            if known
            else ""
        )
        lines.append(f"{name}, % of a core by CPU time, per slice: {per}{on_still}")
    late = [i for i, s in enumerate(slices, 1) if s["late"]]
    if not states:
        lines.append("No vision lines in the log, so vision is taken to be off.")
    elif late:
        lines.append(
            f"FAULT: capture was open in slice {', '.join(map(str, late))}, "
            f"though there had been no input for over {PARKS_AFTER} s."
        )
    else:
        parked = sum(not s["open"] for s in slices)
        lines.append(
            f"Capture was parked all through {parked} of {len(slices)} slices, "
            f"and always once there had been no input for {PARKS_AFTER + PARKS_SLACK} s."
        )
        unchecked = [i for i, s in enumerate(slices, 1) if s["input"]]
        if unchecked:
            lines[-1] += (
                f" Not checked: slice {', '.join(map(str, unchecked))} before the last input in it."
            )
    if not minutes:
        lines.append("No worker lines in the log for the run, so bursts weren't checked.")

    lines.append("")
    lines.append("By thread, CPU time over the run (threads that ended during it aren't listed):")
    rows = []
    for tid, (name, end_s) in last["threads"].items():
        start_s = first["threads"].get(tid, (name, 0.0))[1]
        rows.append((end_s - start_s, name, tid))
    rows.sort(reverse=True)
    for used, name, tid in rows:
        if used > 0:
            lines.append(f"  {name:<28} {used * 1e3:9.1f} ms  {pct(used, seconds):.4f}%")
    result = "\n".join(lines)
    print()
    print(result)
    if args.out:
        with open(args.out, "w") as f:
            f.write(result + "\n")


if __name__ == "__main__":
    main()
