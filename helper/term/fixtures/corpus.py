#!/usr/bin/env python3
"""Writes the *.stream fixtures: one pty's traffic out of a recording of the replay corpus (replays/, docs/replay.md),
read with the capture tool (`dispatch-helper capture inspect`, a helper built with the `capture` feature).

A stream is records one after another, each a header line and, for bytes, the bytes and a newline:
  `size COLUMNS ROWS CELL_WIDTH CELL_HEIGHT`  the pty's size (first record) or a resize (cell pixels 0 when unknown)
  `out N` + N bytes + `\\n`                   bytes the program wrote (one pty read)
  `in N` + N bytes + `\\n`                    bytes written to the program (keys, pastes, the terminal's replies)
PROVENANCE.md names each recording and its SHA-256.

Usage: python3 corpus.py CAPTURE_TOOL REPLAYS   (writes next to this file)"""
import hashlib, re, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
# name, recording (relative to the replays repository), channel, first record kept, bytes kept (None: all), size when
# the recording names none (app journals record no pty size).
STREAMS = [
    ('codex', 'ThinkingAnimationTests/testRealCodexShowsThinkingBeforeAndDuringReportedSummary/'
              '3df2869a816c19049ad5179659a4cdfa8da43ac1a05ebd4aee8774763b185dc3.rpl.zst', 'mux/1', 0, None, None),
    ('claude', 'ClaudeChatIntegrationTests/testLocalDiscoveryComposerThinkingToolsAndExit/'
               'e82d0d48985a45de86ae8138c422ce4924050a9a2a92486dcfc7021faaa2bf53.rpl.zst', 'mux/1', 0, None, None),
    ('seq', 'SwiftTerminalSessionTests/testFloodArrivesCompleteAndInOrder/'
            '08d2b2d99fdb85360c6f11b91c1a086e7ae4f0ae4cfe240c6135ba315690d09c.rpl.zst', 'app/3', 0, 256 << 10, (80, 24)),
    ('yes', 'TmuxOutputPerformanceTests/testContinuousOutputCanBeInterrupted/'
            '89b6c987df0ad40378eb78db4d0506b97b7a00e089fe55042448e40e4d5233b6.rpl.zst', 'app/21', 0, 256 << 10, None),
    ('shell', 'SSHShellIntegrationTests/testProgramClipboardWritesFollowSettingOnlyOverHelperConnections/'
              '521aa4f4a8cdb8a93385b19813a95fe495b2a666bf180df6df4de316984fb703.rpl.zst', 'mux/1', 0, None, None),
]


def value(text):
    """A value as inspect prints bytes: b"..." (Rust's string escapes) or hex(...)."""
    if text.startswith('hex(') and text.endswith(')'):
        return bytes.fromhex(text[4:-1])
    if not (text.startswith('b"') and text.endswith('"')):
        raise ValueError(f'not bytes: {text[:60]}')
    out, body, i = bytearray(), text[2:-1], 0
    simple = {'n': '\n', 'r': '\r', 't': '\t', '0': '\0', '\\': '\\', '"': '"', "'": "'"}
    while i < len(body):
        c = body[i]
        if c != '\\':
            out += c.encode()
            i += 1
        elif body[i + 1] in simple:
            out += simple[body[i + 1]].encode()
            i += 2
        else:
            end = body.index('}', i)
            out += chr(int(body[i + 3:end], 16)).encode('utf-8', 'surrogatepass')
            i = end + 1
    return bytes(out)


def records(tool, path):
    lines = subprocess.run([tool, 'capture', 'inspect', str(path), '--limit', '100000000'], check=True, capture_output=True,
                           text=True).stdout.split("\n")
    for line in lines:
        parts = line.split(' ', 4)
        if len(parts) == 5 and parts[0].isdigit():
            args, _, result = (' ' + parts[4]).partition(' -> ')
            yield int(parts[0]), parts[2], parts[3], args, result


def stream(tool, path, channel, first, limit, size):
    out, fd, sent = bytearray(), None, 0
    header = lambda *words: out.extend((' '.join(map(str, words)) + '\n').encode())
    if size:
        header('size', *size, 0, 0)
    for number, chan, op, args, result in records(tool, path):
        if chan != channel or number < first:
            continue
        if op == 'spawn' and fd is None:
            pty = re.search(r'pty: \{columns: (\d+), rows: (\d+), pixels: (null|\[(\d+), (\d+)\])\}', args)
            header('size', pty[1], pty[2], pty[4] or 0, pty[5] or 0)
            fd = re.search(r'input: (\d+)', result)[1]
        elif op == 'in.size':
            size = re.search(r'cell_height: (\d+), cell_width: (\d+), columns: (\d+), rows: (\d+)', result)
            header('size', size[3], size[4], size[2], size[1])
        elif op == 'resize' and re.search(rf'fd: {fd}\b', args):
            grid = re.search(r'columns: (\d+), rows: (\d+), pixels: (null|\[(\d+), (\d+)\])', args)
            header('size', grid[1], grid[2], grid[4] or 0, grid[5] or 0)
        elif (op == 'read' and re.search(rf'fd: {fd}\b', args)) or op == 'in.output':
            data = value(result)
            if limit is not None:
                data = data[:max(0, limit - sent)]
            if data:
                header('out', len(data))
                out += data + b'\n'
                sent += len(data)
        elif (op == 'write' and re.search(rf'fd: {fd}\b', args)) or op == 'out.input':
            data = value(result or args.strip())
            header('in', len(data))
            out += data + b'\n'
        if limit is not None and sent >= limit:
            break
    return bytes(out)


def main():
    tool, replays = sys.argv[1], Path(sys.argv[2])
    notes = ['# Fixture provenance', '', 'Written by `corpus.py` from the replay corpus (`replays/`, see docs/replay.md); do not edit.', '',
             '| fixture | recording | SHA-256 | channel | kept |', '| --- | --- | --- | --- | --- |']
    for name, recording, channel, first, limit, size in STREAMS:
        path = replays / recording
        data = stream(tool, path, channel, first, limit, size)
        (HERE / f'{name}.stream').write_bytes(data)
        kept = 'all' if limit is None else f'first {limit} output bytes'
        notes.append(f'| {name}.stream | {recording} | {hashlib.sha256(path.read_bytes()).hexdigest()} | {channel} | {kept} |')
    (HERE / 'PROVENANCE.md').write_text('\n'.join(notes) + '\n')


main()
