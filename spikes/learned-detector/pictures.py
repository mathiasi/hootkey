# Pictures of the hints that each detector gives in the blind windows,
# coloured by the hand labels, cut to those windows. They show real apps: they
# stay in the git-ignored logs/.
#
#   python pictures.py CORPUS LABELS.json DRAW_DIR OUT_DIR NAME...
import json, os, sys
from PIL import Image, ImageDraw

corpus, labels, draw, out, *names = sys.argv[1:]
labels = json.load(open(labels))["labels"]
GREEN, YELLOW, RED, GREY = (0, 190, 60), (255, 190, 0), (240, 0, 0), (120, 120, 255)
WINDOWS = {("run1", 1): "fusion", ("run1", 2): "bambu-1", ("run3", 3): "bambu-2"}

for run in sorted({x["run"] for x in labels}):
    ds = json.load(open(f"{corpus}/{run}/annotations.json", encoding="utf-8"))
    for im in ds["images"]:
        here = [x for x in labels if x["run"] == run and x["image_id"] == im["id"]]
        if not here:
            continue
        mx, my = im["monitor_rect"][:2]
        rects = {w: ds["windows"][w]["rect"] for w in {x["window"] for x in here}}
        big = max(rects.values(), key=lambda r: (r[2] - r[0]) * (r[3] - r[1]))
        x0, y0 = max(0, big[0] - mx), max(0, big[1] - my)
        x1, y1 = min(im["width"], big[2] - mx), min(im["height"], big[3] - my)
        shot = Image.open(f"{corpus}/{run}/{im['file_name']}").convert("RGB").crop((x0, y0, x1, y1))
        for name in names:
            pic, n = shot.copy(), dict(right=0, second=0, nothing=0, unclear=0)
            d, taken = ImageDraw.Draw(pic), set()
            stem = os.path.splitext(im["file_name"])[0]
            for h in json.load(open(next(os.path.join(p, f) for p, _, fs in os.walk(f"{draw}/{name}/{run}") for f in fs if f.startswith(stem) and f.endswith(".json")))):
                (cx, cy), (bx, by, bw, bh) = h["click"], h["box"]
                # As the bench: the topmost window at the point, then its smallest label.
                own = next((i for i, w in enumerate(ds["windows"]) if w["rect"][0] <= cx + mx < w["rect"][2] and w["rect"][1] <= cy + my < w["rect"][3]), None)
                if own not in rects:
                    continue
                on = [(x["bbox"][2] * x["bbox"][3], i) for i, x in enumerate(here) if x["window"] == own and x["bbox"][0] <= cx < x["bbox"][0] + x["bbox"][2] and x["bbox"][1] <= cy < x["bbox"][1] + x["bbox"][3]]
                if not on:
                    k, c = "nothing", RED
                elif not here[min(on)[1]]["sure"]:
                    k, c = "unclear", GREY
                elif min(on)[1] in taken:
                    k, c = "second", YELLOW
                else:
                    k, c = "right", GREEN
                    taken.add(min(on)[1])
                n[k] += 1
                d.rectangle([bx - x0, by - y0, bx + bw - x0, by + bh - y0], outline=c, width=3)
                d.ellipse([cx - x0 - 4, cy - y0 - 4, cx - x0 + 4, cy - y0 + 4], fill=c)
            key = next(v for (r, i), v in WINDOWS.items() if f"-{r}-" in run and i == im["id"])
            pic.save(f"{out}/{key}-{name}.png")
            print(key, name, n)
