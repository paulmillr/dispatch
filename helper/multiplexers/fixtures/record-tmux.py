#!/usr/bin/env python3
"""Capture a private tmux control conversation, including native window-group metadata."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import time
import uuid

parser = argparse.ArgumentParser()
parser.add_argument('--dry-run', action='store_true')
parser.add_argument('--directory', type=Path, required=True)
args = parser.parse_args()
binary = shutil.which('tmux')
assert binary, 'tmux is required'
groups = [str(uuid.uuid4()).upper() for _ in range(2)]
def affinity(target, group, name, order):
    value = {'version': 1, 'group': groups[group], 'name': name, 'order': order, 'usesDirectoryName': False}
    return f'set-option -w -t {target} @dispatch-window ' + json.dumps(json.dumps(value, separators=(',', ':')))
metadata = 'list-windows -F "#{window_id}|#{@dispatch-window}"'
snapshot = [
    'list-windows -F "#{window_id}|#{window_active}|#{pane_id}|#{window_raw_flags}|#{automatic-rename}|#{window_layout}|#{window_visible_layout}|#{window_name}"',
    'list-panes -s -F "#{pane_id}|#{pane_active}|#{pane_tty}|#{pane_current_command}|#{pane_current_path}|#{pane_title}"',
    'display-message -p "#{session_id}|#{window_id}|#{pane_id}|#{session_name}"',
]
commands = [
    'select-pane -t %0 -T "one"',
    *snapshot,
    'new-window -P -F "#{window_id}|#{pane_id}" -t "$0" -c / "exec cat"',
    'select-pane -t %1 -T "two"',
    'split-window -h -P -F "#{window_id}|#{pane_id}" -t %1 -c / "exec cat"',
    'select-pane -t %2 -T "three"',
    affinity('@0', 0, 'Alpha', 1),
    affinity('@1', 1, 'Beta', 0),
    'new-window -d -P -F "#{window_id}|#{pane_id}" -t "$0" -c / "exec cat"',
    'select-pane -t %3 -T "four"',
    affinity('@2', 0, 'Alpha', 0),
    metadata,
    *snapshot,
    'join-pane -d -h -l 20 -s %3 -t %2',
    *snapshot,
    'break-pane -d -s %3 -t "$0:" -n "moved"',
    affinity('%3', 0, 'Alpha', 0),
    metadata,
    *snapshot,
    affinity('@1', 0, 'Alpha', 2),
    affinity('@0', 0, 'Alpha', 0),
    affinity('@3', 0, 'Alpha', 1),
    metadata,
    *snapshot,
    'rename-window -t @1 "renamed"',
    'select-window -t @1',
    'select-pane -t %2',
    'resize-pane -t %2 -x 25',
    'resize-pane -Z -t %2',
    'resize-pane -Z -t %2',
    'send-keys -H -t %2 61 62 0d',
    'send-keys -l -t %2 -- "literal €"',
    'send-keys -t %2 Enter',
    'send-keys -H -t %2 00',
    'rotate-window -t @1',
    'swap-pane -s %1 -t %2',
    'refresh-client -A "%2:pause"',
    'refresh-client -A "%2:continue"',
    'show-options -gv prefix',
    'show-options -gv repeat-time',
    'list-keys -T prefix',
    *snapshot,
    'kill-pane -t %999 ; rename-window -t @1 "skipped"',
    'kill-window -t @3',
    'kill-window -t @1',
    'list-windows -F "#{window_id}|#{window_active}|#{pane_id}|#{window_raw_flags}|#{automatic-rename}|#{window_layout}|#{window_visible_layout}|#{window_name}"',
    'kill-session -t "$0"',
]
launch = [binary, '-S', 'record.sock', '-f', '/dev/null', '-C', 'new-session', '-s', 'fixture', '-x', '100', '-y', '30', '-c', '/', 'exec cat']
if args.dry_run:
    print('LAUNCH', launch)
    for command in commands:
        print('WRITE owned control client:', command)
    raise SystemExit(0)

directory = args.directory.resolve() / ('tmux-' + str(os.getpid()))
directory.mkdir(parents=True)
(directory / 'tmp').mkdir()
output = directory / 'tmux-commands.lines'
environment = {'PATH': '/usr/bin:/bin', 'LANG': 'C.UTF-8', 'LC_ALL': 'C.UTF-8', 'TZ': 'UTC', 'TERM': 'xterm-256color', 'TMPDIR': str(directory / 'tmp')}
process = subprocess.Popen(launch, cwd=directory, env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
selector = selectors.DefaultSelector()
selector.register(process.stdout, selectors.EVENT_READ)
pending = b''
records = 0
errors = []
current = None
with output.open('wb') as capture:
    def record(direction, line):
        global records
        capture.write(f'{direction} control {len(line)}\n'.encode() + line + b'\n')
        capture.flush()
        records += 1
        if line.startswith(b'%error '):
            errors.append(current)

    def reply():
        global pending
        deadline = time.monotonic() + 10
        for _ in range(10000):
            if b'\n' not in pending:
                assert selector.select(max(0, deadline - time.monotonic())), 'control reply timed out'
                block = os.read(process.stdout.fileno(), 65536)
                if not block:
                    raise RuntimeError('control ended before reply: ' + process.stderr.read().decode(errors='replace'))
                pending += block
            line, pending = pending.split(b'\n', 1)
            record('in', line)
            if line.startswith((b'%end ', b'%error ')):
                return
        raise RuntimeError('control reply exceeded recorder bound')

    try:
        reply()
        for command in commands:
            current = command
            line = command.encode()
            record('out', line)
            process.stdin.write(line + b'\n')
            process.stdin.flush()
            reply()
        process.stdin.close()
        for line in (pending + process.stdout.read()).splitlines():
            record('in', line)
        status = process.wait(timeout=10)
        diagnostic = process.stderr.read()
        assert errors == ['kill-pane -t %999 ; rename-window -t @1 "skipped"'], errors
        # tmux remembers any command error in the control client's eventual exit status.
        assert status == 1 and not diagnostic, (status, diagnostic)
    finally:
        selector.close()
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=10)
        # This socket was created in our fresh directory; failure cleanup reaches only our server.
        subprocess.run([binary, '-S', 'record.sock', 'kill-server'], cwd=directory, env=environment, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)

version = subprocess.check_output([binary, '-V'], text=True).strip()
provenance = directory / 'PROVENANCE.md'
provenance.write_text(f'# Control command recording\n\n- Producer: {version}\n- Binary SHA-256: `{hashlib.sha256(Path(binary).read_bytes()).hexdigest()}`\n- Recorder SHA-256: `{hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}`\n- Fixture SHA-256: `{hashlib.sha256(output.read_bytes()).hexdigest()}`\n- {records} recorded input/output lines from a private server and cat panes at /.\n- Includes window-group creation/order/moves, break/join, layout/zoom, native commands, raw/literal/named keys, pause/continue, prefix table, and a failed command-list member followed by successful calls.\n')
print('fixture', output, 'records', records)
print(provenance.read_text())
