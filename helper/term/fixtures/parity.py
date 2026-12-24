#!/usr/bin/env python3
"""Writes parity.stream: cases for what upstream Ghostty does that the app's port did not, each a few sequences into a
new terminal (corpus.py's stream format; `case NAME` starts a terminal, `size COLUMNS ROWS 0 0` sizes it). What each
case should leave is upstream Ghostty's: `ghostty/` writes parity.expected from libghostty-vt (helper/verify.md).

Usage: python3 parity.py   (writes next to this file)"""
import base64
from pathlib import Path

E = '\x1b'
ST = E + '\\'


def osc(body, end=ST):
    return f'{E}]{body}{end}'


def b(text):
    """Base64 of text (or bytes)."""
    return base64.b64encode(text.encode() if isinstance(text, str) else text).decode()


A, B, C, D = osc('133;A'), osc('133;B'), osc('133;C'), osc('133;D')
PROMPT = A + '$ ' + B
CASES = [
    # Semantic prompts (OSC 133): marks, the pen, events.
    ('prompt cycle', (20, 5), [PROMPT, 'ls', '\r\n' + C, 'out1\r\nout2\r\n', osc('133;D;0'), PROMPT]),
    ('prompt continuation', (20, 5), [A + '> ' + B + 'one\r\n', 'two', '\r\n' + C + 'x']),
    ('prompt input to the end of the line', (20, 5), [A + '$ ' + osc('133;I') + 'abc\r\n', 'def']),
    ('prompt wraps', (8, 5), [A + 'a long prompt: ' + B + 'and long input']),
    ('prompt input wraps to the end of the line', (8, 5), [A + '$ ' + osc('133;I') + 'input that wraps\r\n', 'x']),
    ('prompt kinds', (20, 6), [osc('133;P;k=c') + 'c\r\n', osc('133;P;k=s') + 's\r\n', osc('133;P;k=r') + 'r\r\n',
                               osc('133;A;k=s') + 'a\r\n', osc('133;P;k=x') + 'x\r\n', osc('133;D')]),
    ('prompt output at the first column', (20, 5), [A + '$ \r' + C + 'out']),
    ('prompt output past the first column', (20, 5), [A + '$ ' + C + 'out']),
    ('clear at a prompt', (20, 6), ['one\r\ntwo\r\nthree\r\n' + PROMPT + 'cmd', f'{E}[H{E}[2J']),
    ('clear at a prompt with blank rows below', (20, 6), ['one\r\n' + PROMPT + f'{E}[5;1H', f'{E}[2J']),
    ('clear after output', (20, 6), [PROMPT + 'ls\r\n' + C + 'out\r\n', f'{E}[2J']),
    ('clear at a prompt on the alternate screen', (20, 6), [f'{E}[?1049h' + 'x\r\n' + PROMPT, f'{E}[2J']),
    ('clear at a continuation', (20, 6), ['one\r\n' + osc('133;P;k=s') + 'more', f'{E}[2J']),
    ('resize at a prompt', (20, 6), ['out\r\n' + A + 'line one\r\nline two ' + B + 'in'], (30, 6)),
    ('resize at a prompt the shell redraws', (20, 6), ['out\r\n' + osc('133;A;redraw=1') + 'line one\r\nline two ' + B + 'in'], (30, 6)),
    ('resize at a prompt the shell redraws, narrower', (20, 6), ['out\r\n' + osc('133;A;redraw=1') + 'line one\r\nline two ' + B + 'in'], (6, 6)),
    ('resize at a prompt the shell does not redraw', (20, 6), ['out\r\n' + osc('133;A;redraw=0') + 'p1\r\np2 ' + B + 'in'], (12, 6)),
    ('resize at a prompt redrawing its last line', (20, 6), ['out\r\n' + osc('133;A;redraw=last') + 'p1\r\np2 ' + B + 'in'], (30, 6)),
    ('resize during output', (20, 6), [PROMPT + 'ls\r\n' + C + 'out'], (30, 6)),
    ('resize at a continuation without a start', (20, 6), [osc('133;A;redraw=1') + D + '\r\n' + osc('133;P;k=s') + 'a\r\nb' + B], (25, 6)),
    ('resize at a prompt without marks', (20, 6), [osc('133;A;redraw=1') + D + f'{E}[2J' + B + 'x'], (25, 6)),
    ('resize during output the shell redraws', (20, 6), [osc('133;A;redraw=1') + '$ ' + B + 'ls\r\n' + C + 'out'], (30, 6)),
    ('command lines', (30, 5), [osc("133;C;cmdline=$'echo\\ \\'hi\\'\\n'") + osc('133;C;cmdline_url=ls%20-l%2') + osc('133;C;cmdline_url=ls%20-l')
                                + osc("133;C;cmdline='a b'") + osc('133;C;cmdline=x\\q') + osc('133;C;aid=1;cmdline=y')]),
    ('command ends', (30, 5), [osc('133;D;0') + osc('133;D;-1;err=boom') + osc('133;D;+7') + osc('133;D;abc') + osc('133;D;err=e;3')]),
    ('prompt clicks', (30, 5), [osc('133;A;cl=line'), '\r\n' + osc('133;A;click_events=1'), '\r\n' + osc('133;A;cl=m;click_events=2'),
                                '\r\n' + osc('133;A;cl=x'), '\r\n' + osc('133;A;cl=v') + osc('133;A;cl=w')]),
    ('prompt sequences that are not', (20, 5), ['ab' + osc('133;Ax') + osc('133;L;x') + osc('133;Z') + osc('133;') + osc('133')
                                                 + osc('133;Lx') + 'c' + osc('133;L') + 'd' + osc('133;N') + 'e']),
    ('prompt pen through DECSC and DECRC', (20, 5), [A + f'{E}7' + C + f'{E}8' + 'x\r\n' + B + f'{E}7' + D + f'{E}8' + 'y']),
    ('prompt pen through the alternate screen', (20, 5), [B + f'{E}[?1049h' + C + 'alt' + f'{E}[?1049l' + 'back\r\n',
                                                          f'{E}[?47h' + D + f'{E}[?47l' + 'z']),
    ('prompt marks move with rows', (20, 6), [PROMPT + '\r\n' + A + 'two\r\nthree\r\n' + D, f'{E}[2;1H{E}[L', f'{E}[1;1H{E}[2M',
                                              f'{E}[3;1H{E}[K', f'{E}[2;1H{E}[J']),
    ('prompt marks scroll into the scrollback', (20, 3), [PROMPT + '\r\n\r\n\r\n' + D + 'x\r\n\r\n'], (20, 6)),
    ('prompt pen through SGR resets and RIS', (20, 5), [A + f'{E}[1;31m' + 'a' + f'{E}[0m' + 'b' + f'{E}[m' + 'c', f'{E}c' + 'd']),
    ('cursor at a prompt elsewhere', (20, 5), [B + f'{E}[4;3H' + 'x', C + f'{E}[1;1H' + A, f'{E}[3;1H']),
    ('conemu prompt', (20, 5), ['ab' + osc('9;12') + 'c']),
    ('prompt erase in line keeps the mark', (20, 4), [A + 'abc' + f'{E}[2K' + f'{E}[1K' + f'{E}[2X']),
    ('prompt with insert and delete characters', (20, 4), [A + 'abc' + B + 'def' + f'{E}[1;3H{E}[2@' + f'{E}[3P']),
    # Replies: modes, cursor reports, sizes, device attributes, terminfo capabilities, settings.
    ('mode reports', (20, 4), [f'{E}[4$p{E}[4h{E}[4$p{E}[20$p{E}[1$p{E}[12$p{E}[2$p{E}[99$p{E}[13$p',
                                f'{E}[?117$p{E}[?5522$p{E}[?69$p{E}[?9999$p{E}[?2031$p{E}[?2033$p{E}[?7$p{E}[?1$p{E}[1;2$p']),
    ('input modes', (20, 4), [f'{E}[?1007l{E}[?1035l{E}[?5522h{E}[>1s', f'{E}[?1007$p{E}[?1035$p{E}[?5522$p', f'{E}[?1007h{E}[?1035h{E}[?5522l{E}[>0s',
                              f'{E}[?1035l{E}c', f'{E}[?1035$p']),
    ('cursor reports', (20, 6), [f'{E}[3;4H{E}[6n{E}[?6n{E}[5n', f'{E}[2;5r{E}[?6h{E}[2;3H{E}[6n{E}[?6n', f'{E}[?6l{E}[6;1;1n']),
    ('size reports', (20, 6), [f'{E}[14t{E}[16t{E}[18t{E}[19t{E}[21t{E}[22;0t{E}[23;0t{E}[19;1t{E}[18;0t', f'{E}[8;10;30t{E}[8;5t{E}[8t']),
    ('device attributes', (20, 4), [f'{E}[c{E}[0c{E}[>c{E}[>0c{E}[=c{E}[1c']),
    ('terminfo capabilities', (20, 4), [f'{E}P+q544e{ST}', f'{E}P+q436f;524742;616d{ST}', f'{E}P+q6b6378;787878;;{ST}',
                                        f'{E}P+q6B6D6F7573{ST}', f'{E}P+q61\x7f6d{ST}', f'{E}P+q{ST}']),
    ('setting reports', (20, 4), [f'{E}P$qm{ST}{E}P$qr{ST}{E}P$qs{ST}{E}P$q q{ST}{E}P$qx{ST}{E}P$qmm{ST}', f'{E}[1;4:3;38;5;100m{E}P$qm{ST}']),
    ('scheme and visibility reports', (20, 4), [f'{E}[?996n{E}[?998n', f'{E}[?2033h', f'{E}[?2031h{E}[?2033l']),
    # Colors: X11 names, intensities, OSC 4 / 5 / 10-19 / 104 / 105 / 110-119, kitty's OSC 21.
    ('palette colors', (20, 4), [osc('4;1;red') + osc('4;1;?') + osc('4;2;#abc;3;rgb:1/22/333;4;?;3;?'), osc('4;5;LightGoldenRod;5;?', '\x07'),
                                  osc('4;6; navy blue ;6;?') + osc('4;7;bogus;7;?;8;?') + osc('4;256;red;256;?;9;?') + osc('4;261;red;10;?'),
                                  osc('4;+11;red;11;?') + osc('4;;12;red;12;?') + osc('4;600;red;13;?')]),
    ('dynamic colors', (20, 4), [osc('10;?') + osc('11;?') + osc('12;?'), osc('10;#123;#456;#789;#abc;?') + osc('10;?;?;?;?'),
                                  osc('11;rgbi:0.5/0.25/1.0;?') + osc('12;rgbi:1/0/.6;?') + osc('11;rgbi:2/0/0;?'),
                                  osc('110') + osc('111;') + osc('112;;') + osc('10;?;?;?'), osc('13;red;?') + osc('113') + osc('19;?')]),
    ('palette resets', (20, 4), [osc('4;1;red;2;green;3;blue') + osc('104;1') + osc('4;1;?;2;?'), osc('104;x;2') + osc('4;2;?;3;?'),
                                  osc('4;5;red') + osc('104;256') + osc('4;5;?'), osc('104') + osc('4;3;?;5;?'), osc('4;6;red') + osc('104;;') + osc('4;6;?')]),
    ('special colors', (20, 4), [osc('5;0;red') + osc('5;0;?') + osc('105;0') + osc('105') + osc('5;9;red;?')]),
    ('kitty colors', (20, 4), [osc('21;foreground=?;background=?;cursor=?;1=?;selection_background=?'),
                                osc('21;foreground=red;cursor=#00ff00;2=blue;selection_foreground=#fff;3') + osc('21;foreground=?;cursor=?;2=?;3=?'),
                                osc('21;foreground;cursor=;2= ;=red;x=?;256=?;+4=?;4= ?') + osc('21;foreground=?;cursor=?;2=?;4=?', '\x07')]),
    ('reset forgets the palette', (20, 4), [osc('4;1;red') + osc('10;#010203') + osc('11;#040506'), f'{E}c' + osc('4;1;?') + osc('10;?') + osc('11;?')]),
    # Titles and working directories: lengths, any URL.
    ('titles', (20, 4), [osc('2;' + 'a' * 300), osc('2;' + 'b' * 1500), osc('0;' + 'c' * 2046), osc('2;' + 'd' * 2047), osc('2;' + 'e' * 2048),
                         osc('2;' + 'f' * 2049), osc('2;' + 'é' * 600), osc('2;'), osc('1;icon') + osc('2;t\x80')]),
    ('working directories', (20, 4), [osc('7;file://host/tmp'), osc('7;/plain/path'), osc('7;' + 'x' * 5000), osc('9;9;C:\\work'),
                                      osc('1337;CurrentDir=/a/b'), osc('1337;CurrentDir='), osc('7;'), osc('7')]),
    # ConEmu's OSC 9: commands Ghostty reads and does nothing with, notifications otherwise.
    ('conemu commands', (30, 4), [osc('9;1;100') + osc('9;1') + osc('9;10') + osc('9;10;2') + osc('9;10;4') + osc('9;11;note') + osc('9;11')
                                  + osc('9;2;box') + osc('9;2') + osc('9;3;tab') + osc('9;3;') + osc('9;5') + osc('9;5x') + osc('9;6;m') + osc('9;7;p')
                                  + osc('9;8;e') + osc('9;12') + osc('9;13') + osc('9;0;x') + osc('9;hello') + osc('9;') + osc('9') + osc('9;1x')]),
    ('announcements', (30, 4), ['a\x07b' + osc('2;t', '\x07') + '\x07', osc('777;notify;Title;Body') + osc('9;a note', '\x07') + osc('52;c;aGVsbG8=')
                                 + osc('52;;d29ybGQ=') + osc('52;p;?') + f'{E}[8;10;40t' + osc('7;file:///x') + osc('133;D;1'), f'{E}c' + 'x\x07']),
    # Protected cells: DECSCA, SPA/EPA, selective erase, ISO protection guarding every erase.
    ('protected cells with DECSCA', (12, 4), ['ab' + f'{E}[1"q' + 'cd' + f'{E}[0"q' + 'ef' + f'{E}[1"q' + '\u4e00' + f'{E}[2"q' + 'gh',
                                              f'{E}[1;1H{E}[K', f'{E}[?K', f'{E}[2;1H' + f'{E}[1"q' + 'ij' + f'{E}[m' + 'kl' + f'{E}[1;1H{E}[?J', f'{E}[J']),
    ('protected cells with SPA', (12, 4), ['ab' + f'{E}V' + 'cd' + f'{E}W' + 'ef\r\n' + 'gh' + f'{E}V' + 'ij', f'{E}[1;1H{E}[K', f'{E}[1;2H{E}[3X',
                                           f'{E}[2;1H{E}[2K', f'{E}[2J', f'{E}[?2J', f'{E}[1"q{E}[0"q' + f'{E}[2J']),
    ('protection through DECSC, DECSTR and the alternate screen', (12, 4), [f'{E}V{E}7{E}W' + 'a' + f'{E}8' + 'b' + f'{E}[!p' + 'c' + f'{E}[1;1H{E}[K',
                                                                            f'{E}[2;1H{E}V' + 'd' + f'{E}[?1049h' + 'e' + f'{E}[?1049l' + 'f' + f'{E}[2;1H{E}[K']),
    ('protected wide characters and selective erase', (8, 3), ['\u4e00' + f'{E}[1"q' + '\u4e8c' + f'{E}[0"q' + 'x\u4e09' + f'{E}[1;4H{E}[?1K', f'{E}[1;3H{E}[?0K',
                                                               f'{E}[2;1H' + 'abcdefgh' + f'{E}[1"q' + 'ij' + f'{E}[2;1H{E}[?J']),
    # Left and right margins (mode 69, DECSLRM), reverse wrap (45, 1045), DECCOLM (3 with 40).
    ('margins print and wrap', (12, 5), [f'{E}[?69h{E}[3;8s{E}[1;1H' + 'abcdefghijklmn', '\r\n' + 'x\u4e00\u4e8c\u4e09yz', f'{E}[5;1H' + 'PQRSTUVWXYZ', f'{E}[?69l' + 'end']),
    ('margins and DECSLRM details', (12, 5), [f'{E}[3;8s' + 'a' + f'{E}[?69h{E}[s{E}[1;2H' + 'b' + f'{E}[8;3s' + 'c' + f'{E}[2;99s' + 'd' + f'{E}[s' + 'e',
                                              f'{E}[4;9s{E}P$qs{ST}{E}[?6h{E}[1;1H' + 'f' + f'{E}[2;3H' + 'g' + f'{E}[6n' + f'{E}[?6l{E}[2;20H{E}[6n']),
    ('margins and moves', (12, 5), [f'{E}[?69h{E}[4;9s{E}[2;6H' + f'{E}[20D' + 'a' + f'{E}[20C' + 'b' + f'{E}[2;11H' + f'{E}[20C' + 'c' + f'{E}[2;2H{E}[20C' + 'd',
                                    f'{E}[3;6H\r' + 'e' + f'{E}[3;2H\r' + 'f' + f'{E}[?6h\r' + 'g' + f'{E}[?6l{E}[4;1H\t\t\t' + 'h' + f'{E}[4;11H{E}[2Z' + 'i',
                                    f'{E}[5;5H{E}[G' + 'j' + f'{E}[?6h{E}[1;1H{E}[3G' + 'k' + f'{E}[2d' + 'l' + f'{E}[2a' + 'm' + f'{E}[e' + 'n']),
    ('margins scroll', (10, 6), ['0123456789\r\n1abcdefghi\r\n2ABCDEFGHI\r\n3jklmnopqr\r\n4JKLMNOPQR\r\n5stuvwxyz!' + f'{E}[?69h{E}[3;7s{E}[2;5r',
                                 f'{E}[5;4H\n', f'{E}[2;4H{E}M', f'{E}S', f'{E}[2T', f'{E}[3;3H{E}[L', f'{E}[3;3H{E}[2M', f'{E}[3;1H{E}[L{E}[1;1H{E}D']),
    ('margins scroll wide characters', (10, 4), ['\u4e00\u4e8c\u4e09\u56db\u4e94\r\n' + 'ab\u4e00\u4e8ccd' + f'{E}[?69h{E}[2;5s{E}[1;3r{E}[1;3H{E}[L', f'{E}[1;3H{E}[M']),
    ('margins insert and delete characters', (12, 4), ['abcdefghijkl\r\n' + 'abcdefghijkl' + f'{E}[?69h{E}[3;8s{E}[1;4H{E}[2@', f'{E}[2;4H{E}[2P', f'{E}[2;1H{E}[3P',
                                                         f'{E}[1;10H{E}[@', f'{E}[3;1H' + 'ab\u4e00\u4e8cef' + f'{E}[3;4H{E}[@']),
    ('margins and the scrollback', (10, 4), ['a\r\nb\r\nc\r\nd' + f'{E}[?69h{E}[2;9s{E}[4;5H\n\n', f'{E}[1;1H' + 'x' + f'{E}[4;1H\n']),
    ('margins and a prompt', (10, 4), [f'{E}[?69h{E}[3;8s{E}[1;5H' + osc('133;A') + 'p' + f'{E}[2;1H' + osc('133;A') + 'q']),
    ('reverse wrap', (6, 4), ['abcdefghij' + f'{E}[?45h' + '\b\b\b\b\b\b\bX', f'{E}[1;1H\bY' + f'{E}[3;1Hk\r\nl' + f'{E}[4;1H\b\bZ', f'{E}[?45l{E}[2;1H\b\b\bW']),
    ('reverse wrap extended', (6, 4), ['abcdefghij' + f'{E}[?1045h' + f'{E}[1;1H\b\bX', f'{E}[3;1H\b\b\bY', f'{E}[2;3r{E}[2;1H\b\bZ', f'{E}[?7l{E}[2;1H\b' + 'V']),
    ('reverse wrap with a pending wrap', (6, 3), [f'{E}[?45h' + 'abcdef\bX', f'{E}[2;1H' + 'ghijkl' + f'{E}[3D' + 'Y']),
    ('132 columns', (20, 4), ['abc' + f'{E}[?3h' + 'x', f'{E}[?40h{E}[?3h' + 'y', f'{E}[?3$p{E}[18t', f'{E}[?3l' + 'z' + f'{E}[18t', f'{E}[?40l{E}[?3h' + 'w']),
    # Kitty's drag and drop (OSC 72): what a program's commands get back (drags and drops come from the viewer).
    ('drop target replies', (20, 4), [osc('72;t=q'), osc('72;t=q:i=5', '\x07'), osc('72;t=a:i=3;text/plain text/uri-list') + osc('72;t=r:x=1'),
                                      osc('72;t=r:x=1:y=2') + osc('72;t=r:Y=2:x=1') + osc('72;t=r:o=1'), osc('72;t=o:x=1') + osc('72;t=o:o=3;text/plain'),
                                      osc('72;t=P:x=-1:i=9') + osc('72;t=p'), osc('72;t=a:zz=1') + osc('72;x=1') + osc('72;t=m:o=1;text/plain'), osc('72;t=A') + osc('72;t=r:x=1')]),
    ('drop target chunks', (20, 4), [osc('72;t=a:i=4:m=1;text/pla'), osc('72;t=q:m=0;in') + osc('72;t=q'), osc('72;t=a:m=1;a') + E + 'c' + osc('72;t=q')]),
    # Clipboards: OSC 52 (kinds, base64 rules), iTerm2's Copy, kitty's OSC 5522 writes and reads.
    ('clipboard writes', (20, 4), [osc('52;c;aGVsbG8=') + osc('52;;d29ybGQ') + osc('52;s;aGk') + osc('52;p;aGl=') + osc('52;0;YWJj', '\x07'),
                                   osc('52;c;') + osc('52;c;a') + osc('52;c;aGVs bG8=') + osc('52;c;aGVsbG8') + osc('52;c;aGVsbG8==') + osc('52;c;!!!!'),
                                   osc('52;cc;aGk=') + osc('52;x') + osc('52;c') + osc('1337;Copy=:aGk=') + osc('1337;Copy=:?') + osc('1337;Copy=:')]),
    ('clipboard reads', (20, 4), [osc('52;c;?') + osc('52;p;?', '\x07') + osc('52;;?') + osc('52;s;?')]),
    ('kitty clipboard write', (20, 4), [osc('5522;type=write:id=w1'), osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGVsbG8g'),
                                        osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;d29ybGQ='), osc(f'5522;type=wdata:mime=dGV4dC9odG1s;PGI+eDwvYj4='),
                                        osc(f'5522;type=walias:mime=dGV4dC9wbGFpbg==;VVRGOF9TVFJJTkcgU1RSSU5H'), osc('5522;type=wdata:id=other', '\x07')]),
    ('kitty clipboard write chunks', (20, 4), [osc('5522;type=write:loc=primary:id=a b!'), osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGVs'),
                                               osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;bG8gd29y'), osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;bGQ='),
                                               osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;IQ=='), osc('5522;type=wdata')]),
    ('kitty clipboard write errors', (20, 4), [osc('5522;type=write') + osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGV') + osc(f'5522;type=wdata:mime=YS9i;aGk='),
                                               osc('5522;type=write:id=x') + osc(f'5522;type=wdata:mime=dGV4dC9wbGFpbg==;a!b='),
                                               osc('5522;type=write') + osc('5522;type=walias;' + b('x')), osc('5522;type=write') + osc(f'5522;type=walias:mime=YS9i;!!'),
                                               osc('5522;type=write') + osc('5522;type=wdata:mime=@@@@;aGk='), osc(f'5522;type=wdata:mime=dA==;aGk=') + osc('5522;type=wdata'),
                                               osc('5522;type=write') + osc(f'5522;type=wdata:mime=dA==;aGk=') + osc('5522;type=write') + osc('5522;type=wdata'),
                                               osc('5522;type=write') + osc(f'5522;type=wdata:mime=dA==;aGk=:x') + osc('5522;type=wdata'),
                                               osc('5522;type=bogus') + osc('5522;type=write:noequals') + osc('5522;') + osc('5522')]),
    ('kitty clipboard reads', (20, 4), [osc('5522;type=read;' + b('text/plain')) + osc('5522;type=read:loc=primary:id=r1;' + b('. text/plain image/png')),
                                        osc('5522;type=read:name=' + b('prog') + ':pw=' + b('secret') + ';' + b('a b c d e f')) + osc('5522;type=read;!!') + osc('5522;type=read;' + b(b'\xff'))]),
    # Pointer shapes, progress, program status.
    ('pointer shapes', (20, 4), [osc('22;pointer'), osc('22;hand1'), osc('22;bogus'), osc('22;'), osc('22;zoom-out') + osc('22'), f'{E}c']),
    ('progress', (20, 4), [osc('9;4;1;50'), osc('9;4;1'), osc('9;4;1;'), osc('9;4;1;150'), osc('9;4;2;7'), osc('9;4;2'), osc('9;4;3;9'),
                           osc('9;4;4;12'), osc('9;4;1;x'), osc('9;4;0;5'), osc('9;4;5'), osc('9;4;1;1') + f'{E}c']),
    ('program status', (30, 4), [osc('7501;?') + osc('7501;?', '\x07'),
                                 osc('7501;state=working:app=cargo:progress=40:title=QnVpbGQ=:msg=Q29tcGlsaW5nIGEgY3JhdGU='),
                                 osc('7501;state=blocked:id=deploy:kind=permission:progress=101') + osc('7501;state=done:id=deploy/us-east:app=deploy'),
                                 osc('7501;state=error:id=x/y:kind=auth:progress=5') + osc('7501;state=idle:id=deploy/us-west'),
                                 osc('7501;state=clear:id=deploy'), osc('7501;state=bogus') + osc('7501;app=a') + osc('7501;state=done:id=a//b')
                                 + osc('7501;state=done:id=' + 'a' * 33) + osc('7501;state=done:title=!!') + osc('7501;state=done:msg=Cg==')
                                 + osc('7501;state=done:averyveryverylongkey=1') + osc('7501;state=working:title=QQ:id=q:future=1:oops'),
                                 osc('7501; state = blocked : id = w : kind = question : progress = 7 ') + osc('7501;state=done:id=z:app=a?:app=b'),
                                 osc('133;A') + '$ ', osc('7501;state=clear'), osc('7501;state=working') + f'{E}c']),
    ('commands cut by CAN and SUB', (30, 4), [f'{E}]2;title\x18x{E}]2;other\x1ay{E}]9;note\x18' + osc('2;kept')]),
    ('kitty and context commands', (30, 4), [osc('66;s=2;big') + osc('99;i=1;hello') + osc('3008;start=abc;type=shell') + 'x']),
    # Soft reset, alignment test, status line, line feed mode.
    ('soft reset', (10, 4), ['abc' + f'{E}[2;3r{E}[?6h{E}[?7l{E}[4h{E}[?1h{E}[?25l{E}[1;31m{E}[5 q' + osc('4;1;red') + f'{E}7' + f'{E}[!p',
                              f'{E}[4;1Hx{E}[1;8Habcde{E}8y' + osc('4;1;?')]),
    ('soft reset keeps the prompt pen', (20, 4), [A + f'{E}[!p' + 'x']),
    ('alignment test', (8, 4), [f'{E}[2;3r{E}[?6h{E}[41;32;1;4m{E}[3;3Hx{E}#8', 'y']),
    ('status line', (20, 4), ['ab' + f'{E}[1$}}' + 'cd\u4e00' + f'{E}[0$}}' + 'ef' + f'{E}[2$}}' + 'gh']),
    ('line feed mode', (20, 4), ['ab' + f'{E}[20h' + '\ncd\x0bef\x0cgh' + f'{E}[20l' + '\nij']),
]


out = bytearray()
for name, size, pieces, *resize in CASES:
    out += f'case {name}\nsize {size[0]} {size[1]} 0 0\n'.encode()
    for piece in pieces:
        data = piece.encode()
        out += f'out {len(data)}\n'.encode() + data + b'\n'
    for cols, rows in resize:
        out += f'size {cols} {rows} 0 0\n'.encode()
(Path(__file__).resolve().parent / 'parity.stream').write_bytes(out)
