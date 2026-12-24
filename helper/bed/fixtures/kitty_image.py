"""A program showing one large image with kitty graphics while the shell stays usable (run it in the background):
prints `image-start-TAG`, then writes a SIZE x SIZE noise PNG (noise: it hardly compresses) as `a=T` in chunks of 4096
base64 characters, quietly (q=2: no replies), leaving the cursor where it is (C=1: else the placement moves it,
and a line being typed continues elsewhere), and with no text after it (text would land inside the line being typed;
the shell's `wait` tells when it is done).
Usage: python3 kitty_image.py SIZE TAG"""
import base64, os, struct, sys, zlib

size, tag = int(sys.argv[1]), sys.argv[2]
out = sys.stdout
out.write(f"image-start-{tag}\n")
out.flush()
raw = b"".join(b"\x00" + os.urandom(4 * size) for _ in range(size))
chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
       + chunk(b"IDAT", zlib.compress(raw, 1)) + chunk(b"IEND", b""))
data = base64.b64encode(png).decode()
parts = [data[at:at + 4096] for at in range(0, len(data), 4096)]
for index, part in enumerate(parts):
    out.write(f"\x1b_G{'a=T,f=100,q=2,C=1,c=20,r=10,' if index == 0 else ''}m={int(index < len(parts) - 1)};{part}\x1b\\")
out.flush()
