#!/usr/bin/env python3
"""Write keys.stream from Ghostty key_encode.zig's named macOS/composition tests.

Ghostty b58ef1d678be2747c830bc1b1e6c0a086afecf9a, key_encode.zig SHA-256
b628b7d2877b1fac2ae789f394990ef934c3fbc5a0a0998ead28de34a0a76e66.
Left/right variants apply its documented Option-side policy to the same upstream events.
The Linux C API comparison separately checks all keys, composing states and physical alternates.
"""
import argparse
from pathlib import Path

p = argparse.ArgumentParser(__doc__)
p.add_argument('--dry-run', action='store_true')
a = p.parse_args()
out = bytearray()

def case(name, point, text, want, mods=4, consumed=0, kitty=0, other=0, macos=1, alt=1, composing=0, base=0):
    key = ord(point) if len(point) == 1 else point
    base = ord(base) if isinstance(base, str) else base
    out.extend(f'case {name}\nkey {key} {base} {mods} {consumed} {composing} {kitty} {other} {macos} {alt}\n'.encode())
    for kind, data in [('text', text.encode()), ('in', want.encode())]:
        out.extend(f'{kind} {len(data)}\n'.encode() + data + b'\n')

# "legacy: alt+x macos" and "kitty: report associated with alt text on macOS with option/alt".
for alt, prefix, associated in [
    (0, ['≈', '≈'], ['\x1b[119;3;8721u', '\x1b[119;3;8721u']),
    (1, ['\x1bc', '\x1bc'], ['\x1b[119;3u', '\x1b[119;3u']),
    (2, ['\x1bc', '≈'], ['\x1b[119;3u', '\x1b[119;3;8721u']),
    (3, ['≈', '\x1bc'], ['\x1b[119;3;8721u', '\x1b[119;3u']),
]:
    for side, mods in enumerate([4, 4 | 256]):
        case(f'legacy Option policy {alt} side {side}', 'c', '≈', prefix[side], mods=mods, alt=alt)
        case(f'kitty associated Option policy {alt} side {side}', 'w', '∑', associated[side], mods=mods, alt=alt, kitty=29)

case('legacy shift+alt+. macos', '.', '>', '\x1b>', mods=5)
case('kitty associated without Alt', 'w', '∑', '\x1b[119;;8721u', mods=0, kitty=29)
case('legacy alt+digit modifyOtherKeys Option false', '8', '[', '[', consumed=4, other=1, alt=0)
case('legacy Super text macOS', 's', 's', '', mods=8)
case('legacy Super text other platform', 's', 's', 's', mods=8, macos=0)
case('legacy translated Alt text other platform', 'c', '≈', '\x1b≈', macos=0)
case('kitty composing nonmodifier', 'a', '', '', mods=1, kitty=1, composing=1)
case('kitty composing modifier', 'shift', '', '\x1b[57441;2u', mods=1, kitty=9, composing=1)
case('legacy composing text', 'a', 'å', '', composing=1)
case('Ctrl physical a logical Cyrillic ф', 'ф', 'ф', '\x01', mods=2, base='a')
case('Ctrl physical2 logical é without text', 'é', '', '\0', mods=2, base='2')
case('Ctrl unknown physical logical a without text', 'a', '', '', mods=2)

dest = Path(__file__).with_name('keys.stream')
print(f'{dest.name}: {len(out)} bytes')
if not a.dry_run:
    dest.write_bytes(out)
