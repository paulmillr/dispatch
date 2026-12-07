#!/usr/bin/env python3
"""Writes cases.stream: the helper's screen cases with what Ghostty showed for them (helper/core/src/system/capture/
screen.fixtures/herdr.json, made by its herdr.py: each case played into a herdr pane, Ghostty's terminal, and read back).

Records (corpus.py's format): `case NAME`, `size COLUMNS ROWS 0 0` (first) and resizes, `out N` + bytes, then the screen
Ghostty showed: `text N` + a row's text (one byte per cell: ASCII as itself, any other character `?` per cell it covers;
trailing blanks dropped) per row, and `cursor COLUMN ROW`.
Usage: python3 cases.py HERDR_JSON   (writes next to this file)"""
import json, sys
from pathlib import Path

out = bytearray()
for case in json.loads(Path(sys.argv[1]).read_text())['cases']:
    out += f"case {case['name']}\nsize {case['size'][0]} {case['size'][1]} 0 0\n".encode()
    for step in case['steps']:
        if 'resize' in step:
            out += f"size {step['resize'][0]} {step['resize'][1]} 0 0\n".encode()
        else:
            data = step['bytes'].encode()
            out += f'out {len(data)}\n'.encode() + data + b'\n'
    for row in case['screen']:
        out += f'text {len(row.encode())}\n'.encode() + row.encode() + b'\n'
    out += f"cursor {case['cursor'][0]} {case['cursor'][1]}\n".encode()
(Path(__file__).resolve().parent / 'cases.stream').write_bytes(out)
