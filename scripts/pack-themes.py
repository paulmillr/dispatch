#!/usr/bin/env python3
"""Pack Ghostty theme files into the one file the apps bundle (TermApple's `ThemePack` reads it).

usage: pack-themes.py OUTPUT FILE_OR_FOLDER...

Each theme is a `[name]` line, the name its file has, then the file's own text. Sorted by name, so the same sources make
the same bytes. The sources stay one file per theme: Ghostty's as it ships them, and Dispatch's own for use elsewhere.
"""
from pathlib import Path
import sys


def pack(sources):
    themes = {}
    for source in map(Path, sources):
        for file in sorted(source.iterdir()) if source.is_dir() else [source]:
            if file.name.startswith('.'):
                continue
            if file.name in themes:
                raise ValueError(f'two themes are named {file.name}')
            text = file.read_text(encoding='utf-8')
            if any(line.startswith('[') for line in text.splitlines()):
                raise ValueError(f'{file}: a line starts with "[", which starts a theme in the pack')
            themes[file.name] = text.rstrip('\n') + '\n'
    if not themes:
        raise ValueError('no themes to pack')
    return ''.join(f'[{name}]\n{themes[name]}' for name in sorted(themes))


if __name__ == '__main__':
    if len(sys.argv) < 3:
        sys.exit(__doc__.strip())
    output, text = Path(sys.argv[1]), pack(sys.argv[2:])
    if not output.is_file() or output.read_text(encoding='utf-8') != text:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(text, encoding='utf-8')
