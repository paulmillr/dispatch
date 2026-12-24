#!/usr/bin/env python3
"""Writes Ghostty's data as this crate uses it, from the Swift port's pinned extract (Vendor/Term/tables/inputs: Ghostty
31bdcd5a with uucode ea621497 = Unicode 18.0.0 (Ghostty 1.4.0); see its PROVENANCE.md):

unicode.bin: [blocks u8][values u8], stage 1 (0x1100 bytes: code point >> 8 -> block), stage 2 (blocks * 256 bytes: low
byte -> value index), values (u16 little endian: Ghostty's packed Properties: width u2, width-zero-in-grapheme, grapheme
break class u5, emoji variation base), then the grapheme break table (5 states * 18 * 18 classes: broken | new state << 1).

From an upstream Ghostty checkout (b58ef1d), the data its terminal answers and encodes keys with:
keys.txt: the PC-style function keys (`fkey KEY MODS ANY CURSOR KEYPAD MODIFY_OTHER_KEYS SEQ DECBKM`, function_keys.zig as
its table builds them, in order: mods bits shift 1, ctrl 2, alt 4, super 8, ANY: no mods means any, SEQ and DECBKM with
bytes outside ! to ~ and % as %XX, DECBKM - for none), kitty's functional key codes (`kitty KEY CODE FINAL MODIFIER`,
kitty.zig; MODIFIER 1: a modifier or lock key), ctrl+character bytes (`ctrl CHAR BYTE`, key_encode.zig ctrlSeq), bytes a
paste turns into spaces (`strip BYTE`, paste.zig).
x11.txt: X11's color names (`R G B NAME`, Ghostty's src/terminal/res/rgb.txt, the X.Org file, MIT/X11 license).
terminfo.txt: XTGETTCAP's answers (`NAME VALUE`, both hex as the reply carries them, no VALUE for a flag), as
Ghostty's terminfo/Source.zig xtgettcapMap makes them from terminfo/ghostty.zig (and Co, RGB; TN is configured).

Usage: python3 tables.py INPUTS GHOSTTY   (Vendor/Term/tables/inputs, a Ghostty checkout; writes next to this file)"""
import re, sys
from pathlib import Path

inputs, ghostty, here = Path(sys.argv[1]), Path(sys.argv[2]), Path(__file__).resolve().parent
props, breaks, keys = [0] * 0x110000, bytearray(5 * 18 * 18), []
for line in open(inputs / 'oracle-tables.txt'):
    kind, rest = line.split(' ', 1)
    fields = dict(field.split('=', 1) for field in rest.split() if '=' in field)
    if kind == 'props':
        start, count, value = rest.split()
        props[int(start):int(start) + int(count)] = [int(value, 16)] * int(count)
    elif kind == 'break':
        state, a, b, broken, new = map(int, rest.split())
        breaks[(state * 18 + a) * 18 + b] = broken | new << 1
values = sorted(set(props))
blocks, stage1 = {}, bytearray()
for block in range(0x1100):
    key = tuple(values.index(v) for v in props[block << 8:(block + 1) << 8])
    stage1.append(blocks.setdefault(key, len(blocks)))
assert len(blocks) < 256 and len(values) < 256
out = bytearray([len(blocks), len(values)]) + stage1 + b''.join(bytes(k) for k in blocks)
(here / 'unicode.bin').write_bytes(out + b''.join(v.to_bytes(2, 'little') for v in values) + breaks)


colors = []
for line in (ghostty / 'src/terminal/res/rgb.txt').read_text().splitlines():
    if line.strip():
        colors.append(' '.join(str(int(line[at:at + 3])) for at in (0, 4, 8)) + ' ' + line[12:].strip(' \t'))
(here / 'x11.txt').write_text('\n'.join(colors) + '\n')

def unescape(text):
    """A Zig string literal's text."""
    return re.sub(r'\\(x[0-9a-fA-F]{2}|.)', lambda m: chr(int(m[1][1:], 16)) if m[1][0] == 'x' else {'n': '\n', 't': '\t', 'r': '\r'}.get(m[1], m[1]), text)

source = (ghostty / 'src/terminfo/ghostty.zig').read_text()
caps = re.findall(r'\.\{\s*\.name\s*=\s*"([^"]+)",\s*\.value\s*=\s*\.\{\s*\.(boolean|numeric|string)\s*=\s*(\{\}|[0-9]+|"((?:[^"\\]|\\.)*)")\s*\}\s*\}', source)
assert len(caps) == source.count('.name = '), 'every capability read'
answers = [('Co', '256'), ('RGB', '8')]
for name, kind, value, text in caps:
    if kind == 'boolean':
        answers.append((name, None))
    elif kind == 'numeric':
        answers.append((name, value))
    else:
        text = unescape(text)
        if '%' not in text:
            text = text.replace('\\E', '\x1b')
            if text.startswith('^'):
                text = chr(0x7F if text[1] == '?' else ord(text[1]) - 64) + text[2:]
        answers.append((name, text))
hexed = lambda text: text.encode('latin-1').hex().upper()
(here / 'terminfo.txt').write_text(''.join(f'{hexed(name)}' + (f' {hexed(value)}' if value is not None else '') + '\n' for name, value in answers))

# function_keys.zig: each `result.set(.KEY, PARTS)` (parts joined by ++: pcStyle, cursorKey, kpKeys, entries written out).
MODS = {'shift': 1, 'ctrl': 2, 'alt': 4, 'super': 8}
combos = re.search(r'pub const modifiers: \[\]const key\.Mods = &\.\{(.*?)\n\};', (ghostty / 'src/input/function_keys.zig').read_text(), re.S)[1]
modifiers = [sum(MODS[name] for name in re.findall(r'\.(\w+) = true', combo)) for combo in re.findall(r'\.\{([^{}]*)\}', combos)]
entry = lambda seq, mods=0, any=1, cursor='any', keypad='any', other='any', decbkm=None: (mods, any, cursor, keypad, other, seq, decbkm)
pc = lambda fmt, keypad='any': [entry(fmt.replace('{}', str(code)), mods, keypad=keypad) for code, mods in enumerate(modifiers, 2)]
def parts(text):
    """The entries a `++` expression of function_keys.zig makes."""
    out = []
    for part in re.findall(r'pcStyle\("[^"]*"\)|cursorKey\("[^"]*", "[^"]*"\)|kpKeys\("[^"]*", "[^"]*"\)|\.\{\s*(?:Entry)?\{[^{}]*\}\s*\}|\.\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\}', text):
        strings = [unescape(each) for each in re.findall(r'"((?:[^"\\]|\\.)*)"', part)]
        if part.startswith('pcStyle'):
            out += pc(strings[0])
        elif part.startswith('cursorKey'):
            out += [entry(strings[0], cursor='normal'), entry(strings[1], cursor='application')]
        elif part.startswith('kpKeys'):
            suffix, normal = strings
            out += [entry('\x1bO' + suffix, any=0, keypad='application')] + pc('\x1bO{}' + suffix, 'application') + [entry(normal, keypad='normal')]
        else:
            mods = re.search(r'\.mods = \.\{([^{}]*)\}', part)
            field = lambda name: (re.search(r'\.' + name + r' = \.(\w+)', part) or [None, 'any'])[1]
            decbkm = re.search(r'\.sequence_decbkm = "((?:[^"\\]|\\.)*)"', part)
            out.append(entry(unescape(re.search(r'\.sequence = "((?:[^"\\]|\\.)*)"', part)[1]),
                             sum(MODS[name] for name in re.findall(r'\.(\w+) = true', mods[1])) if mods else 0,
                             0 if '.mods_empty_is_any = false' in part else 1, field('cursor'), field('keypad'), field('modify_other_keys'),
                             unescape(decbkm[1]) if decbkm else None))
    return out
percent = lambda text: ''.join(char if '!' <= char <= '~' and char != '%' else f'%{ord(char):02X}' for char in text)
table = (ghostty / 'src/input/function_keys.zig').read_text()
table = table[table.index('pub const keys = keys: {'):table.index('break :keys result;')]
for key, text in re.findall(r'result\.set\(\.(\w+), (.*?)\);\n', table, re.S):
    for mods, any, cursor, keypad, other, seq, decbkm in parts(text):
        keys.append(f"fkey {key} {mods} {any} {cursor} {keypad} {other} {percent(seq)} {percent(decbkm) if decbkm is not None else '-'}")
kitty = (ghostty / 'src/input/kitty.zig').read_text()
kitty = kitty[kitty.index('const raw_entries'):]
for key, code, final, modifier in re.findall(r"\.\{ \.(\w+), (\d+), '(.)', (true|false) \}", kitty[:kitty.index('};')]):
    keys.append(f"kitty {key} {code} {ord(final)} {int(modifier == 'true')}")
encoder = (ghostty / 'src/input/key_encode.zig').read_text()
body = encoder[encoder.index('fn ctrlSeq('):]
body = body[body.index('return switch (char) {'):]
for char, byte in re.findall(r"^\s*'(\\\\|.)' => (\d+),", body[:body.index('else => null')], re.M):
    keys.append(f"ctrl {ord(char.replace(chr(92) * 2, chr(92)))} {byte}")
paste = (ghostty / 'src/input/paste.zig').read_text()
strip = paste[paste.index('const strip: []const u8 = &.{'):]
keys += [f'strip {int(byte, 16)}' for byte in re.findall(r'0x([0-9A-F]{2}),', strip[:strip.index('};')])]
(here / 'keys.txt').write_text('\n'.join(keys) + '\n')
