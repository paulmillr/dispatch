#!/usr/bin/env python3
"""Writes a .stream (corpus.py's format) of a command run in a pty: the pty's size, then every read of its output as one
`out` record (as a terminal gets it: the tty turns \\n into \\r\\n), up to LIMIT bytes. The first record names the command
(`command WORD...`, paths relative to the Dispatch tree); readers skip it.

Usage: python3 pty.py OUT COLUMNS ROWS LIMIT COMMAND...   (run from the Dispatch tree's root)"""
import fcntl, os, struct, subprocess, sys, termios

out, cols, rows, limit, command = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4]), sys.argv[5:]
master, slave = os.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
env = {'PATH': '/usr/bin:/bin', 'TERM': 'xterm-256color', 'LANG': 'C.UTF-8'}
process = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, env=env, start_new_session=True)
os.close(slave)
data, sent = bytearray(f"command {' '.join(command)}\nsize {cols} {rows} 0 0\n".encode()), 0
while sent < limit:
    try:
        chunk = os.read(master, 65536)
    except OSError:
        break
    if not chunk:
        break
    chunk = chunk[:limit - sent]
    data += f'out {len(chunk)}\n'.encode() + chunk + b'\n'
    sent += len(chunk)
if process.poll() is None:
    process.kill()
process.wait()
open(out, 'wb').write(bytes(data))
