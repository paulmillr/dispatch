#!/usr/bin/env python3
"""Capture Herdr API and observer traffic from a private server."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import queue
import selectors
import socket
import subprocess
import threading
import time
import base64

parser = argparse.ArgumentParser()
parser.add_argument('--dry-run', action='store_true')
parser.add_argument('--binary', required=True, type=Path)
parser.add_argument('--directory', required=True, type=Path)
parser.add_argument('--cols', type=int, default=17)
parser.add_argument('--rows', type=int, default=9)
parser.add_argument('--modes', action='store_true')
parser.add_argument('--observer', type=Path)
parser.add_argument('--baseline', action='store_true')
parser.add_argument('--fingerprint', action='store_true')
args = parser.parse_args()
binary = args.binary.resolve()
observer = args.observer.resolve() if args.observer else None
assert 0 < args.cols <= 65535 and 0 < args.rows <= 65535
config = '[update]\nversion_check=false\nmanifest_check=false\n[terminal]\ndefault_shell="/bin/cat"\nshell_mode="non_login"\nnew_cwd="/"\n[server]\nheadless_cols=100\nheadless_rows=30\n'
if args.dry_run:
    print('Launch owned Herdr server with explicit private config, updates disabled, cat panes at /.')
    print(config)
    print('JSON api.sock; native api-client.sock; observing CLI through tap.sock; record all real exchanges.')
    print('Check snapshot layout before/after observation; send text through public API; terminate only started children.')
    if args.modes:
        print('Use a real program that emits input-mode changes and ON/OFF markers; capture every native frame and public pane read.')
    if args.fingerprint:
        print('Record handshake identity and before/after layout equality as separate facts; strict observer neutrality remains the default test.')
    raise SystemExit(0)

directory = args.directory.resolve() / ('herdr-' + str(os.getpid()))
directory.mkdir(parents=True)
(directory / 'tmp').mkdir()
if args.modes:
    program = directory / 'program.py'
    program.write_text('''#!/usr/bin/python3
import os
import sys
import termios
state = termios.tcgetattr(0)
state[3] &= ~termios.ECHO
termios.tcsetattr(0, termios.TCSANOW, state)
os.write(1, b'READY\\r\\n')
for line in sys.stdin.buffer:
    on = line.strip() == b'on'
    end = b'h' if on else b'l'
    data = b''.join(b'\\x1b[?' + mode + end for mode in [b'1004', b'2004', b'1000', b'1006', b'1'])
    data += b'\\x1b=' if on else b'\\x1b>'
    data += b'ON\\r\\n' if on else b'OFF\\r\\n'
    os.write(1, data)
    with open(EMITTED, 'ab') as output:
        output.write(data)
'''.replace('EMITTED', repr(str(directory / 'emitted.bin'))))
    program.chmod(0o700)
    config = config.replace('default_shell="/bin/cat"', 'default_shell=' + json.dumps(str(program)))
(directory / 'config.toml').write_text(config)
os.chdir(directory)
environment = {'PATH': '/usr/bin:/bin', 'TERM': 'xterm-256color', 'LANG': 'C.UTF-8', 'LC_ALL': 'C.UTF-8', 'TZ': 'UTC', 'TMPDIR': str(directory / 'tmp'), 'HERDR_CONFIG_PATH': str(directory / 'config.toml'), 'HERDR_SOCKET_PATH': 'api.sock', 'XDG_CONFIG_HOME': str(directory / 'config'), 'XDG_STATE_HOME': str(directory / 'state'), 'XDG_DATA_HOME': str(directory / 'data'), 'XDG_CACHE_HOME': str(directory / 'cache')}
capture = (directory / 'herdr-observe.lines').open('wb')
lock, stop, failures = threading.Lock(), threading.Event(), queue.Queue()
counts = [0]
handshakes = []
listener = socket.socket(socket.AF_UNIX)
listener.bind('tap.sock')
listener.listen(1)
listener.settimeout(15)
serverlog = (directory / 'server.log').open('wb')
server = subprocess.Popen([str(binary), 'server'], env=environment, stdout=serverlog, stderr=subprocess.STDOUT)
client = None
thread = None

def record(direction, channel, line):
    with lock:
        if direction == 'out' and channel == 'native':
            handshakes.append(line)
        capture.write(f'{direction} {channel} {len(line)}\n'.encode() + line + b'\n')
        capture.flush()
        counts[0] += 1

def exact(connection, size):
    result = bytearray()
    for _ in range(size):
        if len(result) == size:
            break
        block = connection.recv(size - len(result))
        assert block, 'native connection closed before its complete reply'
        result.extend(block)
    assert len(result) == size
    return bytes(result)

def api(method, params):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(5)
        connection.connect('api.sock')
        line = json.dumps({'id': method, 'method': method, 'params': params}, separators=(',', ':')).encode()
        record('out', 'control', line)
        connection.sendall(line + b'\n')
        response = connection.makefile('rb').readline().rstrip(b'\n')
        record('in', 'control', response)
        value = json.loads(response)
        assert 'error' not in value, value
        return value['result']

def bridge():
    peers = []
    selector = selectors.DefaultSelector()
    try:
        incoming, _ = listener.accept()
        outgoing = socket.socket(socket.AF_UNIX)
        outgoing.connect('api-client.sock')
        peers = [incoming, outgoing]
        selector.register(incoming, selectors.EVENT_READ, (outgoing, 'out'))
        selector.register(outgoing, selectors.EVENT_READ, (incoming, 'in'))
        pending = {incoming: b'', outgoing: b''}
        for _ in range(10000):
            if stop.is_set():
                return
            for key, _ in selector.select(0.1):
                block = key.fileobj.recv(65536)
                if not block:
                    return
                target, direction = key.data
                target.sendall(block)
                pending[key.fileobj] += block
                for _ in range(len(pending[key.fileobj])):
                    data = pending[key.fileobj]
                    if len(data) < 4:
                        break
                    size = int.from_bytes(data[:4], 'little')
                    assert size <= 2 * 1024 * 1024, 'unexpected oversized native frame'
                    if len(data) < size + 4:
                        break
                    record(direction, 'native', data[:size + 4])
                    pending[key.fileobj] = data[size + 4:]
        raise RuntimeError('native recorder exceeded progress bound')
    except Exception as error:
        failures.put(error)
    finally:
        selector.close()
        for peer in peers:
            peer.close()

try:
    snapshot = None
    for _ in range(100):
        if server.poll() is not None:
            raise RuntimeError('Herdr server exited: ' + (directory / 'server.log').read_text(errors='replace')[-2000:])
        try:
            snapshot = api('session.snapshot', {})['snapshot']
            break
        except (ConnectionRefusedError, FileNotFoundError):
            pass
        time.sleep(0.1)
    assert snapshot is not None, 'Herdr API did not start'
    assert not snapshot['workspaces'], 'new isolated server was not empty'
    api('workspace.create', {'cwd': '/', 'focus': True, 'label': 'fixture'})
    snapshot = api('session.snapshot', {})['snapshot']
    assert snapshot['panes'], 'workspace creation did not publish a pane'
    pane = snapshot['panes'][0]
    if args.baseline:
        initial = snapshot['layouts']
        for step in range(1000):
            candidate = api('session.snapshot', {})['snapshot']
            if candidate['layouts'] != initial:
                print('PRE-NATIVE geometry change after snapshot request', step + 1, flush=True)
                print(json.dumps({'before': initial, 'after': candidate['layouts']}, sort_keys=True), flush=True)
                snapshot = candidate
                break
        else:
            print('No geometry-change witness in bounded snapshot-only pre-native requests', flush=True)
    thread = threading.Thread(target=bridge)
    thread.start()
    observed = dict(environment)
    observed.pop('HERDR_SOCKET_PATH')
    observed['HERDR_CLIENT_SOCKET_PATH'] = 'tap.sock'
    command = [str(observer), 'tap.sock', pane['terminal_id'], str(args.cols), str(args.rows)] if observer else [str(binary), 'terminal', 'session', 'observe', pane['terminal_id'], '--cols', str(args.cols), '--rows', str(args.rows)]
    client = subprocess.Popen(command, env=observed, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    selector = selectors.DefaultSelector()
    selector.register(client.stdout, selectors.EVENT_READ)
    frames, pending = [], b''
    def frame():
        global pending
        deadline = time.monotonic() + 10
        for _ in range(1000):
            if b'\n' not in pending:
                assert selector.select(max(0, deadline - time.monotonic())), 'observer frame timed out'
                block = os.read(client.stdout.fileno(), 65536)
                assert block, 'observer ended: ' + client.stderr.read().decode(errors='replace')
                pending += block
                continue
            line, pending = pending.split(b'\n', 1)
            value = json.loads(line)
            if isinstance(value.get('bytes'), list):
                value['bytes'] = base64.b64encode(bytes(value['bytes'])).decode()
                line = json.dumps(value, separators=(',', ':')).encode()
            record('in', 'render', line)
            if value.get('type') == 'terminal.frame':
                frames.append(value)
                return value
        raise RuntimeError('observer frame progress bound')
    first = frame()
    after = api('session.snapshot', {})['snapshot']
    equal = after['layouts'] == snapshot['layouts']
    if not args.fingerprint:
        assert equal, 'server layout changed during the observation interval'
    api('pane.send_text', {'pane_id': pane['pane_id'], 'text': 'recorded\n'})
    second = frame()
    assert second['seq'] > first['seq']
    updated = api('session.snapshot', {})['snapshot']
    revision = next(item['revision'] for item in updated['panes'] if item['pane_id'] == pane['pane_id'])
    read = api('pane.read', {'pane_id': pane['pane_id'], 'source': 'visible', 'format': 'ansi', 'strip_ansi': False})
    modes = []
    if args.modes:
        for desired, marker in [('on', b'ON'), ('off', b'OFF')]:
            api('pane.send_text', {'pane_id': pane['pane_id'], 'text': desired + '\n'})
            for _ in range(100):
                current = frame()
                if marker in base64.b64decode(current['bytes']):
                    break
            else:
                raise RuntimeError('mode marker did not reach observer')
            modes.append({'desired': desired, 'frame': current, 'read': api('pane.read', {'pane_id': pane['pane_id'], 'source': 'visible', 'format': 'ansi', 'strip_ansi': False}), 'pane': api('pane.get', {'pane_id': pane['pane_id']})})
        final = api('session.snapshot', {})['snapshot']
        assert final['layouts'] == snapshot['layouts'], 'mode observation changed the server layout'
        # Send the real CLI Hello with only its offered version changed, and retain the server's actual rejection.
        hello = bytearray(handshakes[0])
        assert hello[4:6] == bytes([0, 22]), 'recorded Hello no longer has a single-byte version at this position'
        hello[5] = 23
        with socket.socket(socket.AF_UNIX) as rejected:
            rejected.settimeout(5)
            rejected.connect('api-client.sock')
            record('out', 'rejected', hello)
            rejected.sendall(hello)
            prefix = exact(rejected, 4)
            size = int.from_bytes(prefix, 'little')
            assert 0 < size <= 2 * 1024 * 1024
            record('in', 'rejected', prefix + exact(rejected, size))
    (directory / 'summary.json').write_text(json.dumps({'protocol': snapshot['protocol'], 'layout_equal': equal, 'before_revision': pane['revision'], 'after_revision': revision, 'first': first, 'second': second, 'read': read, 'modes': modes}, indent=2))
    selector.close()
    assert failures.empty(), list(failures.queue)
finally:
    if client and client.poll() is None:
        client.terminate()
        client.wait(timeout=10)
    stop.set()
    listener.close()
    if thread:
        thread.join(timeout=10)
        assert not thread.is_alive(), 'native proxy did not end'
    if server.poll() is None:
        server.terminate()
        server.wait(timeout=10)
    serverlog.close()
    capture.close()

version = subprocess.check_output([str(binary), '--version'], env=environment, text=True).strip()
output = directory / 'herdr-observe.lines'
provenance = f'# Observer recording\n\n- Producer: {version}\n- Protocol: {snapshot["protocol"]}\n- Binary SHA-256: `{hashlib.sha256(binary.read_bytes()).hexdigest()}`\n- Recorder SHA-256: `{hashlib.sha256(Path(__file__).read_bytes()).hexdigest()}`\n- Fixture SHA-256: `{hashlib.sha256(output.read_bytes()).hexdigest()}`\n- {counts[0]} real JSON/native/render exchanges; native frames retain their u32LE prefix.\n- Observing at {args.cols}x{args.rows}; before/after snapshot layout equality: {equal}. Keys used the public pane.send_text API.\n- Observer: {"Rust mux observer probe (not the independent CLI render oracle)" if args.observer else "Herdr CLI"}.\n'
(directory / 'PROVENANCE.md').write_text(provenance)
print('fixture', output)
print(provenance)
