#!/usr/bin/env python3
"""The screen target's paint: rows filled to the last column with pseudo-random runs of text in each SGR rendition
and color form (8, bright, 256, 24-bit; foreground and background), narrow, wide and combining characters; then the
edges, where terminals' rules differ (a wide character meeting the last column, a backspace while a wrap is pending,
grapheme clusters); then "paint-end" and the arguments. The same terminal size paints the same screen; no two paints
compress into a small update."""

import os
import random
import sys

# Narrow letters (Latin, accented, Greek, Cyrillic, box drawing), a letter with a combining mark, wide ones (CJK, an
# emoji of East Asian width W): (text, cells).
GLYPHS = [*((chr(code), 1) for code in [*range(0x21, 0x7F), *range(0xC0, 0x100), *range(0x3B1, 0x3CA),
                                          *range(0x430, 0x450), *range(0x2500, 0x2550)]),
          *((letter + mark, 1) for letter in "aeiou" for mark in "\u0301\u0308"),
          *((chr(code), 2) for code in [*range(0x4E00, 0x4E40), *range(0x1F600, 0x1F620)])]
NARROW = [glyph for glyph in GLYPHS if glyph[1] == 1]  # for a row's last column
RENDITIONS = ["1", "2", "3", "4", "5", "7", "8", "9", "4:3", "53"]  # bold .. strike, curly underline, overline


def color(rng, base):
    """An SGR color for the foreground (base 30) or background (40): basic, bright, 256-color or 24-bit."""
    return rng.choice([lambda: str(base + rng.randrange(8)), lambda: str(base + 60 + rng.randrange(8)),
                       lambda: f"{base + 8};5;{rng.randrange(256)}",
                       lambda: f"{base + 8};2;{rng.randrange(256)};{rng.randrange(256)};{rng.randrange(256)}"])()


def edges(columns):
    """Rows where terminals' rules differ: a wide character starting at the last column, one ending there, a backspace
    while a wrap is pending, then clusters (ZWJ sequence, regional indicator pair, VS16, VS15, skin tone, combining)."""
    return ["a" * (columns - 1) + "\u4e2d\n", "b" * (columns - 2) + "\u4e2d\n", "c" * columns + "\bY\n",
            "\U0001f469\u200d\U0001f4bb \U0001f1fa\U0001f1f8 \u2764\ufe0f \u263a\ufe0e \U0001f44d\U0001f3fd e\u0301 end\n"]


def main():
    columns, lines = os.get_terminal_size()
    rng, out = random.Random(0), []
    for _ in range(lines - 2 - len(edges(columns))):
        filled = 0
        while filled < columns:
            codes = [*rng.sample(RENDITIONS, rng.randrange(3)), *(color(rng, base) for base in [30, 40] if rng.random() < 0.6)]
            out.append(f"\x1b[0;{';'.join(codes)}m")
            for _ in range(rng.randrange(1, 7)):
                text, cells = rng.choice(GLYPHS if columns - filled > 1 else NARROW)
                out.append(text)
                filled += cells
                if filled == columns:
                    break
        out.append("\x1b[0m\n")
    sys.stdout.write("".join(out + edges(columns)) + " ".join(["paint-end", *sys.argv[1:]]) + "\n")


if __name__ == "__main__":
    main()
