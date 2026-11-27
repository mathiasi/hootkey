# SPDX-License-Identifier: GPL-3.0-or-later
"""t2 per variant and display from `mac-overlay run --log` files.

    python3 -I spikes/mac-overlay/t2.py logs/tune.jsonl [more.jsonl ...]

Prints n, p50 / p95 / max of t2 and how many triggers took longer than two
frames at 60 Hz, counted as J-overlay.md did (over 2 × 16.7 ms), leaving out
each run's first trigger as `run` does. Percentiles are the spike's own: the
value at rank ceil(p * n).

Checked on logs/tune.jsonl: it gives J-overlay.md's figures on the Dell
(layers 31.5 / 51.8 / 79.0 ms, 47 of 99 over two frames; Metal 28 of 99).
"""

import json
import math
import sys
from collections import defaultdict

OVER_MS = 2 * 16.7


def pct(values, p):
    ordered = sorted(values)
    rank = math.ceil(p / 100 * len(ordered))
    return ordered[min(max(rank, 1), len(ordered)) - 1]


def main(paths):
    groups = defaultdict(list)
    missed = defaultdict(int)
    for path in paths:
        with open(path, encoding="utf-8") as f:
            for line in f:
                row = json.loads(line)
                if row["trigger"] == 0:
                    continue
                key = (
                    path,
                    row["kind"],
                    row["mode"],
                    "hot" if row["hot"] else "",
                    "unsynced" if row["unsynced"] else "",
                    row["hints"],
                    row["display"],
                )
                if row["t2_ms"] is None:
                    missed[key] += 1
                else:
                    groups[key].append(row["t2_ms"])
    print("file | variant | hints | display | n | t2 p50 / p95 / max ms | over 2 frames | missed")
    for key in sorted(groups):
        path, kind, mode, hot, unsynced, hints, display = key
        t2 = groups[key]
        over = sum(1 for v in t2 if v > OVER_MS)
        variant = " ".join(w for w in (kind, mode, hot, unsynced) if w)
        print(
            f"{path} | {variant} | {hints} | {display} | {len(t2)} | "
            f"{pct(t2, 50):.1f} / {pct(t2, 95):.1f} / {max(t2):.1f} | "
            f"{over} of {len(t2)} | {missed[key]}"
        )


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    main(sys.argv[1:])
