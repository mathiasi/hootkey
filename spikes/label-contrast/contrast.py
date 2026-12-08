#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""How well hint labels stand apart from what is under them (D-056, D-057).

    python3 contrast.py OUT.json BACKGROUND...
    python3 contrast.py --table OUT.json

The second prints, for each class of background and look, how many labels
were placed and the share of them lost and weak.

A BACKGROUND is CLASS:SCALE:PATH, or CLASS:SCALE:#RRGGBB for a flat field.
Labels are placed on a grid over each image, in its pixels, at that scale
(1, 1.5 or 2 physical pixels to a logical one). For each label and look,
every pixel just outside the label (within 3 logical px of its outline) is
compared with it: the contrast (WCAG 2) of that pixel with the label's fill,
and with its outermost edge, whichever is higher. That is how far the label's
shape stands out there. A label's figure is the 10th percentile of these
round its outline. Under 3:1, WCAG's floor for the edge of a control, the
label is lost along a tenth of its outline or more; under 4.5:1 it is weak.

A shadow darkens the pixels round the label first, as the compositor would:
black at the Gaussian's alpha there, over them.

It needs Pillow and NumPy.
"""

import json
import math
import sys

import numpy as np
from PIL import Image


def hex_rgb(h):
    h = h.lstrip('#')
    return np.array([int(h[i:i + 2], 16) for i in (0, 2, 4)], dtype=np.float64)


def luminance(rgb):
    """WCAG 2's relative luminance of sRGB values in 0-255, any shape (..., 3)."""
    c = rgb / 255.0
    lin = np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)
    return lin @ np.array([0.2126, 0.7152, 0.0722])


def contrast(la, lb):
    hi, lo = np.maximum(la, lb), np.minimum(la, lb)
    return (hi + 0.05) / (lo + 0.05)


FILL, AMBER, INK = '#FFD91A', '#8C6B00', '#1A1A1A'

# Sizes in logical px. `box` is the label's box, as the app lays it out;
# `out` is how far its outermost edge reaches past the box (Windows strokes
# the border on the box's edge, half of it outside).
LOOKS = {
    # Segoe UI Bold 13 px: about 17 px for two capitals, a line of 17.3 px.
    'today': dict(box=(25.0, 19.3), radius=3.0, out=0.5, edge=AMBER, shadow=None),
    'keyline': dict(box=(25.0, 19.3), radius=3.0, out=1.5, edge=INK, shadow=None),
    'keyline+shadow': dict(box=(25.0, 19.3), radius=3.0, out=1.5, edge=INK,
                           shadow=(0.4, 1.0, 3.0)),
    'today+shadow': dict(box=(25.0, 19.3), radius=3.0, out=0.5, edge=AMBER,
                         shadow=(0.4, 1.0, 3.0)),
    # Nunito ExtraBold 12.5 px: a line of 17.05 px; padding 6 / 1; a 1.5 px
    # ink border, half of it outside.
    'soft': dict(box=(29.0, 19.05), radius=8.0, out=0.75, edge=INK, shadow=None),
}
RING = 3.0  # logical px outside the outline that are looked at


def rounded_distance(x, y, w, h, r):
    """Signed distance from (x, y) to a rounded rectangle at (0, 0), w × h."""
    cx, cy = x - w / 2, y - h / 2
    qx, qy = np.abs(cx) - (w / 2 - r), np.abs(cy) - (h / 2 - r)
    outside = np.hypot(np.maximum(qx, 0), np.maximum(qy, 0))
    inside = np.minimum(np.maximum(qx, qy), 0)
    return outside + inside - r


def ring(look, s):
    """The pixel offsets round a label, from its box's top-left, and the
    shadow's alpha at each."""
    w, h = look['box'][0] * s, look['box'][1] * s
    out, r = look['out'] * s, (look['radius'] + look['out']) * s
    reach = out + RING * s
    lo, hi_x, hi_y = -math.ceil(reach), math.ceil(w + reach), math.ceil(h + reach)
    ys, xs = np.mgrid[lo:hi_y + 1, lo:hi_x + 1]
    # Pixel centres.
    px, py = xs + 0.5, ys + 0.5
    d = rounded_distance(px + out, py + out, w + 2 * out, h + 2 * out, r)
    keep = (d > 0.5) & (d <= RING * s)
    alpha = np.zeros(keep.sum())
    if look['shadow']:
        a, dy, blur = look['shadow']
        sigma = blur / 2 * s
        ds = rounded_distance(px + out, py + out - dy * s, w + 2 * out, h + 2 * out, r)[keep]
        phi = 0.5 * (1 + np.vectorize(math.erf)(ds / (sigma * math.sqrt(2))))
        alpha = a * (1 - phi)
    return xs[keep], ys[keep], alpha


def figures(img_lum_rgb, look, s, stride):
    """Each label's 10th percentile of contrast round its outline."""
    rgb = img_lum_rgb
    H, W, _ = rgb.shape
    dx, dy, alpha = ring(look, s)
    margin = int(math.ceil(max(-dx.min(), -dy.min())))
    w_ext, h_ext = int(dx.max()) + 1, int(dy.max()) + 1
    ox = np.arange(margin, W - w_ext, stride[0])
    oy = np.arange(margin, H - h_ext, stride[1])
    gx, gy = np.meshgrid(ox, oy)
    gx, gy = gx.ravel(), gy.ravel()
    l_fill, l_edge = luminance(hex_rgb(FILL)), luminance(hex_rgb(look['edge']))
    out = []
    for start in range(0, len(gx), 2000):
        bx, by = gx[start:start + 2000, None], gy[start:start + 2000, None]
        px = rgb[by + dy[None, :], bx + dx[None, :]]
        px = px * (1 - alpha[None, :, None])
        lum = luminance(px)
        sep = np.maximum(contrast(lum, l_fill), contrast(lum, l_edge))
        out.append(np.percentile(sep, 10, axis=1))
    return np.concatenate(out) if out else np.array([])


def table(path):
    rows = json.load(open(path))
    looks = list(dict.fromkeys(r['look'] for r in rows))
    classes = list(dict.fromkeys(r['cls'] for r in rows))
    print('Lost / weak, % of labels (n)')
    print('| | ' + ' | '.join(looks) + ' |')
    print('| --- |' + ' --- |' * len(looks))
    for cls in classes:
        cells = []
        for look in looks:
            rs = [r for r in rows if r['cls'] == cls and r['look'] == look]
            n = sum(r['n'] for r in rs)
            lost, weak = sum(r['lost'] for r in rs), sum(r['weak'] for r in rs)
            cells.append(f'{100 * lost / n:.1f} / {100 * weak / n:.1f} ({n:,})')
        print(f'| {cls} | ' + ' | '.join(cells) + ' |')
    flat = [r for r in rows if r['src'].startswith('#')]
    if flat:
        print()
        print('Flat fields, 10th percentile of the labels\' figures')
        print('| | ' + ' | '.join(looks) + ' |')
        print('| --- |' + ' --- |' * len(looks))
        for src in dict.fromkeys(r['src'] for r in flat):
            cells = [f"{r['p10']:.2f}" for look in looks for r in flat
                     if r['src'] == src and r['look'] == look]
            print(f'| `{src}` | ' + ' | '.join(cells) + ' |')


def main():
    if sys.argv[1] == '--table':
        table(sys.argv[2])
        return
    out_path, specs = sys.argv[1], sys.argv[2:]
    rows = []
    for spec in specs:
        cls, scale, src = spec.split(':', 2)
        s = float(scale)
        if src.startswith('#'):
            rgb = np.broadcast_to(hex_rgb(src), (200, 200, 3)).astype(np.float64)
            stride = (37, 29)
        else:
            rgb = np.asarray(Image.open(src).convert('RGB'), dtype=np.float64)
            stride = (int(41 * s), int(29 * s))
        for name, look in LOOKS.items():
            f = figures(rgb, look, s, stride)
            rows.append(dict(cls=cls, scale=s, src=src, look=name, n=int(f.size),
                             lost=int((f < 3).sum()), weak=int((f < 4.5).sum()),
                             p50=float(np.median(f)) if f.size else None,
                             p10=float(np.percentile(f, 10)) if f.size else None))
        print(spec, file=sys.stderr)
    json.dump(rows, open(out_path, 'w'), indent=1)


if __name__ == '__main__':
    main()
