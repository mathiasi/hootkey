# Which types GroundCUA gives its boxes, over the sample: counts, sizes, and
# whether the boxes fit their pictures. Prints no text from the screens.
import collections, glob, json, os
from PIL import Image

kinds, per, area, sizes = collections.Counter(), collections.defaultdict(collections.Counter), collections.defaultdict(list), collections.Counter()
outside = empty = 0
for f in sorted(glob.glob("/data/groundcua/data/*/*.json")):
    boxes = json.load(open(f, encoding="utf-8"))
    w, h = Image.open(f.replace("/groundcua/data/", "/groundcua/images/").replace(".json", ".png")).size
    sizes[w, h] += 1
    empty += not boxes
    for b in boxes:
        k = b["category"] or "(none)"
        x0, y0, x1, y1 = b["bbox"]
        kinds[k] += 1
        per[os.path.basename(os.path.dirname(f))][k] += 1
        area[k].append((x1 - x0) * (y1 - y0) / (w * h))
        outside += x0 < -2 or y0 < -2 or x1 > w + 2 or y1 > h + 2 or x1 <= x0 or y1 <= y0
print(sum(kinds.values()), "boxes,", sum(sizes.values()), "pictures,", empty, "without boxes,", outside, "boxes outside or empty")
print("sizes:", sizes.most_common(6))
for k, n in kinds.most_common(45):
    v = sorted(area[k])
    print(f"{n:6} {k:30} median {100 * v[len(v) // 2]:.3f}% of the picture")
print("boxes, of them without a type:", {a: (sum(c.values()), c["(none)"]) for a, c in sorted(per.items())})
