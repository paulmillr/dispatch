#!/usr/bin/env python3
"""Extracts every pty stream of the given recordings into .stream files (fixtures/corpus.py's format), for the oracle
and ghostty comparisons over the whole replay corpus.
Helper captures: each `spawn` (any channel) starts a stream on its fd (reads, writes, resizes) until `close`; app journals:
each `open.pty` channel (in.output, in.size, out.input). Also herdr terminal.frame JSON (base64 bytes, width, height) seen in
any read, one stream per terminal id.

Usage: python3 sweep.py CAPTURE_TOOL fixtures/corpus.py OUTDIR CAP_BYTES RECORDING...   (prints one line per stream)"""
import base64, hashlib, importlib.util, json, re, subprocess, sys
from pathlib import Path

tool, corpus_py, outdir, cap = sys.argv[1], sys.argv[2], Path(sys.argv[3]), int(sys.argv[4])
spec = importlib.util.spec_from_file_location('corpus_mod', corpus_py)
src = Path(corpus_py).read_text().replace('\nmain()\n', '\n')
corpus = {'__file__': corpus_py}
exec(compile(src, corpus_py, 'exec'), corpus)
value = corpus['value']


class Stream:
    def __init__(self, size):
        self.data, self.out = bytearray(), 0
        if size:
            self.header('size', *size)

    def header(self, *words):
        self.data += (' '.join(map(str, words)) + '\n').encode()

    def bytes(self, kind, data):
        if kind == 'out':
            if self.out >= cap:
                return
            data = data[:cap - self.out]
            self.out += len(data)
        if data:
            self.header(kind, len(data))
            self.data += data + b'\n'


def lines(path):
    # Streamed, not kept: inspect output can be large.
    process = subprocess.Popen([tool, 'capture', 'inspect', str(path), '--limit', '100000000'], stdout=subprocess.PIPE)
    for raw in process.stdout:
        line = raw.decode('utf-8', 'surrogateescape').rstrip('\n')
        parts = line.split(' ', 4)
        if len(parts) == 5 and parts[0].isdigit():
            args, _, result = (' ' + parts[4]).partition(' -> ')
            yield parts[2], parts[3], args, result
    process.wait()


def sweep(path, tag):
    streams, live, frames, pending = [], {}, {}, {}
    def finish(key):
        if key in live:
            streams.append((key, live.pop(key)))
    for chan, op, args, result in lines(path):
        fd = re.search(r'\bfd: (\d+)', args)
        key = (chan, fd[1]) if fd else None
        if op == 'spawn':
            pty = re.search(r'pty: \{columns: (\d+), rows: (\d+), pixels: (null|\[(\d+), (\d+)\])\}', args)
            new = re.search(r'input: (\d+)', result)
            if pty and new:
                finish((chan, new[1]))
                live[(chan, new[1])] = Stream((pty[1], pty[2], pty[4] or 0, pty[5] or 0))
        elif op == 'open.pty':
            finish((chan, None))
            live[(chan, None)] = Stream(None)
        elif op == 'close' and key in live:
            finish(key)
        elif op == 'resize' and key in live:
            grid = re.search(r'columns: (\d+), rows: (\d+), pixels: (null|\[(\d+), (\d+)\])', args)
            live[key].header('size', grid[1], grid[2], grid[4] or 0, grid[5] or 0)
        elif op == 'in.size' and (chan, None) in live:
            size = re.search(r'cell_height: (\d+), cell_width: (\d+), columns: (\d+), rows: (\d+)', result)
            live[(chan, None)].header('size', size[3], size[4], size[2], size[1])
        elif op in ('read', 'write') and key in live:
            try:
                live[key].bytes('out' if op == 'read' else 'in', value(result))
            except ValueError:
                pass
        elif op == 'in.output' and (chan, None) in live:
            live[(chan, None)].bytes('out', value(result))
        elif op == 'out.input' and (chan, None) in live:
            live[(chan, None)].bytes('in', value(result or args.strip()))
        if op == 'read' and 'terminal.frame' in result and result.startswith('b"'):
            # herdr's frames: JSON lines, possibly cut across reads of one connection.
            text = pending.get(key, b'') + value(result)
            *complete, pending[key] = text.split(b'\n')
            for line in complete:
                try:
                    frame = json.loads(line)
                except ValueError:
                    continue
                if frame.get('type') != 'terminal.frame':
                    continue
                stream = frames.setdefault(key, Stream(None))
                if not stream.data or stream.size != (frame['width'], frame['height']):
                    stream.size = (frame['width'], frame['height'])
                    stream.header('size', frame['width'], frame['height'], 0, 0)
                stream.bytes('out', base64.b64decode(frame['bytes']))
    for key in list(live):
        finish(key)
    streams += [(('herdr-' + chan.replace('/', '-'), fd), stream) for (chan, fd), stream in frames.items()]
    for index, ((chan, fd), stream) in enumerate(streams):
        if stream.out < 512 or not stream.data.startswith(b'size'):
            continue
        name = f"{tag}__{index}_{chan.replace('/', '-')}_{fd}.stream"
        (outdir / name).write_bytes(stream.data)
        print(name, stream.out, flush=True)


outdir.mkdir(parents=True, exist_ok=True)
for recording in sys.argv[5:]:
    path = Path(recording)
    sweep(path, f'{path.parent.parent.name}.{path.parent.name}.{path.name[:8]}')
