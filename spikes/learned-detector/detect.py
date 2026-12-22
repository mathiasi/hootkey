# Runs UI-DETR-1 or AetherUI v4-S over pictures, the whole at once or in four
# parts, and writes the boxes for `hootkey-bench run --boxes`.
#
#   python detect.py ui-detr-1|aether whole|four OUT.json DATASET_DIR... [--cpu] [--limit N]
import argparse, json, os, sys, time
import numpy as np
from PIL import Image

LEAST = 0.02      # Everything above it is written; the bench sets the threshold.
OVERLAP = 0.10    # Of the picture's side, across each cut of `four`.
SAME = 0.55       # AetherUI's own NMS overlap, used for both.


class UiDetr:
    """As on its model card: RF-DETR Medium at 1600 x 1600, squashed."""

    def __init__(self, cpu, antialias=False):
        import torch
        from rfdetr import RFDETRMedium
        self.torch, self.antialias = torch, antialias
        # trust_checkpoint stays off: the file is only read in safe mode.
        # Nor is num_classes given: with 1, the head is grown to two copies of
        # its one class, and each box takes two of the 300 places.
        self.m = RFDETRMedium(pretrain_weights="/data/models/ui-detr-1.pth", resolution=1600, device="cpu" if cpu else "cuda")
        head = next(m for n, m in self.m.model.model.named_modules() if n == "class_embed")
        if head.out_features != 1:
            sys.exit(f"the class head has {head.out_features} classes, not 1")

    def __call__(self, rgb):
        d = self.m.predict(rgb.copy(), threshold=LEAST, include_source_image=False, antialias=self.antialias)
        return np.concatenate([d.xyxy, d.confidence[:, None]], 1) if len(d) else np.zeros((0, 5))


class Aether:
    """As its package does (minpeter/aether 5fbbe97): letterboxed to 768 with
    grey 114, dark screens lifted by a gamma between 0.6 and 1."""

    def __init__(self, cpu):
        import onnxruntime as ort
        o = ort.SessionOptions()
        o.intra_op_num_threads = 4
        self.s = ort.InferenceSession("/data/models/aether-v4-s.onnx", o, providers=["CPUExecutionProvider"])

    def __call__(self, rgb):
        h, w = rgb.shape[:2]
        luma = float((rgb[::8, ::8].astype(np.float64) @ [0.299, 0.587, 0.114]).mean())
        gamma = 0.6 + 0.4 * min(max((luma - 70) / 30, 0), 1)
        if gamma < 0.999:
            rgb = np.rint((np.arange(256) / 255) ** gamma * 255).astype(np.uint8)[rgb]
        k = 768 / max(w, h)
        nw, nh = max(1, round(w * k)), max(1, round(h * k))
        px, py = (768 - nw) // 2, (768 - nh) // 2
        c = np.full((768, 768, 3), 114, np.uint8)
        c[py:py + nh, px:px + nw] = np.asarray(Image.fromarray(rgb).resize((nw, nh), Image.Resampling.BILINEAR))
        logits, boxes = self.s.run(["logits", "pred_boxes"], {"pixel_values": (c.transpose(2, 0, 1)[None] / 255).astype(np.float32)})
        p = 1 / (1 + np.exp(-logits[0, :, 0]))
        cx, cy, bw, bh = (boxes[0] * 768).T
        xy = np.stack([(cx - bw / 2 - px) / k, (cy - bh / 2 - py) / k, (cx + bw / 2 - px) / k, (cy + bh / 2 - py) / k], 1)
        return np.concatenate([xy, p[:, None]], 1)[p >= LEAST]


def nms(b):
    b = b[np.argsort(-b[:, 4], kind="stable")]
    keep = []
    while len(b):
        a, b = b[0], b[1:]
        keep.append(a)
        iw = np.minimum(a[2], b[:, 2]) - np.maximum(a[0], b[:, 0])
        ih = np.minimum(a[3], b[:, 3]) - np.maximum(a[1], b[:, 1])
        inter = np.clip(iw, 0, None) * np.clip(ih, 0, None)
        union = (a[2] - a[0]) * (a[3] - a[1]) + (b[:, 2] - b[:, 0]) * (b[:, 3] - b[:, 1]) - inter
        b = b[inter / np.maximum(union, 1e-6) <= SAME]
    return np.array(keep).reshape(-1, 5)


def four(net, rgb):
    """Four quarters that overlap. A box a cut goes through is dropped: the
    quarter beside it has it whole, if it is no wider than the overlap."""
    h, w = rgb.shape[:2]
    ox, oy = round(w * OVERLAP / 2), round(h * OVERLAP / 2)
    out = []
    for x0, x1 in ((0, w // 2 + ox), (w // 2 - ox, w)):
        for y0, y1 in ((0, h // 2 + oy), (h // 2 - oy, h)):
            b = net(np.ascontiguousarray(rgb[y0:y1, x0:x1])) + [x0, y0, x0, y0, 0]
            cut = np.zeros(len(b), bool)
            if x0: cut |= b[:, 0] < x0 + 2
            if x1 < w: cut |= b[:, 2] > x1 - 2
            if y0: cut |= b[:, 1] < y0 + 2
            if y1 < h: cut |= b[:, 3] > y1 - 2
            out.append(b[~cut])
    return np.concatenate(out)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("net", choices=["ui-detr-1", "aether"]); p.add_argument("how", choices=["whole", "four"])
    p.add_argument("out"); p.add_argument("dirs", nargs="+"); p.add_argument("--cpu", action="store_true"); p.add_argument("--limit", type=int)
    p.add_argument("--antialias", action="store_true", help="UI-DETR-1: smooth when shrinking, as older RF-DETR releases did")
    a = p.parse_args()
    os.makedirs(os.path.dirname(a.out) or ".", exist_ok=True)
    net = UiDetr(a.cpu, a.antialias) if a.net == "ui-detr-1" else Aether(a.cpu)
    images, times = {}, []
    for d in a.dirs:
        ds = json.load(open(os.path.join(d, "annotations.json"), encoding="utf-8"))
        for im in ds["images"][: a.limit]:
            rgb = np.asarray(Image.open(os.path.join(d, im["file_name"])).convert("RGB"))
            if not times:
                net(rgb)  # The first run also sets things up.
            t = time.perf_counter()
            b = nms(four(net, rgb) if a.how == "four" else net(rgb))
            times.append(time.perf_counter() - t)
            h, w = rgb.shape[:2]
            b[:, [0, 2]] = b[:, [0, 2]].clip(0, w); b[:, [1, 3]] = b[:, [1, 3]].clip(0, h)
            images[f"{os.path.basename(d.rstrip('/'))}/{im['file_name']}"] = [[round(float(v), 4) for v in (x0, y0, x1 - x0, y1 - y0, c)] for x0, y0, x1, y1, c in b if x1 > x0 and y1 > y0]
    json.dump({"name": f"{a.net}, {a.how}", "images": images}, open(a.out, "w"))
    print(f"{a.net} {a.how} {'cpu' if a.cpu or a.net == 'aether' else 'gpu'}: {len(times)} pictures, p50 {1000 * np.median(times):.0f} ms, max {1000 * max(times):.0f} ms, {np.mean([len(v) for v in images.values()]):.0f} boxes each")
