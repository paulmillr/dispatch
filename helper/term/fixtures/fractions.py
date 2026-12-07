#!/usr/bin/env python3
"""Write fractions.stream from Ghostty b58ef1d's terminal/fraction.zig tests.

The named parse tests cover signs, partial decimals, range, invalid syntax and
15 fractional digits. Long repeated3/6/9 inputs expose the difference from a
full float parser or an18-place approximation. Expectations are only the
libghostty-vt whole palette/query/screen transcript.
"""
import argparse
from pathlib import Path

p = argparse.ArgumentParser(__doc__)
p.add_argument('--dry-run', action='store_true')
a = p.parse_args()
out = bytearray(b'case upstream restricted decimal fractions\nsize 20 3 10 20\n')
values = ['0', '1', '0.5', '0.25', '1.0', '1.000000', '0.0', '.5', '1.', '00.00', '+0.5',
          '-0', '-0.000', '-0.5', '-1', '0.123456789012345', '0.' + '3' * 400,
          '1.0000001', '2', '255', '1' * 400, '', '.', '+', '-', '+.', 'abc', '0.5x',
          '0x0.8', '0..5', '0.5.5', ' 0.5', '0.5 ', '1e-1', 'nan', 'inf']
values += ['0.' + digit * 18 for digit in ['3', '6', '9']]
values += ['0.333333333333333', '0.3333333333333334', '0.999999999999999', '0.9999999999999999']


def record(data):
    data = data.encode()
    out.extend(f'out {len(data)}\n'.encode() + data + b'\n')


for value in values:
    rgb = '/'.join([value] * 3)
    record(f'\x1b]4;1;rgbi:{rgb}\x1b\\\x1b]4;1;?\x1b\\')
rgb = '/'.join('0.' + digit * 18 for digit in ['3', '6', '9'])
record(f'\x1b]4;1;rgbi:{rgb}\x1b\\\x1b]4;1;?\x1b\\\x1b[31mX')
for value in ['0.' + digit * 18 for digit in ['3', '6', '9']]:
    rgb = '/'.join([value] * 3)
    record(f'\x1b]10;rgbi:{rgb}\x1b\\\x1b]10;?\x1b\\')

dest = Path(__file__).resolve().parent / 'fractions.stream'
print(f'{dest.name}: {len(out)} bytes; {len(values) + 4} pieces')
if not a.dry_run:
    dest.write_bytes(out)
