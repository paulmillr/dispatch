#!/usr/bin/env python3
"""Write limits.stream from Ghostty's real RGB fixture and image limits.

Ghostty b58ef1d: graphics_image.zig (dimensions10000/loading400MiB),
apc.zig (65MiB payload), graphics_storage.zig (format byte quota).
Geometry queries reuse real pixels; the oracle's existing image-opacity
normalization accepts content-length refusals, never geometry/quota errors.
Storage cases always use complete valid pixels. Expectations come from
libghostty-vt's whole kitty transcript, not this crate.
"""
import argparse
import base64
import hashlib
from pathlib import Path

p = argparse.ArgumentParser(__doc__)
p.add_argument('ghostty', type=Path)
p.add_argument('--dry-run', action='store_true')
a = p.parse_args()
data = (a.ghostty / 'src/terminal/kitty/testdata/image-rgb-none-20x15-2147483647-raw.data').read_bytes()
assert hashlib.sha256(data).hexdigest() == '3422f5c19f5dcb11337383841b4354a18ba95ea5b0b9e7ca905ac4d397a33c0c'
rgba = b''.join(data[i:i + 3] + b'\xff' for i in range(0, len(data), 3))
out = bytearray()


def record(kind, words='', payload=None):
    out.extend(f'{kind} {words if payload is None else len(payload)}\n'.encode())
    if payload is not None:
        out.extend(payload + b'\n')


def command(controls, pixels=b''):
    return b'\x1b_G' + controls.encode() + (b';' + base64.b64encode(pixels) if pixels else b'') + b'\x1b\\'


def case(name, limit):
    record('case', name)
    record('images', str(limit))
    record('size', '20 8 10 20')


case('upstream geometry query boundaries', 64 << 20)
for fmt, pixels in [(24, data), (32, rgba)]:
    for width, height in [(4096, 1), (4097, 1), (10000, 1), (10001, 1), (1, 10000),
                          (1, 10001), (10000, 10000), (0, 1), (1, 0), (0xffffffff, 0xffffffff)]:
        record('out', payload=command(f'a=q,i=7,f={fmt},s={width},v={height}', pixels))

for fmt, pixels in [(24, data), (32, rgba)]:
    for limit in [len(pixels) - 1, len(pixels), len(pixels) * 2]:
        case(f'format{fmt} storage quota{limit}', limit)
        for image in [1, 2, 3]:
            record('out', payload=command(f'a=T,i={image},f={fmt},s=20,v=15,c=2,r=1,C=1', pixels))
        for image in [1, 2, 3]:
            record('out', payload=command(f'a=p,i={image},c=2,r=1,C=1'))

case('runtime quota applies to both buffers', 1800)
for image in [1, 2]:
    record('out', payload=command(f'a=T,i={image},f=24,s=20,v=15,c=2,r=1,C=1', data))
record('out', payload=b'\x1b[?1049h')
for image in [4, 5]:
    record('out', payload=command(f'a=T,i={image},f=24,s=20,v=15,c=2,r=1,C=1', data))
record('images', '900')
record('out', payload=b'\x1b[?1049l')
record('images', '1800')
record('out', payload=command('a=T,i=3,f=24,s=20,v=15,c=2,r=1,C=1', data))
record('images', '899')
record('out', payload=b'\x1b[?1049h')
record('images', '0')
record('out', payload=command('a=T,i=6,f=24,s=20,v=15,c=2,r=1,C=1', data))
record('images', '900')
record('out', payload=command('a=T,i=7,f=24,s=20,v=15,c=2,r=1,C=1', data))

dest = Path(__file__).resolve().parent / 'limits.stream'
print(f'{dest.name}: {len(out)} bytes')
if not a.dry_run:
    dest.write_bytes(out)
