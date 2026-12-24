#!/usr/bin/env python3
"""Exercise the bundled bridge inside a real isolated interactive Pi CLI."""
import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import socket
import struct
import subprocess
import termios
import threading
import time
import uuid
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'scripts'))
from claude_fixture import FixtureServer
from pi_fixture import command, configure, environment, MODEL, PROVIDER


def test(executable, state):
    started = time.monotonic()
    extension = Path(__file__).resolve().parents[1] / 'helper/bin/src/parts/chat/pi.js'
    navigation = Path(__file__).resolve().parent.parent / 'scripts/fixtures/pi-navigation.js'
    with FixtureServer(state, delay=0.015) as server:
        home = state / 'pi-home'
        configure(state, server.server_port, home)
        worker = threading.Thread(target=lambda: server.serve_forever(poll_interval=0.02), daemon=True)
        worker.start()
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(state / 'work')
            os.execvpe(executable, command(executable, '--extension', str(extension), '--extension', str(navigation)), environment(state, server.server_port, home))
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 120, 0, 0))
        output = bytearray()

        def pump(seconds=0.02):
            until = time.monotonic() + seconds
            while time.monotonic() < until:
                if select.select([fd], [], [], 0.01)[0]:
                    try:
                        data = os.read(fd, 65536)
                    except OSError as error:
                        if error.errno == errno.EIO:
                            return  # Linux reports EOF this way after the PTY slave exits.
                        raise
                    if not data:
                        return
                    output.extend(data)
                    if b'\x1b[6n' in data:
                        os.write(fd, b'\x1b[1;1R')

        def wait(predicate, seconds=10):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                pump()
                result = predicate()
                if result:
                    return result
            raise AssertionError('Pi bridge condition timed out; inspect terminal.log')

        def registration():
            path = state / f'pi-home/dispatch/sessions/{pid}.json'
            return json.loads(path.read_text()) if path.exists() else None

        def request(record, method, **values):
            identifier = str(uuid.uuid4())
            body = dict(id=identifier, token=record['token'], sessionId=record['sessionId'], method=method, **values)
            with socket.socket(socket.AF_UNIX) as client:
                client.settimeout(4)
                client.connect(record['socket'])
                client.sendall((json.dumps(body, ensure_ascii=False) + '\n').encode())
                result = bytearray()
                deadline = time.monotonic() + 4
                while b'\n' not in result:
                    pump()
                    if not select.select([client], [], [], 0.01)[0]:
                        assert time.monotonic() < deadline, 'Bridge response timed out'
                        continue
                    chunk = client.recv(65536)
                    assert chunk, 'Bridge closed without a response'
                    result.extend(chunk)
                    assert len(result) <= 4 * 1024 * 1024
            response = json.loads(result)
            assert response['id'] == identifier
            if response['ok']:
                assert response['sessionId'] == record['sessionId']
            return response

        class Listener(threading.Thread):
            """A subscribed connection, putting the reply together as the helper does: a state's partial message
            replaces what it has, a delta adds to it."""

            def __init__(self, record, replies=1):
                super().__init__(daemon=True)
                self.client = socket.socket(socket.AF_UNIX)
                self.client.connect(record['socket'])
                self.client.sendall((json.dumps(dict(id='listener', token=record['token'], sessionId=record['sessionId'],
                                                     method='subscribe')) + '\n').encode())
                self.blocks, self.told, self.joined, self.final = {}, [], None, None
                self.replies, self.ended, self.streamed = replies, [], set()
                self.start()

            def replace(self, state):
                message = (state.get('partial') or {}).get('message')
                if message:
                    self.blocks = {index: block.get('text', block.get('thinking', '')) for index, block in enumerate(message['content'])}

            def run(self):
                with self.client, self.client.makefile() as lines:
                    for line in lines:
                        value = json.loads(line)
                        if 'event' not in value:
                            assert value['ok'], value
                            self.replace(value['state'])
                            self.joined = sum(map(len, self.blocks.values()))
                            continue
                        event, value = value['event'], value['value']
                        if event == 'message_update':
                            self.streamed.add(value['turnId'])
                        elif event == 'message_end':
                            self.ended.append((value['entry']['id'], value['turnId']))
                        if event == 'state':
                            self.replace(value)
                        elif event == 'message_update' and value['change']['type'] in ('text_delta', 'thinking_delta'):
                            change = value['change']
                            self.told.append((time.monotonic(), len(change['delta'])))
                            self.blocks[change['contentIndex']] = self.blocks.get(change['contentIndex'], '') + change['delta']
                        elif event == 'message_end' and value['message']['role'] == 'assistant':
                            self.final = {index: block.get('text', block.get('thinking', ''))
                                          for index, block in enumerate(value['message']['content'])}
                            self.replies -= 1
                            if not self.replies:
                                return

        def state_of(record):
            response = request(record, 'state')
            assert response['ok'], response
            return response['state']

        def prompt(record, text):
            response = request(record, 'prompt', text=text)
            assert response['ok'], response

        def transcript(record):
            path = Path(record['transcriptPath'])
            return [json.loads(line) for line in path.read_text().split('\n') if line] if path.exists() else []

        def reply(record, text):
            rows = transcript(record)
            return any(row.get('message', {}).get('role') == 'assistant' and
                       text in ''.join(block.get('text', '') for block in row['message'].get('content', [])) for row in rows)

        try:
            record = wait(registration)
            initial = state_of(record)
            assert initial['sessionId'] == record['sessionId'] and not initial['busy'], initial
            assert initial['model']['provider'] == PROVIDER and initial['model']['id'] == MODEL
            invalid = dict(record, token=str(uuid.uuid4()))
            assert not request(invalid, 'prompt', text='must never run')['ok']
            invalid = dict(record, sessionId=str(uuid.uuid4()))
            assert not request(invalid, 'prompt', text='wrong conversation')['ok']
            catalog = request(record, 'models')
            assert catalog['ok'] and catalog['models'][0]['provider'] == PROVIDER, catalog
            selected = request(record, 'configure', provider=PROVIDER, model=MODEL, effort='high')
            assert selected['ok'] and selected['state']['effort'] == 'high', selected
            assert not request(record, 'configure', provider=PROVIDER, model=MODEL, effort='unsupported')['ok']
            for method in ['confirm', 'select', 'input', 'editor']:
                os.write(fd, ('/dispatch-test-question ' + method + '\r').encode())
                question = wait(lambda: state_of(record).get('uiPrompt'))
                assert question['kind'] == method, question
                assert state_of(record)['busy']
                assert not request(record, 'prompt', text='must preserve native question')['ok']
                assert not request(record, 'configure', provider=PROVIDER, model=MODEL, effort='low')['ok']
                assert not request(record, 'abort')['ok']
                os.write(fd, b'\x1b')
                wait(lambda: not state_of(record).get('uiPrompt') and not state_of(record)['busy'])
            os.write(fd, b'\x1b[200~native draft\x1b[201~')
            wait(lambda: state_of(record)['editor'] == 'native draft')
            assert not request(record, 'prompt', text='must preserve editor')['ok']
            os.write(fd, b'\x15')
            wait(lambda: not state_of(record)['editor'])
            text = 'thinking bridge\nUnicode separator: \u2028 done'
            prompt(record, text)
            streamed = wait(lambda: state_of(record).get('partial'))
            assert streamed['turnId'] != 'history', streamed
            assert streamed['user']['id'] == streamed['turnId'], streamed
            assert streamed['user']['message']['role'] == 'user', streamed
            assert text in json.dumps(streamed['user']['message'], ensure_ascii=False).replace('\\n', '\n'), streamed
            wait(lambda: not state_of(record)['busy'] and reply(record, text))
            for text in ['/new', '/model\nquoted text', '!printf DISPATCH_LITERAL_PROBE']:
                prompt(record, text)
                wait(lambda: not state_of(record)['busy'] and reply(record, text))
                assert registration()['sessionId'] == record['sessionId'], 'Literal text ran a command'
            prompt(record, 'tool bridge')
            wait(lambda: not state_of(record)['busy'] and reply(record, 'Tool result received: completed.'))
            rows = transcript(record)
            assert any(row.get('message', {}).get('role') == 'toolResult' and
                       'DISPATCH_CLAUDE_TOOL_OK' in json.dumps(row) for row in rows)
            # A fast reply reaches every listener whole and once, however it joined, in few pieces. It stays under the
            # size at which the bridge drops a connection that cannot take a message at once.
            server.delay, delay = 0.004, server.delay
            listeners = [Listener(record)]
            wait(lambda: listeners[0].joined is not None)
            prompt(record, 'thinking long ' + 'fast reply ' * 350)
            wait(lambda: listeners[0].told)
            for _ in range(5):
                pump(0.15)
                listeners.append(Listener(record))
                wait(lambda: listeners[-1].joined is not None)
                state_of(record)  # Another connection's request: the text goes to the listeners before the state.
            wait(lambda: all(listener.final for listener in listeners))
            server.delay = delay
            for number, listener in enumerate(listeners):
                assert listener.blocks == listener.final, f'listener {number}: ' + str(
                    {index: (len(listener.blocks.get(index, '')), len(text)) for index, text in listener.final.items()})
            assert sum(listener.joined > 0 for listener in listeners) >= 4, 'The listeners joined before the reply'
            told = listeners[0].told
            streamed, seconds = sum(size for _, size in told), told[-1][0] - told[0][0]
            assert len(told) < 40 * seconds + 20, f'{len(told)} pieces in {seconds:.1f} s'
            assert streamed / 32 > 4 * len(told), f'{len(told)} pieces for {streamed} characters: not a fast reply'
            bundled = dict(pieces=len(told), seconds=round(seconds, 1), characters=streamed)
            wait(lambda: not state_of(record)['busy'])
            prompt(record, 'long cancellation')
            wait(lambda: state_of(record).get('partial'))
            aborted = request(record, 'abort')
            assert aborted['ok'], aborted
            wait(lambda: not state_of(record)['busy'])
            assert request(record, 'abort')['ok'], 'Idle abort should be harmless'
            prompt(record, 'after cancellation')
            wait(lambda: not state_of(record)['busy'] and reply(record, 'after cancellation'))
            prompt(record, 'long steering source')
            wait(lambda: state_of(record).get('partial'))
            steered = request(record, 'steer', text='follow this direction now')
            assert steered['ok'], steered
            wait(lambda: reply(record, 'follow this direction now'), seconds=20)
            wait(lambda: not state_of(record)['busy'], seconds=20)
            # Sent while Pi works on a tool call, a message joins the running turn: every event names the turn's first.
            listener = Listener(record, replies=2)
            wait(lambda: listener.joined is not None)
            prompt(record, 'thinking tool joined')
            wait(lambda: state_of(record).get('partial'))
            steered = request(record, 'steer', text='sent mid-turn')
            assert steered['ok'], steered
            wait(lambda: reply(record, 'sent mid-turn'), seconds=20)
            wait(lambda: not state_of(record)['busy'], seconds=20)
            messages = [row for row in transcript(record) if row.get('type') == 'message']
            first = max(index for index, row in enumerate(messages) if 'thinking tool joined' in json.dumps(row['message'])
                        and row['message']['role'] == 'user')
            turn = messages[first:]
            assert [row['message']['role'] for row in turn] == ['user', 'assistant', 'toolResult', 'user', 'assistant'], turn
            wait(lambda: len(listener.ended) >= len(turn))
            assert listener.ended == [(row['id'], turn[0]['id']) for row in turn], listener.ended
            assert listener.streamed == {turn[0]['id']}, listener.streamed
            os.write(fd, b'/new\r')
            replacement = wait(lambda: (value if (value := registration()) and value['sessionId'] != record['sessionId'] else None))
            assert not state_of(replacement)['busy']
            assert replacement['token'] != record['token']
            assert not Path(record['socket']).exists(), 'Old bridge remained reachable after session switch'
            prompt(replacement, 'replacement session')
            wait(lambda: not state_of(replacement)['busy'] and reply(replacement, 'replacement session'))
            summary = {'seconds': time.monotonic() - started, 'fast reply': bundled,
                       'version': subprocess.check_output([executable, '--version'], text=True).strip(),
                       'checks': ['identity and token rejection', 'model catalog and effort', 'native dialog preservation', 'native draft preservation',
                                  'multiline Unicode streaming', 'literal slash and bang prompts', 'tool result', 'fast reply whole for every listener', 'abort and recovery', 'immediate steering', 'a message sent mid-turn in the running turn', 'new-session rebinding']}
            (state / 'bridge-summary.json').write_text(json.dumps(summary, indent=2) + '\n')
            print(json.dumps(summary, indent=2))
        finally:
            os.kill(pid, signal.SIGTERM)
            deadline = time.monotonic() + 2
            while not os.waitpid(pid, os.WNOHANG)[0]:
                if time.monotonic() >= deadline:
                    os.kill(pid, signal.SIGKILL)
                    os.waitpid(pid, 0)
                    break
                pump()
            os.close(fd)
            (state / 'terminal.log').write_bytes(output)
            server.shutdown()
            worker.join()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pi', default=shutil.which('pi'))
    parser.add_argument('--keep', required=True, type=Path)
    args = parser.parse_args()
    if not args.pi:
        parser.error('An existing Pi installation is required')
    if args.keep.exists() and any(args.keep.iterdir()):
        parser.error('--keep must be a new or empty directory')
    test(args.pi, args.keep.resolve())
