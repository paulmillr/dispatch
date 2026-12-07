#!/usr/bin/env python3
"""zlib streams made by the zlib library (through Python's zlib module) in every block type and setting, for the
inflater's tests, into zlib.txt.

Usage: zlib.py > zlib.txt   (run from this directory; reads ../../../interop/fixtures/clean-codex.txt)

Output lines: `source capture HEX` (that input itself, so the tests do not depend on the capture file staying the
same), then `zlib SOURCE SETTING COMPRESSED_HEX`. SOURCE names an input; the test rebuilds the others the same way:
  empty     b""
  zeros     33000 zero bytes (longest matches, run-length, more than one window)
  cycle     bytes 0..255 repeated 16 times (matches 256 back)
  lcg       2000 bytes of x = (x * 1103515245 + 12345) mod 2^31, byte = x >> 16, from x = 1 (incompressible)
  capture   the first 8192 bytes of helper/interop/fixtures/clean-codex.txt (a stock mosh session: text and hex)
SETTING: level-wbits-memlevel-strategy-flush; `dict` streams use a preset dictionary (the inflater must refuse them).
Then `gzip SOURCE SETTING MEMBER_HEX`: one gzip member (Python's gzip module), `plain` as scripts/build-ssh-helper.py
writes the app's helpers (level 9, no name, time 0), `name` with the file name field and a time.
Level 0 (stored blocks) only for inputs of at most 8192 bytes, to keep this file small.
"""
import gzip
import io
import zlib


def lcg(n):
    x, out = 1, bytearray()
    for _ in range(n):
        x = (x * 1103515245 + 12345) % 2**31
        out.append(x >> 16 & 255)
    return bytes(out)


sources = {
    "empty": b"",
    "zeros": bytes(33000),
    "cycle": bytes(range(256)) * 16,
    "lcg": lcg(2000),
    "capture": open("../../../interop/fixtures/clean-codex.txt", "rb").read()[:8192],
}
print("source capture", sources["capture"].hex())
flushes = {"none": None, "sync": zlib.Z_SYNC_FLUSH, "full": zlib.Z_FULL_FLUSH}
settings = [
    (0, 15, 8, zlib.Z_DEFAULT_STRATEGY, "none"),
    (1, 15, 8, zlib.Z_DEFAULT_STRATEGY, "none"),
    (6, 15, 8, zlib.Z_DEFAULT_STRATEGY, "none"),
    (9, 15, 9, zlib.Z_DEFAULT_STRATEGY, "none"),
    (6, 15, 8, zlib.Z_FILTERED, "none"),
    (6, 15, 8, zlib.Z_HUFFMAN_ONLY, "none"),
    (6, 15, 8, zlib.Z_RLE, "none"),
    (6, 15, 8, zlib.Z_FIXED, "none"),
    (9, 9, 1, zlib.Z_DEFAULT_STRATEGY, "none"),
    (6, 15, 8, zlib.Z_DEFAULT_STRATEGY, "sync"),
    (6, 15, 8, zlib.Z_DEFAULT_STRATEGY, "full"),
]
for name, data in sources.items():
    for level, wbits, mem, strategy, flush in settings:
        if level == 0 and len(data) > 8192:
            continue
        c = zlib.compressobj(level, zlib.DEFLATED, wbits, mem, strategy)
        step = 1000 if flushes[flush] is not None else len(data) or 1
        out = b"".join(c.compress(data[i : i + step]) + (c.flush(flushes[flush]) if flushes[flush] else b"")
                       for i in range(0, len(data), step)) + c.flush()
        assert zlib.decompress(out) == data
        print("zlib", name, f"{level}-{wbits}-{mem}-{strategy}-{flush}", out.hex())
    c = zlib.compressobj(6, zlib.DEFLATED, 15, 8, zlib.Z_DEFAULT_STRATEGY, zdict=data[:100] or b"x")
    print("dict", name, "6-15-8-0-none", (c.compress(data) + c.flush()).hex())
for name, data in sources.items():
    print("gzip", name, "plain", gzip.compress(data, compresslevel=9, mtime=0).hex())
    named = io.BytesIO()
    with gzip.GzipFile(filename=name, mode="wb", fileobj=named, mtime=1700000000) as stream:
        stream.write(data)
    assert gzip.decompress(named.getvalue()) == data
    print("gzip", name, "name", named.getvalue().hex())
