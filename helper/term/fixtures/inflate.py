#!/usr/bin/env python3
"""Writes inflate.stream: zlib streams (RFC 1950/1951) that Python's zlib makes from real text (the first 4 KiB of
claude.stream's bytes; 32 KiB at level 9 for distances across the whole window) in each way a deflater may: stored,
fixed and dynamic Huffman blocks, Huffman only, run lengths, several blocks (full flushes), each level; with the
SHA-256 and length of what they inflate to. Records (corpus.py's format): `zlib N` + the stream's bytes, then
`raw LENGTH SHA256`.

Usage: python3 inflate.py   (writes next to this file)"""
import hashlib, zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
whole = (HERE / 'claude.stream').read_bytes()[:32 << 10]
text = whole[:4 << 10]
ways = [(0, zlib.Z_DEFAULT_STRATEGY), (1, zlib.Z_DEFAULT_STRATEGY), (6, zlib.Z_DEFAULT_STRATEGY), (9, zlib.Z_DEFAULT_STRATEGY),
        (6, zlib.Z_FIXED), (6, zlib.Z_HUFFMAN_ONLY), (6, zlib.Z_RLE), (6, zlib.Z_FILTERED)]
with open(HERE / 'inflate.stream', 'wb') as out:
    for level, strategy in ways:
        for data, blocks in [(text, 1), (text, 5), (text[:100], 1), (b'', 1)] + ([(whole, 1)] if level == 9 else []):
            compressor = zlib.compressobj(level, zlib.DEFLATED, 15, 9, strategy)
            parts = [data[at * len(data) // blocks:(at + 1) * len(data) // blocks] for at in range(blocks)]
            stream = b''.join(compressor.compress(part) + compressor.flush(zlib.Z_FULL_FLUSH) for part in parts[:-1])
            stream += compressor.compress(parts[-1]) + compressor.flush()
            out.write(f'zlib {len(stream)}\n'.encode() + stream + b'\n')
            out.write(f'raw {len(data)} {hashlib.sha256(data).hexdigest()}\n'.encode())
