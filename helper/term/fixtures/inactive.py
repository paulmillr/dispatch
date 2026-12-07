#!/usr/bin/env python3
"""Transform the primary resize-wrap cases into inactive-screen resize cases.

resize-wrap.stream's first15 cases come from Ghostty b58ef1d678be2747c830bc1b1e6c0a086afecf9a,
Terminal.zig's pending-wrap/live/saved and repeated-widening tests. Keep their original
print/save/restore inputs, inserting switchScreenMode(47/1047/1049) around resize blocks
and cursorSetPos(1,1) on the alternate screen (their ECMA-48 representations). Vary
height and copy/restore exit modes. Only libghostty-vt supplies expected behavior.
--recorded uses the existing resize.stream recordings instead, including blank
cursor rows and scrollback. Original historical expectation records are ignored.
"""
import argparse
from pathlib import Path

p = argparse.ArgumentParser(__doc__)
p.add_argument('--small', action='store_true')
p.add_argument('--recorded', action='store_true')
p.add_argument('--dry-run', action='store_true')
p.add_argument('--apply', action='store_true')
a = p.parse_args()
root = Path(__file__).resolve().parent
def read(name):
    data = (root / name).read_bytes()
    cases, at = [], 0
    for _ in range(len(data)):
        if at == len(data):
            break
        end = data.index(b'\n', at)
        kind, *words = data[at:end].decode().split(' ')
        at = end + 1
        payload = None
        if kind in ['out', 'in', 'text', 'zlib']:
            count = int(words[0])
            payload = data[at:at + count]
            at += count + 1
        if kind == 'case':
            cases.append((words, []))
        elif kind in ['size', 'out']:
            cases[-1][1].append((kind, words, payload))
    return cases

cases = read('resize.stream') if a.recorded else read('resize-wrap.stream')[:15]
assert len(cases) == 15
out = bytearray()

def record(kind, words, payload=None):
    if kind == 'out':
        out.extend(f'out {len(payload)}\n'.encode() + payload + b'\n')
    else:
        out.extend((' '.join([kind, *words]) + '\n').encode())

count = 0
for label, records in cases:
    for mode in [47, 1047, 1049]:
        for rows in [1, 2, 4, 6]:
            for exit in [47, 1049]:
                pilot = 'wider with scrollback and blank rows below the cursor'.split() if a.recorded else ['primary', 'live', 'wrapped', 'rows']
                if a.small and (label != pilot or (mode, rows, exit) != (47, 1, 47)):
                    continue
                count += 1
                record('case', label + [f'enter{mode}', f'exit{exit}', f'rows{rows}'])
                first, hidden = True, False
                for kind, words, payload in records:
                    if kind == 'size' and not first:
                        if not hidden:
                            record('out', [], f'\x1b[?{mode}h\x1b[H'.encode())
                            hidden = True
                        words = [words[0], str(rows), *words[2:]]
                    else:
                        if hidden:
                            record('out', [], f'\x1b[?{exit}l'.encode())
                            hidden = False
                    record(kind, words, payload)
                    first = False
                if hidden:
                    record('out', [], f'\x1b[?{exit}l'.encode())
name = 'inactive' + ('-recorded' if a.recorded else '') + ('-small' if a.small else '')
print(name + '.stream:', len(out), 'bytes;', count, 'cases')
if a.apply and not a.dry_run:
    path = root / (name + '.stream')
    assert not path.exists() or path.read_bytes() == out, 'refuse to change a frozen input'
    path.write_bytes(out)
