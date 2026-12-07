#!/usr/bin/env python3
"""Write reports.stream from Ghostty's named report cases and the existing parity states.

The checksum/title primitives are stream_terminal.zig tests "DECRQCRA enabled" and
"size report csi_21_t title enabled" (Ghostty b58ef1d). Expectations come from libghostty-vt,
with its title/checksum report options enabled, never from this crate's checksum implementation.
"""
import argparse
from pathlib import Path

p = argparse.ArgumentParser(__doc__)
p.add_argument('--dry-run', action='store_true')
a = p.parse_args()
root = Path(__file__).resolve().parent
out = bytearray()

def record(kind, words='', data=None):
    if data is not None:
        out.extend(f'{kind} {len(data)}\n'.encode() + data + b'\n')
    else:
        out.extend(f'{kind} {words}\n'.encode())

record('case', 'optional title report')
record('size', '80 24 0 0')
for data in [b'\x1b]2;My Title\x1b\\\x1b[21t', b'\x1b]2;\x1b\\\x1b[21t']:
    record('out', data=data)
record('case', 'checksum reset')
record('size', '80 24 0 0')
for data in [b'hello\x1b[3;1;1;1;1;5*y', b'\x1b[1#y\x1b[4;1;1;1;1;5*y', b'\x1bchello\x1b[5;1;1;1;1;5*y', b'\x1b[1#y\x1b[!p\x1b[6;1;1;1;1;5*y']:
    record('out', data=data)

data = (root / 'parity.stream').read_bytes()
at = 0
while at < len(data):
    end = data.index(b'\n', at)
    head = data[at:end]
    at = end + 1
    kind, _, words = head.partition(b' ')
    if kind != b'out':
        record(kind.decode(), words.decode())
        continue
    size = int(words)
    payload = data[at:at + size]
    at += size + 1
    record('out', data=payload)
    # Every flag combination; whole area (default coordinates), a clamped rectangle and an empty rectangle.
    for mask in range(32):
        query = f'\x1b[{mask}#y\x1b[{mask};1*y\x1b[{mask};1;2;2;65535;65535*y\x1b[{mask};1;3;3;2;2*y'.encode()
        record('out', data=query)

dest = root / 'reports.stream'
print(f'{dest.name}: {len(out)} bytes')
if not a.dry_run:
    dest.write_bytes(out)
