#!/usr/bin/env python3
"""Writes kitty.stream: kitty graphics cases (corpus.py's stream format; `case NAME` starts a new terminal, `images BYTES`
sets its image storage limit, `scrollback 0` keeps none) built from the protocol's commands around real images: the
app's 32x32 icon (Dispatch/Resources/Assets.xcassets/AppIcon.appiconset/icon_16x16-2x.png) and the payloads upstream
Ghostty's tests keep (src/terminal/kitty/testdata/, captured from kitty). What each case should leave is upstream
Ghostty's: `ghostty/` writes kitty.expected from libghostty-vt (helper/verify.md). PROVENANCE.md has the files' hashes.

Usage: python3 kitty.py GHOSTTY_CHECKOUT   (writes next to this file)"""
import base64, hashlib, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ICON = HERE.parents[2] / 'Dispatch/Resources/Assets.xcassets/AppIcon.appiconset/icon_16x16-2x.png'
DATA = Path(sys.argv[1]) / 'src/terminal/kitty/testdata'
FILES = {'icon': ICON, 'rgbz': DATA / 'image-rgb-zlib_deflate-128x96-2147483647-raw.data',
         'rgb': DATA / 'image-rgb-none-20x15-2147483647-raw.data', 'png': DATA / 'image-png-none-50x76-2147483647-raw.data',
         'pngz': DATA / 'image-png-zlib_deflate-50x76-2147483647-raw.data'}
icon, rgbz, rgb, png, pngz = (base64.b64encode(path.read_bytes()).decode() for path in FILES.values())
E = '\x1b'


def G(controls, payload=''):
    return f'{E}_G{controls}' + (f';{payload}' if payload else '') + f'{E}\\'


def chunks(controls, payload, size):
    parts = [payload[at:at + size] for at in range(0, len(payload), size)]
    return ''.join(G((controls + ',' if index == 0 else '') + f'm={int(index + 1 < len(parts))}', part) for index, part in enumerate(parts))


def P(x, y, image=7, extra=''):
    """The icon put at column x, row y (0-based) as 4x3 cells, the cursor staying."""
    return f'{E}[{y + 1};{x + 1}H' + G(f'a=T,f=100,i={image},c=4,r=3,C=1' + extra, icon)


T = G('a=T,f=100,i=7,c=4,r=3', icon)
BOTTOM = f'{E}[8;1H'
CASES = [
    ('scroll', {}, T + '\r\n' * 9, []),
    ('scroll-partly', {}, P(5, 1) + BOTTOM + '\n\n', []),
    ('scroll-alt', {}, f'{E}[?1049h' + P(4, 0) + P(6, 3, 8) + BOTTOM + '\n\n', []),
    ('scroll-none', {'scrollback': 0}, P(4, 0) + P(6, 3, 8) + BOTTOM + '\n', []),
    ('su', {}, P(0, 2) + f'{E}[2S', []),
    ('su-alt', {}, f'{E}[?1049h' + P(4, 0) + P(6, 3, 8) + f'{E}[1S', []),
    ('sd', {}, P(0, 2) + f'{E}[2T', []),
    ('il-dl', {}, P(4, 2) + f'{E}[3;1H{E}[1L' + P(9, 4, 8) + f'{E}[2;1H{E}[2M', []),
    ('region', {}, f'{E}[2;7r{E}[3;1H' + T + f'{E}[7;1H' + '\n' * 2, []),
    ('region-partly', {}, f'{E}[3;6r{E}[2;1H' + T + f'{E}[6;1H\n', []),
    ('region-top', {}, f'{E}[1;5r' + P(4, 1) + f'{E}[5;1H\n\n', []),
    ('region-bottom', {}, f'{E}[3;8r' + P(4, 5) + f'{E}[8;1H\n', []),
    ('region-sd', {}, f'{E}[2;7r' + P(4, 2) + f'{E}[2T', []),
    ('region-il', {}, f'{E}[2;7r{E}[3;1H' + T + f'{E}[2;1H{E}[1L', []),
    ('ed2', {}, 'text' + T + f'{E}[2J', []),
    ('ed3', {}, P(5, 1) + BOTTOM + '\n\n' + f'{E}[3J' + P(8, 3, 8) + BOTTOM + '\n' + f'{E}[3J', []),
    ('ed22', {}, 'x' + T + 'abc\r\nd\r\nefg' + f'{E}[22J', []),
    ('ris', {}, T + f'{E}c', []),
    ('alt', {}, T + f'{E}[?1049h' + G('a=p,i=7,p=9') + G('a=T,f=100,i=8,c=2,r=2', icon) + f'{E}[?1049l', []),
    ('alt-1047', {}, f'{E}[?1047h' + T + f'{E}[?1047l{E}[?1047h', []),
    ('cursor', {}, f'{E}[6;18H' + G('a=T,f=100,i=7,c=4,r=3', icon) + 'X' + f'{E}[2;17H' + G('a=p,i=7,c=4,r=3') + 'Y', []),
    ('sizes', {}, G('a=T,f=100,i=7', icon) + 'X' + G('a=p,i=7,x=4,y=8,w=10,h=12,X=3,Y=5,c=3') + G('a=p,i=7,r=1,z=-5') + G('a=p,i=7,X=14,Y=25,z=1000'), []),
    ('query', {}, G('i=31,s=1,v=1,a=q,t=d,f=24', 'AAAA') + G('a=q,s=1,v=1,f=24', 'AAAA') + G('i=32,a=q,s=2,v=1,f=24', 'AAAA')
     + G('a=q,i=40,f=100', icon) + G('a=q,i=41,f=100', icon[:400]) + G('a=q,i=42,f=24,s=20,v=15', rgb) + G('a=q,i=43,f=24,s=20,v=14', rgb), []),
    ('transmit', {}, G('a=t,f=100,i=1', icon) + G('a=t,f=100', icon) + G('a=t,f=100,I=5', icon) + G('a=t,f=100,i=2,q=1', icon)
     + G('a=p,i=1') + G('a=p,I=5,p=3') + G('a=t,f=100,I=5', icon) + G('a=p,I=5'), []),
    ('errors', {}, G('a=t,i=1,f=7', 'AAAA') + G('a=t,i=1,t=f', 'L3RtcC94') + G('a=p,i=99') + G('a=t,i=1,f=24,s=2,v=2', 'AAAA')
     + G('a=t,f=100,i=1,I=2', icon) + G('a=t,i=3', 'A') + G('a=p') + G('a=t,f=100,i=4', icon[:-8] + '====') + G('a=x,i=5'), []),
    ('quiet', {}, G('a=t,f=100,i=1,q=1', icon) + G('a=p,i=2,q=1') + G('a=p,i=2,q=2') + G('a=t,f=100,i=3,q=2', icon), []),
    ('formats', {}, G('a=T,f=24,s=128,v=96,o=z,i=4', rgbz) + G('a=T,f=24,s=20,v=15,i=5', rgb) + G('a=T,f=100,i=6', png)
     + G('a=T,f=100,o=z,i=11', pngz), []),
    ('chunked', {}, chunks('a=T,f=100,i=4,c=3,r=2', icon, 512) + 'Z' + chunks('a=T,f=100,i=5,q=1', icon, 1000), []),
    ('chunked-other', {}, G('a=T,f=100,i=4,c=2,r=2,m=1', icon[:1024]) + 'mid' + G('a=p,i=7') + G('m=0', icon[1024:])
     + G('a=T,f=100,i=5,c=2,r=2,m=1', icon[:1024]) + G('a=d,d=a') + G('m=0', icon[1024:]), []),
    ('replace', {}, T + G('a=p,i=7,p=1') + G('a=t,f=100,i=7', icon) + G('a=p,i=7,p=1,c=1,r=1') + G('a=p,i=7,p=1,c=2,r=2'), []),
    ('numbers', {}, G('a=T,f=100,I=13,c=2,r=1', icon) + G('a=T,f=100,I=13,c=1,r=1', icon) + G('a=p,I=13') + G('a=d,d=n,I=13'), []),
    ('delete-ids', {}, T + G('a=p,i=7,p=2') + G('a=d,d=i,i=7,p=2') + G('a=p,i=7,p=3') + G('a=d,d=i,i=7') + G('a=p,i=7') + G('a=d,d=I,i=7') + G('a=p,i=7'), []),
    ('delete-cells', {}, T + f'{E}[5;5H' + G('a=p,i=7,z=3') + G('a=d,d=p,x=2,y=2') + G('a=d,d=q,x=6,y=6,z=3') + T + f'{E}[2;2H' + G('a=d,d=c'), []),
    ('delete-lines', {}, T + f'{E}[5;9H' + G('a=p,i=7,z=-1') + G('a=d,d=x,x=10') + G('a=d,d=y,y=1') + T + G('a=d,d=z,z=0'), []),
    ('delete-range', {}, G('a=t,f=100,I=3', icon) + G('a=t,f=100,i=10', icon) + G('a=t,f=100,i=20', icon) + G('a=p,I=3') + G('a=p,i=10')
     + G('a=p,i=20') + G('a=d,d=r,x=5,y=15') + G('a=d,d=N,I=3') + G('a=d,d=R,x=1,y=30'), []),
    ('delete-all', {}, T + G('a=t,f=100,i=9', icon) + G('a=d,d=a') + G('a=p,i=7') + G('a=d,d=A') + G('a=p,i=7') + G('a=p,i=9')
     + G('a=d,d=f,i=9') + G('a=d,d=F,i=9') + G('a=p,i=9'), []),
    ('relative', {}, T + G('a=p,i=7,p=5,P=7,Q=0,H=5,V=1') + G('a=p,i=7,p=6,P=7,Q=5,H=-2,V=2') + G('a=p,i=7,p=8,P=7,Q=8')
     + G('a=p,i=7,p=9,P=99') + G('a=p,i=7,p=6,P=7,Q=6') + G('a=T,f=100,i=8,P=7,Q=6,H=1,V=-1,c=1,r=1', icon) + BOTTOM + '\n\n', []),
    ('relative-orphan', {}, T + G('a=p,i=7,p=5,P=7,H=5,V=1') + G('a=p,i=7,p=6,P=7,Q=5,H=-2,V=2') + G('a=d,d=i,i=7,p=5')
     + G('a=p,i=7,p=7,U=1,P=7'), []),
    ('virtual', {}, G('a=T,f=100,i=7,U=1,c=2,r=1,q=2', icon) + f'{E}[38;5;7m\U0010EEEE̅̅\U0010EEEE̅̍', []),
    ('resize', {}, P(15, 2) + 'abcdefghijklmnopqrstu' + f'{E}[2;1H' + 'abcdefghijklmnopqrstuvwxyz' + P(10, 3, 8), [(10, 8), (25, 8), (25, 3)]),
    ('alt-resize', {}, f'{E}[?1049h' + P(4, 1) + P(8, 5, 8) + BOTTOM, [(20, 4), (20, 8), (12, 8)]),
    ('evict-transient', {'images': 10000}, G('a=t,f=100,i=1,N=1', icon) + G('a=t,f=100,i=2', icon) + G('a=p,i=1') + G('a=t,f=100,i=3', icon)
     + G('a=p,i=2') + G('a=p,i=1') + G('a=t,f=100,i=4,N=1', icon) + G('a=t,f=100,i=5', icon) + G('a=p,i=4') + G('a=p,i=3'), []),
    ('evict', {'images': 10000}, G('a=t,f=100,i=1', icon) + G('a=t,f=100,i=2', icon) + G('a=p,i=1') + G('a=t,f=100,i=3', icon)
     + G('a=p,i=2') + G('a=t,f=100,i=4', icon) + G('a=p,i=1') + G('a=p,i=3'), []),
]

with open(HERE / 'kitty.stream', 'wb') as out:
    for name, settings, data, sizes in CASES:
        out.write(f'case {name}\n'.encode())
        for key, value in settings.items():
            out.write(f'{key} {value}\n'.encode())
        out.write(b'size 20 8 10 20\n')
        data = data.encode()
        out.write(f'out {len(data)}\n'.encode() + data + b'\n')
        for cols, rows in sizes:
            out.write(f'size {cols} {rows} 10 20\n'.encode())
for name, path in FILES.items():
    print(name, path.name, hashlib.sha256(path.read_bytes()).hexdigest())
