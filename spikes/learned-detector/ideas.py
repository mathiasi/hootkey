# Two ideas tried after Spike P's results, on boxes that detect.py made.
#
#   python -I ideas.py clean OUT.json SHARE RATIO BOXES.json...
#     drops second boxes on one thing: from the most confident down, a box goes
#     if it and one that stayed overlap by at least SHARE of the smaller one,
#     and the larger is at most RATIO times the smaller. Several files are
#     joined first. hootkey-bench scores OUT.json.
#
#   python -I ideas.py filter CORPUS LABELS.json DRAW_DIR BOXES.json LEAST...
#     keeps today's hints (from hootkey-bench run --draw) only where a network
#     has a box of at least LEAST too, and counts them in the labelled windows.
#     A box counts if its middle is in the hint's box, or if it holds the
#     hint's click point and is at most 6 times the hint's box plus 400 px².
import json, os, sys


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def clean(boxes, share, ratio):
    kept = []
    for x in sorted(boxes, key=lambda b: -b[4]):
        for k in kept:
            w = min(x[0] + x[2], k[0] + k[2]) - max(x[0], k[0])
            h = min(x[1] + x[3], k[1] + k[3]) - max(x[1], k[1])
            small, large = sorted((x[2] * x[3], k[2] * k[3]))
            if small > 0 and max(w, 0) * max(h, 0) / small >= share and large / small <= ratio:
                break
        else:
            kept.append(x)
    return kept


def seen(hint, boxes):
    (cx, cy), (x, y, w, h) = hint["click"], hint["box"]
    return any(
        (x <= b[0] + b[2] / 2 < x + w and y <= b[1] + b[3] / 2 < y + h)
        or (b[0] <= cx < b[0] + b[2] and b[1] <= cy < b[1] + b[3] and b[2] * b[3] <= 6 * w * h + 400)
        for b in boxes
    )


def count(corpus, labels, draw, boxes, least):
    """Hints in the labelled windows, judged as hootkey-bench does."""
    n = dict.fromkeys(("right", "second", "nothing", "unclear"), 0)
    for run in sorted({l["run"] for l in labels}):
        ds = load(f"{corpus}/{run}/annotations.json")
        for im in ds["images"]:
            here = [l for l in labels if l["run"] == run and l["image_id"] == im["id"]]
            left, top = im["monitor_rect"][:2]
            net = [b for b in boxes[f"{run}/{im['file_name']}"] if least is not None and b[4] >= least]
            hinted = set()
            for hint in load(f"{draw}/{run}/{im['file_name'].replace('.png', '-hints.json')}") if here else []:
                cx, cy = hint["click"]
                rects = [w["rect"] for w in ds["windows"]]
                shown = next((i for i, r in enumerate(rects) if r[0] <= cx + left < r[2] and r[1] <= cy + top < r[3]), None)
                if all(l["window"] != shown for l in here) or (least is not None and not seen(hint, net)):
                    continue
                on = [(l["bbox"][2] * l["bbox"][3], i) for i, l in enumerate(here) if l["window"] == shown
                      and l["bbox"][0] <= cx < l["bbox"][0] + l["bbox"][2] and l["bbox"][1] <= cy < l["bbox"][1] + l["bbox"][3]]
                i = min(on)[1] if on else None
                n["nothing" if i is None else "unclear" if not here[i]["sure"] else "second" if i in hinted else "right"] += 1
                if i is not None and here[i]["sure"]:
                    hinted.add(i)
    return n


what, *args = sys.argv[1:] or [""]
if what == "clean" and len(args) >= 4:
    out, share, ratio = args[0], float(args[1]), float(args[2])
    files = [load(f)["images"] for f in args[3:]]
    images = {k: clean([b for f in files for b in f[k]], share, ratio) for k in files[0]}
    with open(out, "w", encoding="utf-8") as f:
        json.dump({"name": f"{' + '.join(os.path.basename(a)[:-5] for a in args[3:])}, cleaned", "images": images}, f)
elif what == "filter" and len(args) >= 5:
    corpus, labels, draw, boxes = args[0], load(args[1])["labels"], args[2], load(args[3])["images"]
    print("today's hints:", count(corpus, labels, draw, boxes, None))
    for least in args[4:]:
        print(f"with a box of at least {least}:", count(corpus, labels, draw, boxes, float(least)))
else:
    sys.exit("ideas.py clean OUT.json SHARE RATIO BOXES.json... | filter CORPUS LABELS.json DRAW_DIR BOXES.json LEAST...")
