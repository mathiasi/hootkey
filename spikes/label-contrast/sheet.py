#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""A picture of each look over the spots where today's label fares worst.

    python3 sheet.py OUT.png LOOKS FONTS BACKGROUND...

LOOKS is a comma list of contrast.py's looks. FONTS maps each look to a font
file, as look=path,... BACKGROUND is CLASS:SCALE:PATH as for contrast.py.
For each background, the 360 × 96 logical px window where today's labels
have the lowest figure is cut out, and each look's labels are drawn over a
copy of it, side by side. Labels are drawn 4 times larger and scaled down,
so their edges are smoothed about as a compositor would.
"""

import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

import contrast as C

SS = 4  # supersampling
WIN = (360, 96)  # logical px


def worst_window(rgb, s):
    look = C.LOOKS['today']
    dx, dy, alpha = C.ring(look, s)
    H, W, _ = rgb.shape
    stride = int(12 * s)
    margin = int(np.ceil(max(-dx.min(), -dy.min())))
    ox = np.arange(margin, W - int(dx.max()) - 1, stride)
    oy = np.arange(margin, H - int(dy.max()) - 1, stride)
    gx, gy = np.meshgrid(ox, oy)
    lf, le = C.luminance(C.hex_rgb(C.FILL)), C.luminance(C.hex_rgb(look['edge']))
    fig = np.zeros(gx.shape)
    for i in range(gx.shape[0]):
        px = rgb[gy[i][:, None] + dy[None, :], gx[i][:, None] + dx[None, :]]
        lum = C.luminance(px)
        sep = np.maximum(C.contrast(lum, lf), C.contrast(lum, le))
        fig[i] = np.percentile(sep, 10, axis=1)
    ww, wh = int(WIN[0] * s), int(WIN[1] * s)
    cw, ch = max(ww // stride, 1), max(wh // stride, 1)
    best, at = None, (0, 0)
    for i in range(0, fig.shape[0] - ch):
        for j in range(0, fig.shape[1] - cw):
            m = fig[i:i + ch, j:j + cw].mean()
            if best is None or m < best:
                best, at = m, (int(gx[i, j]) - margin, int(gy[i, j]) - margin)
    x, y = at
    return x, y, ww, wh


def draw_labels(crop, look_name, s, font_path):
    look = C.LOOKS[look_name]
    w_img, h_img = crop.size
    big = crop.resize((w_img * SS, h_img * SS), Image.NEAREST).convert('RGBA')
    k = s * SS
    size = (13.0 if look_name != 'soft' else 12.5) * k
    font = ImageFont.truetype(font_path, int(round(size)))
    try:
        font.set_variation_by_name('Bold')
    except Exception:
        pass
    texts = ['JK', 'AS', 'DF', 'GH', 'LA', 'SJ', 'FK', 'HD']
    bw, bh = look['box']
    pad_x = (6.0 if look_name == 'soft' else 4.0) * k
    radius = look['radius'] * k
    border = (1.5 if look_name == 'soft' else 1.0) * k
    keyline = 1.0 * k if look_name.startswith('keyline') else 0
    shadow_layer = Image.new('L', big.size, 0)
    sd = ImageDraw.Draw(shadow_layer)
    boxes = []
    for n, t in enumerate(texts):
        tw = font.getlength(t)
        w = tw + 2 * pad_x
        h = bh * k
        x = (12 + (n % 4) * 86) * k
        y = (14 + (n // 4) * 44) * k
        boxes.append((x, y, w, h, t))
        if look['shadow']:
            o = border / 2 + keyline
            sd.rounded_rectangle([x - o, y - o + 1 * k, x + w + o, y + h + o + 1 * k],
                                 radius=radius + o, fill=255)
    if look['shadow']:
        a, _, blur = look['shadow']
        blurred = shadow_layer.filter(ImageFilter.GaussianBlur(blur / 2 * k))
        black = Image.new('RGBA', big.size, (0, 0, 0, 0))
        black.putalpha(blurred.point(lambda v: int(v * a)))
        big = Image.alpha_composite(big, black)
    d = ImageDraw.Draw(big)
    edge_rgb = tuple(int(v) for v in C.hex_rgb(look['edge']))
    for x, y, w, h, t in boxes:
        if keyline:
            o = border / 2 + keyline
            d.rounded_rectangle([x - o, y - o, x + w + o, y + h + o], radius=radius + o,
                                fill=(26, 26, 26, 255))
        o = border / 2
        d.rounded_rectangle([x - o, y - o, x + w + o, y + h + o], radius=radius + o,
                            fill=edge_rgb + (255,))
        d.rounded_rectangle([x + o, y + o, x + w - o, y + h - o], radius=max(radius - o, 0),
                            fill=(255, 217, 26, 255))
        asc, desc = font.getmetrics()
        d.text((x + pad_x, y + (h - (asc + desc)) / 2), t, font=font, fill=(26, 26, 26, 255))
    return big.resize((w_img, h_img), Image.LANCZOS).convert('RGB')


def main():
    out, looks, fonts = sys.argv[1], sys.argv[2].split(','), dict(
        kv.split('=', 1) for kv in sys.argv[3].split(','))
    rows = []
    for spec in sys.argv[4:]:
        cls, scale, src = spec.split(':', 2)
        s = float(scale)
        rgb = np.asarray(Image.open(src).convert('RGB'), dtype=np.float64)
        x, y, w, h = worst_window(rgb, s)
        crop = Image.fromarray(rgb[y:y + h, x:x + w].astype(np.uint8))
        rows.append((cls, [draw_labels(crop, look, s, fonts[look]) for look in looks]))
        print(spec, (x, y), file=sys.stderr)
    cw = max(im.size[0] for _, ims in rows for im in ims)
    ch = [max(im.size[1] for im in ims) for _, ims in rows]
    gap = 8
    sheet = Image.new('RGB', (len(looks) * (cw + gap) + gap, sum(ch) + gap * (len(rows) + 1) + 28),
                      (240, 238, 232))
    d = ImageDraw.Draw(sheet)
    head = ImageFont.truetype('/System/Library/Fonts/Supplemental/Arial.ttf', 16)
    for i, look in enumerate(looks):
        d.text((gap + i * (cw + gap), 6), look, font=head, fill=(40, 40, 40))
    y = 28 + gap
    for (cls, ims), h in zip(rows, ch):
        for i, im in enumerate(ims):
            sheet.paste(im, (gap + i * (cw + gap), y))
        y += h + gap
    sheet.save(out)


if __name__ == '__main__':
    main()
