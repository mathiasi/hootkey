# The GroundCUA sample as a dataset that hootkey-bench reads: one window a
# picture, seen by no accessibility. A box typed as a control is a target. One
# typed as something else, or without a type, is an element but no target, so a
# detection there is neither found nor extra. ("known" only makes it an
# element: nothing is known in a blind window.)
import collections, glob, json, os, sys
from PIL import Image

CONTROLS = {"Button", "Menu", "Input Elements", "Navigation", "Sidebar"}
root, out = sys.argv[1], sys.argv[2]
os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
kinds = ["(none)", "Button", "Menu", "Input Elements", "Navigation", "Sidebar", "Others", "Information Display", "Visual Elements"]
images, anns, windows = [], [], []
for i, f in enumerate(sorted(glob.glob(root + "/data/*/*.json"))):
    app, name = os.path.basename(os.path.dirname(f)), os.path.basename(f)[:-5] + ".png"
    w, h = Image.open(f"{root}/images/{app}/{name}").size
    # Beside each other, so that no picture's window shows on another's.
    rect = [i * 10000, 0, i * 10000 + w, h]
    images.append(dict(id=i + 1, file_name=f"{os.path.relpath(root, os.path.dirname(out))}/images/{app}/{name}", width=w, height=h, monitor_rect=rect, dpi=96))
    windows.append(dict(z=i, exe=app, rect=rect, blind=True, visible_px=w * h))
    for b in json.load(open(f, encoding="utf-8")):
        x0, y0, x1, y1 = b["bbox"]
        x0, y0, x1, y1 = max(0, round(x0)), max(0, round(y0)), min(w, round(x1)), min(h, round(y1))
        if x1 <= x0 or y1 <= y0:
            continue
        k = b["category"] or "(none)"
        anns.append(dict(id=len(anns) + 1, image_id=i + 1, category_id=kinds.index(k) + 1, bbox=[x0, y0, x1 - x0, y1 - y0],
                         area=(x1 - x0) * (y1 - y0), window=i, control_type=0, clickable=k in CONTROLS, leaf=True, known=["a", "b", "c", "d-named"], shown=1.0))
json.dump(dict(info=dict(description="GroundCUA sample", label="groundcua"), images=images, annotations=anns, windows=windows,
               categories=[dict(id=i + 1, name=k, supercategory="") for i, k in enumerate(kinds)]), open(out, "w"))
print(len(images), "pictures,", len(anns), "boxes,", sum(a["clickable"] for a in anns), "typed as controls")
