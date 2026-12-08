#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-3.0-or-later
"""Draws Hootkey's brand files from one set of shapes (D-055): the masters
and app icons in assets/brand/, and the images the app embeds in
crates/hootkey/icons/. Run it on the Mac after changing a shape:

    scripts/brand-icons.py

The curves are drawn by Google Chrome, headless; HOOTKEY_CHROME names
another build. The .icns needs macOS's iconutil. Everything else is the
standard library. The lockup's PNGs need the network once, for Nunito from
Google Fonts.

The 16 px tray icons are not rendered from the curves: Windows draws tray
icons at 16 px with no smoothing at 100% scaling, so they are drawn pixel by
pixel below.
"""

import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BRAND = os.path.join(ROOT, 'assets', 'brand')
ICONS = os.path.join(ROOT, 'crates', 'hootkey', 'icons')
CHROME = os.environ.get('HOOTKEY_CHROME', '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome')

INK, YELLOW, NIGHT = '#1A1A1A', '#FFD91A', '#1B1A18'

# ---------------------------------------------------------------- the owl
# On a 48-unit grid: 3 units are 1 px at 16 px. The line is 4.5 units.


def dots(cx1, cx2, cy, r):
    one = lambda cx: f'M{cx - r:g} {cy:g}a{r:g} {r:g} 0 1 0 {2 * r:g} 0a{r:g} {r:g} 0 1 0 {-2 * r:g} 0'
    return one(cx1) + one(cx2)


BODY = 'M10.5 5Q16 12 24 13Q32 12 37.5 5Q42 11 42.5 21C43.5 34 35.5 41 24 41C12.5 41 4.5 34 5.5 21Q6 11 10.5 5Z'
FEET = 'M19.5 41V44.5M28.5 41V44.5'
EYES = dots(17, 31, 23.5, 5)
BEAK = 'M21.5 29.5H26.5L24 33.5Z'
SHUT = 'M12.5 22.5Q17 28.5 21.5 22.5M26.5 22.5Q31 28.5 35.5 22.5'
LINE = 4.5
STATES = ('on', 'hints', 'off', 'attention')
BADGE_MASK = ('<mask id="hk-badge" maskUnits="userSpaceOnUse" x="0" y="0" width="48" height="48">'
              '<rect width="48" height="48" fill="#fff"/><circle cx="40" cy="40" r="11" fill="#000"/></mask>')


def owl(state, ink):
    """The owl in one of its four states, as SVG on the 48-unit grid."""
    line = (f'fill="none" stroke="{ink}" stroke-width="{LINE}" '
            'stroke-linecap="round" stroke-linejoin="round"')
    if state == 'hints':
        return (f'<path d="{BODY}{FEET}" {line}/>'
                f'<path d="{BODY}{EYES}{BEAK}" fill="{ink}" fill-rule="evenodd"/>')
    if state == 'off':
        return (f'<g opacity="0.5"><path d="{BODY}{SHUT}{FEET}" {line}/>'
                f'<path d="{BEAK}" fill="{ink}"/></g>')
    on = f'<path d="{BODY}{FEET}" {line}/><path d="{EYES}{BEAK}" fill="{ink}"/>'
    if state == 'attention':
        return (f'<defs>{BADGE_MASK}</defs><g mask="url(#hk-badge)">{on}</g>'
                f'<circle cx="40" cy="40" r="6.5" fill="{ink}"/>')
    return on


def svg(inner, view, size=None, title='Hootkey'):
    w, h = size or view[2:]
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{" ".join(f"{v:g}" for v in view)}" '
            f'width="{w:g}" height="{h:g}"><title>{title}</title>{inner}</svg>\n')


# ---------------------------------------------------------------- 16 px, by hand
# Drawn on the pixel grid for Windows at 100%: a 1 px line, 3 x 3 eyes, a
# 2 px beak, 4 px closed eyes, and a dot 1 px clear of the owl.
PIXELS = """
................
...#........#...
...##......##...
..#..##..##..#..
..#....##....#..
.#............#.
.#..###..###..#.
.#..###..###..#.
.#..###..###..#.
.#............#.
.#.....##.....#.
.#............#.
..#..........#..
...##########...
.....#....#.....
................
"""
PX_EYES = {(r, c) for r in (6, 7, 8) for c in (4, 5, 6, 9, 10, 11)}
PX_BEAK = {(10, 7), (10, 8)}
PX_SHUT = {(7, 3), (7, 6), (8, 4), (8, 5), (7, 9), (7, 12), (8, 10), (8, 11)}


def pixel_owl(state):
    """{(row, col): alpha} for the 16 px owl."""
    on = {(r, c) for r, row in enumerate(PIXELS.strip('\n').split('\n')) for c, ch in enumerate(row) if ch == '#'}
    outline = on - PX_EYES - PX_BEAK
    if state == 'hints':
        # Everything the outline closes in, less the eyes and the beak.
        outside, todo = set(), [(r, c) for r in range(16) for c in (0, 15)] + [(r, c) for c in range(16) for r in (0, 15)]
        while todo:
            p = todo.pop()
            if p in outside or p in outline or not (0 <= p[0] < 16 and 0 <= p[1] < 16):
                continue
            outside.add(p)
            todo += [(p[0] + 1, p[1]), (p[0] - 1, p[1]), (p[0], p[1] + 1), (p[0], p[1] - 1)]
        drawn = {(r, c) for r in range(16) for c in range(16)} - outside - PX_EYES - PX_BEAK
    elif state == 'off':
        return {p: 128 for p in outline | PX_SHUT | PX_BEAK}
    elif state == 'attention':
        near = lambda r, c, d: (c - 13) ** 2 + (r - 13) ** 2 <= d * d
        dot = {(r, c) for r in range(16) for c in range(16) if near(r, c, 2.6)}
        drawn = {p for p in on if not near(*p, 3.9)} | dot
    else:
        drawn = on
    return {p: 255 for p in drawn}


def pixel_path(state):
    """The 16 px owl as one filled path, a run of pixels per subpath."""
    px, d = pixel_owl(state), []
    for r in range(16):
        c = 0
        while c < 16:
            if (r, c) in px:
                s = c
                while c < 16 and (r, c) in px:
                    c += 1
                d.append(f'M{s} {r}h{c - s}v1h{s - c}z')
            else:
                c += 1
    return ''.join(d)


# ---------------------------------------------------------------- PNG and ICO, by hand


def png_bytes(w, h, rows, mode):
    """rows: bytes per row. mode: 'LA' (grey and alpha) or 'RGBA'."""
    colour = {'LA': 4, 'RGBA': 6}[mode]
    raw = b''.join(b'\0' + bytes(r) for r in rows)
    chunk = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, colour, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw, 9)) + chunk(b'IEND', b''))


def read_png(path):
    """An 8-bit RGB or RGBA PNG, not interlaced, as (w, h, rows of RGBA)."""
    data = open(path, 'rb').read()
    pos, idat, w = 8, b'', 0
    while pos < len(data):
        n, t = struct.unpack('>I4s', data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + n]
        if t == b'IHDR':
            w, h, depth, colour, _, _, interlace = struct.unpack('>IIBBBBB', body)
            assert depth == 8 and colour in (2, 6) and not interlace, (depth, colour, interlace)
            bpp = 3 if colour == 2 else 4
        elif t == b'IDAT':
            idat += body
        pos += 12 + n
    raw, stride, prev, rows = zlib.decompress(idat), w * bpp, bytearray(w * bpp), []
    for y in range(h):
        f, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b, c = prev[i], prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        prev = line
        rows.append(line if bpp == 4 else bytearray(v for i in range(w) for v in (*line[i * 3:i * 3 + 3], 255)))
    return w, h, rows


def ico_bytes(pngs):
    """An .ico of PNG entries, smallest first: [(side, png bytes)]."""
    head = struct.pack('<HHH', 0, 1, len(pngs))
    offset, entries, body = 6 + 16 * len(pngs), b'', b''
    for side, data in pngs:
        s = 0 if side >= 256 else side
        entries += struct.pack('<BBBBHHII', s, s, 0, 0, 1, 32, len(data), offset + len(body))
        body += data
    return head + entries + body


# ---------------------------------------------------------------- rendering


def render(cells, background, fonts=False):
    """Draws each (markup, w, h) at integer pixels on a plain page and
    returns their pixels, as rows of RGBA."""
    x = y = line_h = 0
    placed = []
    for markup, w, h in cells:
        if x + w > 1600:
            x, y, line_h = 0, y + line_h + 8, 0
        placed.append((markup, x, y, w, h))
        x, line_h = x + w + 8, max(line_h, h)
    page_w, page_h = 1600, y + line_h + 8
    link = ('<link href="https://fonts.googleapis.com/css2?family=Nunito:wght@800&display=block" rel="stylesheet">'
            if fonts else '')
    html = (f'<!doctype html><html><head><meta charset="utf-8">{link}<style>body{{margin:0;background:{background}}}'
            'div{position:absolute;line-height:0}svg{display:block}</style></head><body>'
            + ''.join(f'<div style="left:{x}px;top:{y}px;width:{w}px;height:{h}px">{m}</div>' for m, x, y, w, h in placed)
            + '</body></html>')
    with tempfile.TemporaryDirectory() as tmp:
        page, shot = os.path.join(tmp, 'page.html'), os.path.join(tmp, 'shot.png')
        open(page, 'w').write(html)
        subprocess.run([CHROME, '--headless=new', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=1',
                        f'--window-size={page_w},{page_h}', '--virtual-time-budget=5000', f'--screenshot={shot}',
                        'file://' + page], check=True, capture_output=True)
        _, _, rows = read_png(shot)
    return [[r[4 * x:4 * (x + w)] for r in rows[y:y + h]] for _, x, y, w, h in placed]


def ink_alpha(cells):
    """Black drawings: the coverage of each pixel, from one render on white."""
    return [[bytes(v for i in range(0, len(r), 4) for v in (0, 255 - r[i])) for r in img] for img in render(cells, '#fff')]


def matte(cells, fonts=False):
    """Coloured drawings with clear edges: one render on white and one on
    black give each pixel's alpha and colour."""
    out = []
    for white, black in zip(render(cells, '#fff', fonts), render(cells, '#000', fonts)):
        img = []
        for wr, br in zip(white, black):
            row = bytearray()
            for i in range(0, len(wr), 4):
                a = 255 - max(wr[i + k] - br[i + k] for k in range(3))
                row += bytes(min(255, round(br[i + k] * 255 / a)) if a else 0 for k in range(3)) + bytes([a])
            img.append(bytes(row))
        out.append(img)
    return out


def write(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'w' if isinstance(data, str) else 'wb') as fh:
        fh.write(data)
    print(os.path.relpath(path, ROOT))


# ---------------------------------------------------------------- the files


def app_icon(side, fg, bg, inset=0, radius=0.225):
    """The app icon: the filled owl on a rounded square. `inset` leaves the
    margin macOS's icon grid asks for."""
    sq, owl_side = side - 2 * inset, (side - 2 * inset) * 0.66
    at, scale = inset + (sq - owl_side) / 2, owl_side / 48
    return (f'<rect x="{inset:g}" y="{inset:g}" width="{sq:g}" height="{sq:g}" rx="{sq * radius:g}" fill="{bg}"/>'
            f'<g transform="translate({at:g} {at:g}) scale({scale:g})">{owl("hints", fg)}</g>')


def layer(side, inner_fn):
    owl_side = side * 0.66
    at = (side - owl_side) / 2
    return f'<g transform="translate({at:g} {at:g}) scale({owl_side / 48:g})">{inner_fn}</g>'


def lockup(fg, text_w):
    """The owl and the wordmark, Nunito ExtraBold at 100 units. The owl's
    box is 1.12 em tall and sits 0.2 em below the baseline."""
    s = 112 / 45
    owl_g = f'<g transform="translate({-2 * s:g} {4 - 2.5 * s:g}) scale({s:g})">{owl("on", fg)}</g>'
    text_x, base = 44 * s + 12, 96
    w = text_x + text_w + 4
    text = (f'<text x="{text_x:g}" y="{base}" textLength="{text_w:g}" lengthAdjust="spacingAndGlyphs" '
            f'font-family="Nunito, sans-serif" font-weight="800" font-size="100" fill="{fg}">Hootkey</text>')
    return owl_g + text, (0, 0, round(w, 1), 128)


def measure_wordmark():
    html = ('<!doctype html><html><head><link href="https://fonts.googleapis.com/css2?family=Nunito:wght@800&display=block" rel="stylesheet"></head>'
            '<body><svg width="800" height="200"><text id="t" x="0" y="100" font-family="Nunito" font-weight="800" font-size="100">Hootkey</text></svg>'
            '<pre id="out"></pre><script>document.fonts.ready.then(() => { document.getElementById("out").textContent = '
            '"W=" + document.getElementById("t").getComputedTextLength() + " F=" + document.fonts.check("800 100px Nunito"); });</script></body></html>')
    with tempfile.TemporaryDirectory() as tmp:
        page = os.path.join(tmp, 'm.html')
        open(page, 'w').write(html)
        dom = subprocess.run([CHROME, '--headless=new', '--disable-gpu', '--virtual-time-budget=8000', '--dump-dom', 'file://' + page],
                             check=True, capture_output=True, text=True).stdout
    m = re.search(r'W=([\d.]+) F=(\w+)', dom)
    if not m or m.group(2) != 'true':
        sys.exit('Nunito did not load, so the wordmark could not be measured')
    return round(float(m.group(1)), 1)


def main():
    if not os.path.exists(CHROME):
        sys.exit(f'no Chrome at {CHROME}; set HOOTKEY_CHROME')
    v48 = (0, 0, 48, 48)

    # Masters.
    write(os.path.join(BRAND, 'mark.svg'), svg(owl('on', INK), v48))
    write(os.path.join(BRAND, 'mark-filled.svg'), svg(owl('hints', INK), v48))
    for s in STATES:
        write(os.path.join(BRAND, 'states', f'{s}.svg'), svg(owl(s, '#000'), v48, title=f'Hootkey, {s}'))
    text_w = measure_wordmark()
    for name, fg in (('lockup', INK), ('lockup-on-dark', YELLOW)):
        inner, view = lockup(fg, text_w)
        write(os.path.join(BRAND, f'{name}.svg'), svg(inner, view))
    lock_cells = []
    for fg in (INK, YELLOW):
        inner, view = lockup(fg, text_w)
        lock_cells.append((svg(inner, view, (view[2] * 2, 256)), round(view[2] * 2), 256))
    for name, img in zip(('lockup', 'lockup-on-dark'), matte(lock_cells, fonts=True)):
        write(os.path.join(BRAND, f'{name}.png'), png_bytes(len(img[0]) // 4, len(img), img, 'RGBA'))

    # App icon: layers for Icon Composer, and a flat one for everything else.
    k = (0, 0, 1024, 1024)
    write(os.path.join(BRAND, 'app-icon', 'background.svg'), svg(f'<rect width="1024" height="1024" fill="{YELLOW}"/>', k))
    write(os.path.join(BRAND, 'app-icon', 'foreground.svg'), svg(layer(1024, owl('hints', INK)), k))
    write(os.path.join(BRAND, 'app-icon', 'background-dark.svg'), svg(f'<rect width="1024" height="1024" fill="{NIGHT}"/>', k))
    write(os.path.join(BRAND, 'app-icon', 'foreground-dark.svg'), svg(layer(1024, owl('hints', YELLOW)), k))
    flat = svg(app_icon(1024, INK, YELLOW), k)
    write(os.path.join(BRAND, 'app-icon', 'app-icon.svg'), flat)
    write(os.path.join(BRAND, 'linux', 'hootkey.svg'), flat)
    write(os.path.join(BRAND, 'linux', 'hootkey-symbolic.svg'),
          svg(f'<path d="{pixel_path("on")}" fill="#2e3436"/>', (0, 0, 16, 16), title='Hootkey'))

    # Flat app icon at each size: Windows' .ico, and the macOS .icns with
    # the icon grid's margin (824 of 1024).
    ico_sides = (16, 20, 24, 32, 40, 48, 64, 256)
    mac_sides = (16, 32, 64, 128, 256, 512, 1024)
    cells = [(svg(app_icon(1024, INK, YELLOW), k, (s, s)), s, s) for s in ico_sides + (1024,)]
    cells += [(svg(app_icon(1024, INK, YELLOW, inset=100), k, (s, s)), s, s) for s in mac_sides]
    imgs = matte(cells)
    pngs = [png_bytes(len(i[0]) // 4, len(i), i, 'RGBA') for i in imgs]
    write(os.path.join(ICONS, 'hootkey.ico'), ico_bytes(list(zip(ico_sides, pngs[:len(ico_sides)]))))
    write(os.path.join(BRAND, 'app-icon', 'app-icon-1024.png'), pngs[len(ico_sides)])
    mac = dict(zip(mac_sides, pngs[len(ico_sides) + 1:]))
    with tempfile.TemporaryDirectory() as tmp:
        iconset = os.path.join(tmp, 'Hootkey.iconset')
        os.makedirs(iconset)
        for pt in (16, 32, 128, 256, 512):
            open(os.path.join(iconset, f'icon_{pt}x{pt}.png'), 'wb').write(mac[pt])
            open(os.path.join(iconset, f'icon_{pt}x{pt}@2x.png'), 'wb').write(mac[pt * 2])
        icns = os.path.join(tmp, 'Hootkey.icns')
        subprocess.run(['iconutil', '-c', 'icns', '-o', icns, iconset], check=True)
        dest = os.path.join(BRAND, 'app-icon', 'Hootkey.icns')
        shutil.copyfile(icns, dest)
        print(os.path.relpath(dest, ROOT))

    # What the app embeds. The Mac's menu bar: a template, 44 x 44 (22 pt
    # at 2x) with the owl's 48 units in 36 px. Windows' tray: each size
    # Windows asks for from 100% to 300%; 16 px is drawn by hand.
    cells = [(f'<svg viewBox="-5.333 -5.333 58.667 58.667" width="44" height="44">{owl(s, "#000")}</svg>', 44, 44)
             for s in STATES]
    sides = (20, 24, 28, 32, 40, 48)
    tray_states = ('on', 'off', 'attention')
    cells += [(f'<svg viewBox="0 0 48 48" width="{n}" height="{n}">{owl(s, "#000")}</svg>', n, n)
              for s in tray_states for n in sides]
    imgs = ink_alpha(cells)
    for s, img in zip(STATES, imgs[:4]):
        write(os.path.join(ICONS, f'menubar-{s}.png'), png_bytes(44, 44, img, 'LA'))
    rest = iter(imgs[4:])
    for s in tray_states:
        px = pixel_owl(s)
        rows = [bytes(v for c in range(16) for v in (0, px.get((r, c), 0))) for r in range(16)]
        write(os.path.join(ICONS, f'tray-{s}-16.png'), png_bytes(16, 16, rows, 'LA'))
        for n in sides:
            write(os.path.join(ICONS, f'tray-{s}-{n}.png'), png_bytes(n, n, next(rest), 'LA'))


if __name__ == '__main__':
    main()
