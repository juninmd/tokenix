#!/usr/bin/env python3
"""Draws the README header (.github/prints/hero.png) from the project logo.

The bird of logo.jpg is rebuilt out of blocks in the dashboard's colours, and the
wordmark is the one the dashboard draws. Needs Pillow and numpy:

  python3 scripts/readme-hero.py
"""
import random
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter, ImageFont

PRINTS = Path(__file__).resolve().parent.parent / ".github/prints"
SCALE = 2
W, H = 1280 * SCALE, 480 * SCALE
BACK, LIGHT, CYAN, GREY = (11, 13, 16), (230, 232, 236), (95, 208, 232), (128, 135, 146)
# From shadow to light; the bird is sorted into these by brightness and warmth.
COLD = [(18, 42, 74), (24, 84, 140), (38, 138, 196), CYAN, (196, 242, 252)]
WARM = [(92, 44, 22), (176, 84, 24), (240, 150, 44), (255, 208, 104)]
WORDMARK = [
    ("▀█▀ █▀█ █ █ █▀▀ █▄ █ ", "█ █ █"),
    (" █  █ █ █▀▄ █▀▀ █ ▀█ ", "█ ▄▀▄"),
    (" ▀  ▀▀▀ ▀ ▀ ▀▀▀ ▀  ▀ ", "▀ ▀ ▀"),
]
TAGLINE = "minimize LLM context, keep the signal"
FONT = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"


def bird_cells(step):
    """(column, row, colour) of every lit block, and the grid size."""
    crop = Image.open(PRINTS / "logo.jpg").convert("RGB").crop((92, 0, 932, 396))
    cols, rows = crop.width // step, crop.height // step
    rgb = np.asarray(crop.resize((cols, rows), Image.LANCZOS)).astype(float)
    cells = []
    for y in range(rows):
        for x in range(cols):
            r, g, b = rgb[y, x]
            light = max(r, g, b) / 255
            colour = max(r, g, b) - min(r, g, b)
            if light < 0.3 or colour < 44 or not in_bird(x / cols, y / rows):
                continue
            ramp = WARM if r > b else COLD
            level = min(int((light - 0.3) / 0.7 * len(ramp)), len(ramp) - 1)
            cells.append((x, y, ramp[level]))
    return cells, cols, rows


def in_bird(x, y):
    """Leaves out the sky, the pillars and the lightning around the wings."""
    side = abs(x - 0.505)
    if y > 0.79:
        return side < 0.03 + (y - 0.6) * 0.36
    if y > 0.56:
        return side < 0.45 - (y - 0.56) * 1.25
    head = ((x - 0.51) / 0.056) ** 2 + ((y - 0.45) / 0.145) ** 2 < 1
    sky = side < 0.15 and y < 0.24 + (0.15 - side) * 2.2
    return head or not sky


def without_specks(cells, smallest=14):
    """Drops the stars: groups of touching blocks too small to be part of the bird."""
    left, kept = {(x, y): colour for x, y, colour in cells}, []
    while left:
        start = next(iter(left))
        group, queue = [(*start, left.pop(start))], [start]
        while queue:
            x, y = queue.pop()
            for near in [(x + dx, y + dy) for dx in (-1, 0, 1) for dy in (-1, 0, 1)]:
                if near in left:
                    group.append((*near, left.pop(near)))
                    queue.append(near)
        if len(group) >= smallest:
            kept += group
    return kept


def main():
    rng = random.Random(5)
    img = Image.new("RGB", (W, H), BACK)
    glow = Image.new("RGB", (W, H), BACK)
    draw, lit = ImageDraw.Draw(img), ImageDraw.Draw(glow)

    cells, cols, rows = bird_cells(6)
    # The fire breaks up into embers instead of ending in a straight line.
    cells = [c for c in without_specks(cells) if rng.random() > (c[1] / rows - 0.8) * 5]
    size = 5 * SCALE
    left, top = W - cols * size - 28 * SCALE, (H - rows * size) // 2

    def block(d, x, y, colour, gap=SCALE):
        d.rectangle((x, y, x + size - gap - 1, y + size - gap - 1), fill=colour)

    # What gets dropped: grey blocks, denser near the bird, that never reach it.
    taken = {(x + dx, y + dy) for x, y, _ in cells for dx in (-1, 0, 1) for dy in (-1, 0, 1)}
    for _ in range(520):
        x, y = int(rng.triangular(-12, cols + 5, cols // 2)), int(rng.triangular(0, H // size, H // size))
        y -= top // size
        if (x, y) in taken:
            continue
        shade = rng.uniform(0.06, 0.26)
        tone = tuple(int(b + (g - b) * shade) for b, g in zip(BACK, GREY))
        block(draw, left + x * size, top + y * size, tone)
    for x, y, colour in cells:
        block(draw, left + x * size, top + y * size, colour)
        block(lit, left + x * size, top + y * size, colour, 0)
    img = Image.fromarray(np.maximum(
        np.asarray(img),
        (np.asarray(glow.filter(ImageFilter.GaussianBlur(14 * SCALE))) * 0.55 + np.array(BACK) * 0.45).astype("uint8"),
    ))
    draw = ImageDraw.Draw(img)

    unit = 8 * SCALE
    x0, y0 = 64 * SCALE, 168 * SCALE
    for row, (light, cyan) in enumerate(WORDMARK):
        for col, glyph in enumerate(light + cyan):
            colour = LIGHT if col < len(light) else CYAN
            x = x0 + col * unit * 2
            for half, marks in enumerate(("█▀", "█▄")):
                if glyph in marks:
                    y = y0 + (row * 2 + half) * unit * 2
                    draw.rectangle((x, y, x + unit * 2 - 1, y + unit * 2 - 1), fill=colour)
    font = ImageFont.truetype(FONT, 18 * SCALE)
    draw.text((x0, y0 + 6 * unit * 2 + 26 * SCALE), TAGLINE, font=font, fill=(152, 159, 170))
    img.save(PRINTS / "hero.png", optimize=True)


if __name__ == "__main__":
    main()
