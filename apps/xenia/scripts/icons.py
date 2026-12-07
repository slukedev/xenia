#!/usr/bin/env python3
"""Draws the app's icons for every platform from the Apple icon's layers.

Reads apple/Resources/Xenia.icon (Icon Composer: a gradient, then three white glyph layers)
and writes apps/xenia/icons/. Run it again when the artwork changes:

    python3 -I apps/xenia/scripts/icons.py

Needs Pillow.
"""

import json
import re
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parents[3]
SOURCE = ROOT / "apple" / "Resources" / "Xenia.icon"
OUT = ROOT / "apps" / "xenia" / "icons"
SIZE = 1024
SCALE = 4  # supersampling, for smooth edges


def color(spec):
    # The Display P3 components read as sRGB: the converted colors clip to a harsher cyan than
    # the icon Apple renders, and these match docs/images/icon.png.
    values = [float(v) for v in spec.split(":", 1)[1].split(",")]
    return tuple(round(v * 255) for v in values[:3])


def polygon(svg_path):
    data = svg_path.read_text()
    d = re.search(r'\bd="([^"]+)"', data).group(1)
    return [(float(x), float(y)) for x, y in re.findall(r"[ML]\s*([-\d.]+),([-\d.]+)", d)]


def layers():
    spec = json.loads((SOURCE / "icon.json").read_text())
    stops = [color(c) for c in spec["fill"]["linear-gradient"]]
    glyphs = []
    # Icon Composer lists the top group first.
    for group in reversed(spec["groups"]):
        for layer in reversed(group["layers"]):
            glyphs.append((polygon(SOURCE / "Assets" / layer["image-name"]), layer.get("opacity", 1.0)))
    return stops, glyphs


def gradient(size, top, bottom):
    column = Image.new("RGB", (1, size))
    for y in range(size):
        t = y / max(size - 1, 1)
        column.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    return column.resize((size, size))


def glyph_mask(points, size, scale, offset):
    big = Image.new("L", (size * SCALE, size * SCALE), 0)
    pts = [((x * scale + offset[0]) * SCALE, (y * scale + offset[1]) * SCALE) for x, y in points]
    ImageDraw.Draw(big).polygon(pts, fill=255)
    return big.resize((size, size), Image.LANCZOS)


def artwork(size, stops, glyphs, scale=None, offset=(0, 0), background=True):
    scale = size / SIZE if scale is None else scale
    canvas = gradient(size, *stops).convert("RGBA") if background else Image.new("RGBA", (size, size), (0, 0, 0, 0))
    for points, opacity in glyphs:
        mask = glyph_mask(points, size, scale, offset).point(lambda v: round(v * opacity))
        white = Image.new("RGBA", (size, size), (255, 255, 255, 255))
        canvas = Image.composite(white, canvas, mask) if background else Image.alpha_composite(
            canvas, Image.merge("RGBA", (*white.split()[:3], mask))
        )
    return canvas


def rounded(size, box, radius):
    big = Image.new("L", (size * SCALE, size * SCALE), 0)
    x0, y0, x1, y1 = (v * SCALE for v in box)
    ImageDraw.Draw(big).rounded_rectangle((x0, y0, x1, y1), radius=radius * SCALE, fill=255)
    return big.resize((size, size), Image.LANCZOS)


def shaped(art, inset, radius, shadow):
    """The artwork on a rounded square inset on a transparent canvas, with a soft shadow."""
    size = art.size[0]
    box = (inset, inset, size - inset, size - inset)
    inner = art.resize((box[2] - box[0], box[3] - box[1]), Image.LANCZOS)
    placed = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    placed.paste(inner, box[:2])
    mask = rounded(size, box, radius)
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    if shadow:
        drop = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        drop.putalpha(ImageChops.offset(mask, 0, size // 64).point(lambda v: round(v * 0.3)))
        out = Image.alpha_composite(out, drop.filter(ImageFilter.GaussianBlur(size / 80)))
    placed.putalpha(ImageChops.multiply(mask, placed.getchannel("A")))
    return Image.alpha_composite(out, placed)


def bounds(glyphs):
    xs = [x for points, _ in glyphs for x, _ in points]
    ys = [y for points, _ in glyphs for _, y in points]
    return min(xs), min(ys), max(xs), max(ys)


def main():
    if not SOURCE.exists():
        sys.exit(f"missing {SOURCE}")
    OUT.mkdir(parents=True, exist_ok=True)
    stops, glyphs = layers()
    full = artwork(SIZE, stops, glyphs)
    # iOS masks the icon itself and wants no transparency; the web uses it as is.
    full.convert("RGB").save(OUT / "icon.png", optimize=True)
    # macOS: Apple's grid, a 824 pt square inset on the 1024 canvas, with its shadow.
    shaped(full, 100, 185, True).save(OUT / "icon-macos.png", optimize=True)
    # Windows 11 and GNOME: a rounded square that keeps a small margin, as their app icons do.
    shaped(full, 64, 180, True).save(OUT / "icon-desktop.png", optimize=True)

    # Android's adaptive icon: 432 px layers of 108 dp, the artwork within the 66 dp circle.
    layer = 432
    x0, y0, x1, y1 = bounds(glyphs)
    scale = (layer * 0.56) / max(x1 - x0, y1 - y0)
    offset = (layer / 2 - (x0 + x1) / 2 * scale, layer / 2 - (y0 + y1) / 2 * scale)
    artwork(layer, stops, glyphs, scale, offset, background=False).save(OUT / "android-foreground.png", optimize=True)
    gradient(layer, *stops).save(OUT / "android-background.png", optimize=True)
    mono = [(points, 1.0) for points, _ in glyphs[-1:]]
    artwork(layer, stops, mono, scale, offset, background=False).save(OUT / "android-monochrome.png", optimize=True)
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
