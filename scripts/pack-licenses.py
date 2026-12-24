#!/usr/bin/env python3
"""Pack the license texts an app carries into the one page it bundles, Licenses.html.

usage: pack-licenses.py OUTPUT FILE_OR_FOLDER...

One section per text, named by its path in the folder given, sorted by name, so the same sources make the same bytes. An
.html source (Rust's own notices) keeps its markup. The sources stay one file each: THIRD_PARTY_NOTICES.md names them.
"""
from html import escape
from pathlib import Path
import re
import sys

STYLE = 'body{font:13px -apple-system,sans-serif;max-width:60em;margin:2em auto;padding:0 1em}pre{white-space:pre-wrap}'


def section(file):
    text = file.read_text(encoding='utf-8').strip('\n')
    if file.suffix != '.html':
        return f'<pre>{escape(text, quote=False)}</pre>'
    body = re.search(r'<body>(.*)</body>', text, re.DOTALL)
    if not body:
        raise ValueError(f'{file}: no <body>')
    return body.group(1).strip()


def pack(sources):
    sections = {}
    for source in map(Path, sources):
        for file in source.rglob('*') if source.is_dir() else [source]:
            if not file.is_file() or file.name.startswith('.'):
                continue
            name = str(file.relative_to(source if source.is_dir() else source.parent).with_suffix(''))
            if name in sections:
                raise ValueError(f'two licenses are named {name}')
            sections[name] = section(file)
    if not sections:
        raise ValueError('no licenses to pack')
    names = sorted(sections, key=lambda name: (name.lower(), name))
    contents = ''.join(f'<li><a href="#text-{i}">{escape(name)}</a></li>\n' for i, name in enumerate(names))
    texts = ''.join(f'<h1 id="text-{i}">{escape(name)}</h1>\n{sections[name]}\n' for i, name in enumerate(names))
    return ('<!DOCTYPE html>\n<html><head><meta charset="UTF-8"><title>Licenses</title>'
            f'<style>{STYLE}</style></head><body>\n<ul>\n{contents}</ul>\n{texts}</body></html>\n')


if __name__ == '__main__':
    if len(sys.argv) < 3:
        sys.exit(__doc__.strip())
    output, text = Path(sys.argv[1]), pack(sys.argv[2:])
    if not output.is_file() or output.read_text(encoding='utf-8') != text:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(text, encoding='utf-8')
