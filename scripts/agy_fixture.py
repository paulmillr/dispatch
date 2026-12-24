#!/usr/bin/env python3
"""Deterministic localhost Gemini API for real Antigravity CLI (agy) integration tests.

Standard library only; no model, Google account, real credentials, or upstream
requests. The same server is agy's HTTP(S) proxy and refuses every tunnel, so
agy's updater, telemetry and downloads never leave the machine.
"""
import argparse
import json
import math
import os
from pathlib import Path
import re
import select
import shlex
import shutil
import signal
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit
from urllib.request import ProxyHandler, build_opener
from fixture_barriers import FixtureBarriers, BarrierCancelled, interrupt_fixture, write_json

API_KEY = 'dispatch-local-fixture'
MODEL = 'gemini-3.1-pro-preview'  # agy picks the model; this only answers model listings.
MARKER = '.dispatch-agy-fixture'
MAX_BODY = 4 * 1024 * 1024
MAX_LOG = 64 * 1024 * 1024
TOOL_COMMAND = 'echo fixture-tool-ran'
# A command that runs a while once allowed: a message sent meanwhile finds the shell, not a turn's footer.
SLOW_COMMAND = 'sleep 8; echo fixture-slow-tool-ran'
WRITTEN_FILE = 'fixture-written.txt'
# `background task`: a command still running long after its WaitMsBeforeAsync (500 ms), numbered per launch.
BACKGROUND_COMMAND = 'sleep 90; echo fixture-background-'
# Where `launch --untrusted` starts agy: beside the trusted work folder, never listed in trustedWorkspaces.
UNTRUSTED = 'untrusted'
# agy retries an empty model reply at once, forever (about 200 calls a second).
# After this many empty replies to one prompt the fixture answers normally.
EMPTY_CAP = 20
SLOW_TICKS = 30
# What the `subagent` scenario's parent asks its subagent (agy 1.6.1 `invoke_subagent`): the child's own requests carry
# it in a system message instead of a <USER_REQUEST>, and it works for this many one-second ticks.
SUBAGENT_TASK = 'FIXTURE_SUBAGENT_TASK: look around and report'
SUBAGENT_TICKS = 12
SETTINGS = Path('.gemini') / 'antigravity-cli' / 'settings.json'
# What a new profile starts on: agy's own default changes with its releases (1.6.2: Gemini 4 Neon, high).
FIRST_MODEL = 'Gemini 3.1 Pro (Low)'
ONBOARDING = Path('.gemini') / 'antigravity-cli' / 'cache' / 'onboarding.json'
# Copied from the caller; everything else (credentials, proxies, GOOGLE_*, the
# caller's HOME and TMPDIR) is left out.
PASSED = ('PATH', 'TERM', 'COLORTERM', 'TERM_PROGRAM', 'TERM_PROGRAM_VERSION', 'LANG', 'USER', 'LOGNAME',
          'SHELL', 'TMUX', 'TMUX_PANE')


def prepare(state):
    state = Path(state).resolve()
    marker = state / MARKER
    if state.exists() and any(state.iterdir()) and not marker.is_file():
        raise ValueError(f'Refusing to overwrite a non-fixture directory: {state}')
    state.mkdir(parents=True, exist_ok=True, mode=0o700)
    state.chmod(0o700)
    marker.touch()
    for name in ('agy-home', 'work', 'offline-bin', 'tmp'):
        (state / name).mkdir(exist_ok=True, mode=0o700)
    ssh = state / 'offline-bin' / 'ssh'
    ssh.write_text('#!/bin/sh\nexit 1\n')
    ssh.chmod(0o700)
    return state


def read_json(path):
    """A file agy would silently ignore (and then fall back to Google sign-in) is an error here."""
    try:
        value = json.loads(path.read_text())
    except FileNotFoundError:
        return {}
    except ValueError as error:
        raise ValueError(f'{path} is not valid JSON ({error}); agy would fall back to Google sign-in') from None
    if not isinstance(value, dict):
        raise ValueError(f'{path} must hold a JSON object')
    return value


def write_private(path, value):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    staged = path.with_name('.' + path.name + '.fixture')
    staged.write_text(json.dumps(value, indent=2) + '\n')
    staged.chmod(0o600)
    staged.replace(path)


def works(state):
    """The work folder as written and as resolved (both when they differ)."""
    written, resolved = str(Path(os.path.abspath(state)) / 'work'), str(Path(state).resolve() / 'work')
    return [written] if written == resolved else [written, resolved]


def configure(state, home):
    """Seed account-free Gemini mode, a first model, finished onboarding and a trusted work directory.

    Keeps anything else already in the profile (for example hooks Dispatch
    installed) and rewrites a file only when a value is missing.
    """
    settings = home / SETTINGS
    value = read_json(settings)
    trusted = value.get('trustedWorkspaces', [])
    if not isinstance(trusted, list):
        raise ValueError(f'{settings}: trustedWorkspaces must be a list')
    # agy compares the folder as its cwd names it: /tmp/… on macOS is /private/tmp/… resolved.
    missing = [work for work in works(state) if work not in trusted]
    if value.get('modelProvider') != 'gemini' or 'model' not in value or missing:
        write_private(settings, {'model': FIRST_MODEL, **value, 'modelProvider': 'gemini',
                                 'trustedWorkspaces': [*trusted, *missing]})
    onboarding = home / ONBOARDING
    flags = {'consumerOnboardingComplete': True, 'enterpriseOnboardingComplete': True, 'onboardingComplete': True}
    value = read_json(onboarding)
    if any(value.get(key) is not True for key in flags):
        write_private(onboarding, {**value, **flags})
    verify(state, home)


def verify(state, home):
    """Refuse to start agy unless it will use the fixture instead of Google sign-in."""
    value = read_json(home / SETTINGS)
    if value.get('modelProvider') != 'gemini':
        raise ValueError(f'{home / SETTINGS} does not select the gemini model provider')
    if not set(works(state)) <= set(value.get('trustedWorkspaces', [])):
        raise ValueError(f'{home / SETTINGS} does not trust the fixture work directory')


def environment(state, port, home=None):
    state = Path(state).resolve()
    env = {key: value for key, value in os.environ.items()
           if key in PASSED or key.startswith(('LC_', 'DISPATCH_'))}
    endpoint = f'http://127.0.0.1:{port}'
    env.update(HOME=str(home or state / 'agy-home'), TMPDIR=str(state / 'tmp') + '/',
               GEMINI_API_KEY=API_KEY, GOOGLE_GEMINI_BASE_URL=endpoint,
               NO_PROXY='127.0.0.1,localhost,::1', no_proxy='127.0.0.1,localhost,::1')
    env.setdefault('TERM', 'xterm-256color')
    env.setdefault('LANG', 'en_US.UTF-8')
    # The fixture is also the proxy: it logs and refuses every CONNECT, so the
    # updater, telemetry and downloads fail locally instead of going upstream.
    for key in ('HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY'):
        env[key] = env[key.lower()] = endpoint
    # Git's SSH transport ignores HTTP proxies; keep it and direct ssh offline.
    env['GIT_SSH_COMMAND'] = '/usr/bin/false'
    env['PATH'] = str(state / 'offline-bin') + os.pathsep + env.get('PATH', '/usr/bin:/bin')
    return env


def command(executable, *arguments):
    return [executable, *arguments]


def user_request(body):
    """The newest <USER_REQUEST> text anywhere in the conversation."""
    for content in reversed(body['contents']):
        for part in reversed(content.get('parts', [])):
            text = part.get('text')
            if isinstance(text, str) and (match := re.search(r'<USER_REQUEST>\n?(.*?)\n?</USER_REQUEST>', text, re.S)):
                return match[1]
    return ''


def opens_turn(body):
    """Only the turn's first request ends with the user's prompt (not a tool result or retry)."""
    return any('<USER_REQUEST>' in str(part.get('text', '')) for part in body['contents'][-1].get('parts', []))


def tool_responses(body):
    return [part['functionResponse'] for part in body['contents'][-1].get('parts', [])
            if isinstance(part.get('functionResponse'), dict)]


def is_title(body):
    """agy names each conversation with a separate tool-less request."""
    system = json.dumps(body.get('systemInstruction', ''))
    return not body.get('tools') and 'title generator' in system


def validate(body):
    if not isinstance(body, dict):
        raise ValueError('Expected a request object')
    contents = body.get('contents')
    if not isinstance(contents, list) or not contents or len(contents) > 10000:
        raise ValueError('Expected a bounded nonempty contents array')
    for content in contents:
        if not isinstance(content, dict) or not isinstance(content.get('parts', []), list):
            raise ValueError('Invalid content')
        if any(not isinstance(part, dict) for part in content.get('parts', [])):
            raise ValueError('Invalid part')
    tools = body.get('tools', [])
    if not isinstance(tools, list) or any(not isinstance(tool, dict) for tool in tools):
        raise ValueError('Invalid tools')


def call(name, args):
    return {'functionCall': {'name': name, 'args': args}}


def shell(command_line):
    return call('run_command', {'CommandLine': command_line, 'toolSummary': 'Fixture command', 'WaitMsBeforeAsync': 5000})


def plan(body, prompt, work, empty_count):
    """(scenario, frames): each frame is a list of parts, streamed as one SSE event.

    `empty_count(prompt)` counts empty replies to this prompt and says whether
    the cap is reached; the scenario names go into requests.jsonl.
    """
    if is_title(body):
        return 'title', [[{'text': 'Fixture Conversation'}]]
    contents = json.dumps(body['contents'])
    if SUBAGENT_TASK in contents and '<USER_REQUEST>' not in contents and not tool_responses(body):
        # The subagent: it works a while (stopping early if agy kills it), then reports and goes idle.
        return 'subagent_work', [[{'text': f'tick {i} '}] for i in range(1, SUBAGENT_TICKS + 1)] + [[{'text': 'Subagent fixture report.'}]]
    if 'has gone idle' in json.dumps(body['contents'][-1]) and not tool_responses(body):
        # agy's own turn once a subagent went idle, whatever the user asked last.
        return 'after_subagent', [[{'text': 'The subagent finished.'}]]
    thought = [[{'text': 'Synthetic fixture trace: checking the request.', 'thought': True}]] if 'thinking' in prompt else []
    if responses := tool_responses(body):
        text = 'The tool finished.'
        if any(item.get('name') == 'ask_question' for item in responses):
            # The output also carries timestamps; keep only the "A1: Blue" answer lines.
            output = '\n'.join(str((item.get('response') or {}).get('output', '')) for item in responses)
            answers = re.findall(r'^A\d+: .*$', output, re.M)
            text += '\n\nAnswers received: ' + '; '.join(answers)[-4000:]
        return 'after_tool', thought + [[{'text': text}]]
    for code in (429, 500):
        if f'error {code}' in prompt:
            return f'error_{code}', []
    if 'empty' in prompt:
        if not empty_count(prompt):
            return 'empty', [[]]
        return 'empty_capped', [[{'text': f'Antigravity fixture reply: {prompt[-4000:]}\n\n'
                                          f'Stopped after {EMPTY_CAP} empty replies.'}]]
    if 'slow' in prompt:
        return 'slow', thought + [[{'text': f'tick {i} '}] for i in range(1, SLOW_TICKS + 1)]
    if 'question' in prompt:
        return 'question', thought + [[call('ask_question', {'questions': [
            {'question': 'Which colour should the fixture use?', 'options': ['Red', 'Blue']}]})]]
    if 'write file' in prompt:
        return 'write_file', thought + [[call('write_file', {'Path': str(work / WRITTEN_FILE),
                                                             'Content': 'Antigravity fixture file\n'})]]
    if 'background task' in prompt or 'kill task' in prompt:
        # agy asks again by itself when a task ends, with the same newest request: one call per request that asked.
        parts = [part for content in body['contents'] for part in content.get('parts', []) if isinstance(part, dict)]
        made = [part['functionCall'] for part in parts if isinstance(part.get('functionCall'), dict)]
        requests = [request for part in parts
                    for request in re.findall(r'<USER_REQUEST>\n?(.*?)\n?</USER_REQUEST>', str(part.get('text', '')), re.S)]
        if 'kill task' in prompt:
            killed = [done['args'].get('TaskId') for done in made
                      if done.get('name') == 'manage_task' and (done.get('args') or {}).get('Action') == 'kill']
            running = [task for task in re.findall(r'background task with task id: ([^\\\s"]+)', json.dumps(body['contents']))
                       if task not in killed]
            if running and len(killed) < sum('kill task' in request for request in requests):
                return 'kill_task', thought + [[call('manage_task', {'Action': 'kill', 'TaskId': running[-1]})]]
            return 'after_kill_task', thought + [[{'text': 'No task to stop.'}]]
        launched = sum(done.get('name') == 'run_command' and BACKGROUND_COMMAND in str((done.get('args') or {}).get('CommandLine'))
                       for done in made)
        if launched < sum('background task' in request for request in requests):
            return 'background_task', thought + [[call('run_command', {
                'CommandLine': f'{BACKGROUND_COMMAND}{launched + 1}', 'toolSummary': 'Fixture task', 'WaitMsBeforeAsync': 500})]]
        return 'after_background_task', thought + [[{'text': 'The background task ended.'}]]
    if 'read file' in prompt:
        return 'read_file', thought + [[call('read_file', {'Path': str(work / WRITTEN_FILE), 'StartLine': 1, 'EndLine': 1})]]
    if 'edit file' in prompt:
        return 'edit_file', thought + [[call('edit_file', {'Path': str(work / WRITTEN_FILE),
                                                           'Target': 'fixture', 'Replacement': 'edited'})]]
    if 'steps' in prompt:
        return 'steps', thought + [[call('update_steps', {'steps': [
            {'title': 'Read the notes', 'status': 'done'}, {'title': 'Write the summary', 'status': 'in_progress'},
            {'title': 'Check the result', 'status': 'pending'}]})]]
    if 'parallel' in prompt:
        return 'parallel', thought + [[shell('echo fixture-parallel-one'), shell('echo fixture-parallel-two')]]
    if 'sleepy tool' in prompt:
        # agy asks again once a long command ends (its result as a later turn's context): run it once per conversation.
        if SLOW_COMMAND in json.dumps([part.get('functionCall') for content in body['contents']
                                       for part in content.get('parts', []) if isinstance(part, dict)]):
            return 'after_slow_tool', thought + [[{'text': 'The slow tool finished.'}]]
        return 'slow_tool', thought + [[shell(SLOW_COMMAND)]]
    if 'subagent' in prompt:
        # agy starts a turn by itself once the subagent goes idle, with the same newest <USER_REQUEST>: launch once.
        if 'invoke_subagent' in json.dumps([part.get('functionCall') for content in body['contents']
                                            for part in content.get('parts', []) if isinstance(part, dict)]):
            return 'after_subagent', thought + [[{'text': 'The subagent finished.'}]]
        return 'subagent', thought + [[call('invoke_subagent', {'TypeName': 'research', 'Role': 'Fixture Researcher',
                                                                'Prompt': SUBAGENT_TASK})]]
    if 'tool' in prompt:
        return 'tool', thought + [[shell(TOOL_COMMAND)]]
    words = ('Antigravity fixture reply: ' + prompt[-4000:]).split(' ')
    frames = [[{'text': word + (' ' if index < len(words) - 1 else '')}] for index, word in enumerate(words)]
    if 'long' in prompt:
        frames += [[{'text': f'\n\n{i}. Local fixture paragraph for scrolling and history.'}] for i in range(1, 81)]
    return 'long' if 'long' in prompt else 'echo', thought + frames


def frame(parts, final):
    candidate = {'content': {'role': 'model', 'parts': parts}, 'index': 0}
    value = {'candidates': [candidate], 'modelVersion': MODEL, 'responseId': 'dispatch-fixture'}
    if final:
        candidate['finishReason'] = 'STOP'
        value['usageMetadata'] = {'promptTokenCount': 100, 'candidatesTokenCount': 80, 'totalTokenCount': 180}
    return value


class FixtureServer(ThreadingHTTPServer):
    daemon_threads = False

    def __init__(self, state, port=0, delay=0.04):
        if not math.isfinite(delay) or not 0 <= delay <= 1:
            raise ValueError('delay must be between 0 and 1 second')
        self.state = prepare(state)
        self.delay = delay
        self.lock = threading.Lock()
        # agy opens many short proxy connections (telemetry); keep room for model calls.
        self.slots = threading.BoundedSemaphore(32)
        self.request_count = 0
        self.connect_count = 0
        self.empty = {}
        self.barriers = FixtureBarriers(self.state)
        super().__init__(('127.0.0.1', port), Handler)
        write_json(self.state / 'endpoint.json', {'port': self.server_port})

    def server_close(self):
        self.barriers.close()
        super().server_close()

    def process_request(self, request, address):
        if not self.slots.acquire(blocking=False):
            self.shutdown_request(request)
            return
        try:
            super().process_request(request, address)
        except BaseException:
            self.slots.release()
            raise

    def process_request_thread(self, request, address):
        try:
            super().process_request_thread(request, address)
        finally:
            self.slots.release()

    def empty_count(self, prompt):
        """True when this empty reply would exceed the cap (and resets the count)."""
        with self.lock:
            count = self.empty.get(prompt, 0) + 1
            if count > EMPTY_CAP:
                self.empty.pop(prompt, None)
                return True
            self.empty[prompt] = count
            return False

    def record(self, entry):
        with self.lock:
            log = self.state / 'requests.jsonl'
            data = json.dumps({**entry, 'time': time.time()}) + '\n'
            if (log.stat().st_size if log.exists() else 0) + len(data.encode()) > MAX_LOG:
                raise ValueError('Fixture capture is full; use a new state directory')
            with log.open('a') as file:
                file.write(data)
            if entry['kind'] == 'connect':
                self.connect_count += 1
            else:
                self.request_count += 1


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def setup(self):
        super().setup()
        self.connection.settimeout(5)

    def log_message(self, *_args):
        pass

    def json_response(self, body, status=200):
        data = json.dumps(body).encode()
        self.close_connection = True
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(data)

    def error(self, message, status=400, kind='INVALID_ARGUMENT'):
        self.json_response({'error': {'code': status, 'message': message, 'status': kind}}, status)

    def refuse(self, target):
        """Every proxied request is refused; nothing is forwarded."""
        try:
            self.server.record({'kind': 'connect', 'method': self.command, 'target': target})
        finally:
            self.error('The Dispatch agy fixture refuses all upstream traffic', 403, 'PERMISSION_DENIED')

    def do_CONNECT(self):
        self.refuse(self.path)

    def proxied(self):
        if self.path.startswith('/'):
            return False
        self.refuse(self.path)
        return True

    def authorized(self):
        key = self.headers.get('X-Goog-Api-Key') or parse_qs(urlsplit(self.path).query).get('key', [None])[0]
        if key != API_KEY or self.headers.get('Authorization'):
            self.error('Use only the dummy fixture API key; credentials are never recorded', 401, 'UNAUTHENTICATED')
            return False
        return True

    def do_GET(self):
        if self.proxied():
            return
        path = urlsplit(self.path).path
        if path == '/health':
            self.json_response({'ok': True, 'fixture': 'dispatch-agy', 'requests': self.server.request_count,
                                'connects': self.server.connect_count})
        elif re.fullmatch(r'/v1(beta)?/models(/[^/]+)?', path):
            if not self.authorized():
                return
            self.server.record({'kind': 'get', 'path': path})
            model = {'name': 'models/' + MODEL, 'displayName': 'Dispatch local fixture',
                     'supportedGenerationMethods': ['generateContent', 'streamGenerateContent', 'countTokens']}
            self.json_response(model if path.count('/') == 3 else {'models': [model]})
        else:
            self.error('Unknown fixture endpoint', 404, 'NOT_FOUND')

    def do_other(self):
        if not self.proxied():
            self.error('Unknown fixture endpoint', 404, 'NOT_FOUND')

    do_HEAD = do_PUT = do_PATCH = do_DELETE = do_OPTIONS = do_other

    def do_POST(self):
        try:
            if not self.proxied():
                self.post()
        except FileExistsError:
            self.error('Fixture barrier marker already used', 409, 'ALREADY_EXISTS')
        except (BarrierCancelled, BrokenPipeError, ConnectionResetError, TimeoutError):
            pass  # Cancellation is expected; no retry and no global turn state.

    def post(self):
        path = urlsplit(self.path).path
        match = re.fullmatch(r'/v1(?:beta)?/models/([^/:]+):(streamGenerateContent|generateContent|countTokens)', path)
        if not match:
            self.error('Unknown fixture endpoint', 404, 'NOT_FOUND')
            return
        if not self.authorized():
            return
        model, method = match[1], match[2]
        try:
            lengths = self.headers.get_all('Content-Length', [])
            if len(lengths) != 1 or self.headers.get('Transfer-Encoding'):
                raise ValueError('Expected one Content-Length')
            length = int(lengths[0])
            if not 0 < length <= MAX_BODY:
                self.error('Request body exceeds the fixture limit', 413)
                return
            data = self.rfile.read(length)
            if len(data) != length:
                raise ValueError('Incomplete request')
            body = json.loads(data)
            validate(body)
        except (ValueError, RecursionError, UnicodeError):
            self.error('Invalid, incomplete or oversized fixture request/capture')
            return
        prompt = user_request(body)
        if method == 'countTokens':
            scenario, frames = 'count_tokens', []
        else:
            scenario, frames = plan(body, prompt, self.server.state / 'work', self.server.empty_count)
        # Only the request that opens a turn can carry a barrier; its tool
        # follow-ups and agy's retries repeat the same prompt.
        barrier = prompt.strip() if method != 'countTokens' and opens_turn(body) else ''
        with self.server.barriers.request(barrier, self.connection) as request:
            try:
                self.server.record({
                    'kind': 'post', 'id': request.identifier, 'path': path, 'model': model, 'method': method,
                    'request': prompt, 'after_tool': bool(tool_responses(body)), 'scenario': scenario,
                    'tools': [declaration.get('name') for tool in body.get('tools', [])
                              for declaration in tool.get('functionDeclarations', []) if isinstance(declaration, dict)],
                    'system_chars': len(json.dumps(body.get('systemInstruction', ''))),
                    'body': {key: body[key] for key in ('contents', 'generationConfig') if key in body}})
            except ValueError as error:
                self.error(str(error), 507, 'RESOURCE_EXHAUSTED')
                return
            request.wait()
            self.respond(method, scenario, frames, len(data))

    def respond(self, method, scenario, frames, size):
        if method == 'countTokens':
            self.json_response({'totalTokens': max(1, size // 4)})
        elif scenario.startswith('error_'):
            code = int(scenario[6:])
            self.error(f'Fixture HTTP {code}', code, {429: 'RESOURCE_EXHAUSTED', 500: 'INTERNAL'}[code])
        elif method == 'generateContent':
            self.json_response(frame([part for parts in frames for part in parts], True))
        else:
            self.stream(scenario, frames)

    def write_chunk(self, data):
        self.wfile.write(b'%x\r\n%s\r\n' % (len(data), data))
        self.wfile.flush()

    def pause(self, seconds):
        """Sleep, but stop as soon as the client goes away or the server shuts down."""
        if self.server.barriers.closed.wait(seconds):
            raise BarrierCancelled('Fixture server stopping')
        ready, _, _ = select.select([self.connection], [], [], 0)
        if ready and not self.connection.recv(1, socket.MSG_PEEK):
            raise ConnectionResetError('Fixture client disconnected')

    def stream(self, scenario, frames):
        self.close_connection = True
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Cache-Control', 'no-cache')
        self.send_header('Transfer-Encoding', 'chunked')
        self.send_header('Connection', 'close')
        self.end_headers()
        delay = 1.0 if scenario in ('slow', 'subagent_work') else self.server.delay
        for index, parts in enumerate(frames):
            final = index == len(frames) - 1
            self.write_chunk(('data: ' + json.dumps(frame(parts, final)) + '\r\n\r\n').encode())
            if not final and delay:
                self.pause(delay)
        # The terminating zero-length chunk is written raw, never as a chunk's payload.
        self.wfile.write(b'0\r\n\r\n')
        self.wfile.flush()


def wait_for_server(state, timeout=10):
    """The port of a running `serve` for this state directory."""
    deadline = time.monotonic() + timeout
    while True:
        try:
            port = json.loads((state / 'endpoint.json').read_text())['port']
            if type(port) is not int or not 1 <= port <= 65535:
                raise ValueError('Invalid fixture port')
            with build_opener(ProxyHandler({})).open(f'http://127.0.0.1:{port}/health', timeout=2) as reply:
                if json.load(reply).get('fixture') != 'dispatch-agy':
                    raise ValueError('The fixture server is not running at this endpoint')
            return port
        except (OSError, ValueError, KeyError):
            if time.monotonic() >= deadline:
                raise ValueError('Start the fixture server first: no healthy server for ' + str(state)) from None
            time.sleep(0.1)


def main():
    arguments = sys.argv[1:]
    passed = []
    if '--' in arguments:
        index = arguments.index('--')
        arguments, passed = arguments[:index], arguments[index + 1:]
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     epilog='launch passes unknown arguments, and everything after --, on to agy.')
    parser.add_argument('mode', choices=['serve', 'launch'])
    parser.add_argument('--state', type=Path, default=Path('/tmp/dispatch-agy-demo'))
    parser.add_argument('--port', type=int, default=0)
    parser.add_argument('--delay', type=float, default=0.04, help='Seconds between streamed chunks (0–1)')
    parser.add_argument('--agy', default=shutil.which('agy'))
    parser.add_argument('--home', type=Path, help='HOME for agy (default STATE/agy-home), e.g. where the helper installs its hooks')
    parser.add_argument('--untrusted', action='store_true',
                        help='Start agy in STATE/untrusted, a folder its settings do not trust: it asks before its prompt shows')
    args, extra = parser.parse_known_args(arguments)
    try:
        if args.mode == 'serve':
            if extra or passed:
                parser.error('serve takes no agy arguments')
            signal.signal(signal.SIGTERM, interrupt_fixture)
            with FixtureServer(args.state, args.port, args.delay) as server:
                print(f'Local Gemini endpoint and refusing proxy: http://127.0.0.1:{server.server_port}', flush=True)
                print('In a Dispatch terminal: ' + shlex.join(['python3', str(Path(__file__).resolve()),
                      'launch', '--state', str(server.state)]), flush=True)
                print('Try: hello, thinking, tool, parallel, question, write file, subagent, slow, long, '
                      'error 429, error 500, empty. Stop with Ctrl-C.', flush=True)
                server.serve_forever()
        else:
            state = args.state.resolve()
            if not (state / MARKER).is_file():
                parser.error('Start the fixture server first')
            if not args.agy:
                parser.error('agy is required; pass --agy /path/to/agy')
            port = wait_for_server(state)
            os.umask(0o077)
            home = (args.home or state / 'agy-home').resolve()
            configure(state, home)
            if args.untrusted:
                (state / UNTRUSTED).mkdir(mode=0o700, exist_ok=True)
            os.chdir(state / (UNTRUSTED if args.untrusted else 'work'))
            os.execvpe(args.agy, command(args.agy, *extra, *passed), environment(state, port, home))
    except KeyboardInterrupt:
        pass
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
