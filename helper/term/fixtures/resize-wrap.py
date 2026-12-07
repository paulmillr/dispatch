#!/usr/bin/env python3
"""Write resize-wrap.stream from Ghostty b58ef1d's Terminal.zig tests.

The seven cases of "resize pending wrap live and saved cursors" are expanded
over primary/alternate screens and live/saved cursors. "saved cursor survives
repeated widening" supplies the final two cases. printString's LF becomes
CR LF, exactly as that helper executes it. Original resize.stream inputs follow
unchanged; their app-port expectations remain there as historical evidence.
Only libghostty-vt supplies expected
state/replies; this generator contains no expected terminal behavior.
"""
import argparse
from pathlib import Path

p = argparse.ArgumentParser(__doc__)
p.add_argument('--dry-run', action='store_true')
a = p.parse_args()
out = bytearray()


def record(data):
    data = data.encode()
    out.extend(f'out {len(data)}\n'.encode() + data + b'\n')


cases = [('wider', 'ABCD', 6), ('narrower', 'ABCD', 3),
         ('still at edge', 'ABCD', 2), ('height only', 'ABCD', 4),
         ('wrapped rows', 'ABCDEFGH', 6), ('wide character', 'AB界', 6),
         ('ordinary cursor', 'ABC', 6)]
for alternate in [False, True]:
    screen = 'alternate' if alternate else 'primary'
    for saved in [False, True]:
        cursor = 'saved' if saved else 'live'
        for name, text, cols in cases:
            out.extend(f'case {screen} {cursor} {name}\nsize 4 5 0 0\n'.encode())
            if alternate:
                record('\x1b[?1049h')
            record(text)
            if saved:
                record('\x1b7')
            out.extend(f'size {cols} 6 0 0\n'.encode())
            if saved:
                record('\x1b8')
            record('X')
    out.extend(f'case {screen} saved repeated widening\nsize 4 5 0 0\n'.encode())
    if alternate:
        record('\x1b[?1049h')
    record('abc\r\nAAA|')
    record('\x1b7')
    out.extend(b'size 5 5 0 0\nsize 6 5 0 0\n')
    record('\x1b8')
    record('X')

dest = Path(__file__).resolve().parent / 'resize-wrap.stream'
out.extend(dest.with_name('resize.stream').read_bytes())
print(f'{dest.name}: {len(out)} bytes; 45 cases')
if not a.dry_run:
    dest.write_bytes(out)
