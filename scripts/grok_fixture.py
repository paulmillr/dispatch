#!/usr/bin/env python3
"""Deterministic localhost model API for real Grok Build (grok) integration tests.

Standard library only; no model, xAI account, real credentials, or upstream
requests. The same server is grok's HTTP(S) proxy and refuses every tunnel, so
grok's updater, telemetry and downloads never leave the machine.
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
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, build_opener
from fixture_barriers import FixtureBarriers, BarrierCancelled, interrupt_fixture, write_json

API_KEY = 'dispatch-local-fixture'
# Several, so the picker has a choice; the first is the one a new profile starts on.
MODELS = {'fixture-one': 'Fixture One', 'fixture-two': 'Fixture Two', 'fixture-deep': 'Fixture Deep'}
# A model that reasons: the picker asks for one of these after it.
EFFORTS = {'fixture-deep': ('low', 'medium', 'high')}
MARKER = '.dispatch-grok-fixture'
MAX_BODY = 8 * 1024 * 1024
MAX_LOG = 64 * 1024 * 1024
TOOL_COMMAND = 'echo fixture-tool-ran > fixture-tool.txt; cat fixture-tool.txt'
SLOW_COMMAND = 'sleep 8; echo fixture-slow-tool-ran > fixture-slow.txt; cat fixture-slow.txt'
BACKGROUND_COMMAND = 'sleep 90; echo fixture-background > fixture-background.txt'
WRITTEN_FILE = 'fixture-written.txt'
# Where `launch --untrusted` starts grok: beside the trusted work folder.
UNTRUSTED = 'untrusted'
SLOW_TICKS = 30
SUBAGENT_TASK = 'FIXTURE_SUBAGENT_TASK: look around and report'
SUBAGENT_TICKS = 12
PLAN = '# Harbour plan\n\n1. Read the notes\n2. Write the summary\n'
# How the request of the subagent that plans a /goal begins, and a plan Grok accepts from it.
GOAL_PLANNER = 'You are the Goal Plan Writer'
GOAL_PLAN = ('# Plan: Tidy the harbour notes\n\n## Goal kind\nanalysis\n\n## Acceptance criteria\n1. The notes are tidy.\n\n'
             '## Verification plan\n1. gating: read the notes; they MUST be tidy.\n\n## Non-goals\n- Anything else.\n\n'
             '## Assumed scope\nThe notes.\n')
# Copied from the caller; everything else (credentials, proxies, GROK_*, XAI_*, the caller's HOME and TMPDIR) is left out.
PASSED = ('PATH', 'TERM', 'COLORTERM', 'TERM_PROGRAM', 'TERM_PROGRAM_VERSION', 'LANG', 'USER', 'LOGNAME',
          'SHELL', 'TMUX', 'TMUX_PANE')
# The next message Grok offers in its empty prompt after a turn, as it does unless turned off.
SUGGESTION = 'review the staged changes'


def prepare(state):
    state = Path(state).resolve()
    marker = state / MARKER
    if state.exists() and any(state.iterdir()) and not marker.is_file():
        raise ValueError(f'Refusing to overwrite a non-fixture directory: {state}')
    state.mkdir(parents=True, exist_ok=True, mode=0o700)
    state.chmod(0o700)
    marker.touch()
    for name in ('grok-home', 'work', 'offline-bin', 'tmp'):
        (state / name).mkdir(exist_ok=True, mode=0o700)
    # No browser for a sign-in, and no ssh, may start from a fixture session.
    for name in ('ssh', 'open', 'xdg-open'):
        stub = state / 'offline-bin' / name
        stub.write_text('#!/bin/sh\nexit 1\n')
        stub.chmod(0o700)
    return state


def configure(home, port, status=False):
    """A profile whose only models are this server's; anything else in the folder (Dispatch's hooks) stays."""
    folder = home / '.grok'
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    lines = ['[models]', f'default = "{next(iter(MODELS))}"', f'allowed_models = {json.dumps(list(MODELS))}', '']
    for model, name in MODELS.items():
        lines += [f'[model.{model}]', f'model = "{model}"', f'name = "{name}"',
                  f'base_url = "http://127.0.0.1:{port}/v1"', f'api_key = "{API_KEY}"',
                  'api_backend = "chat_completions"', 'context_window = 200000']
        for effort in EFFORTS.get(model, ()):
            lines += [f'[[model.{model}.reasoning_efforts]]', f'value = "{effort}"', f'label = "{effort.capitalize()}"',
                      f'default = {"true" if effort == "medium" else "false"}']
        lines.append('')
    if status:
        lines += ['[ui.status_line]', 'type = "builtin"', 'items = ["cwd", "model", "context"]', '']
    config = folder / 'config.toml'
    config.write_text('\n'.join(lines))
    config.chmod(0o600)


def environment(state, port, home, trusted=True, steer=False):
    env = {key: value for key, value in os.environ.items()
           if key in PASSED or key.startswith(('LC_', 'DISPATCH_'))}
    endpoint = f'http://127.0.0.1:{port}'
    env.update(HOME=str(home), TMPDIR=str(state / 'tmp') + '/', XAI_API_KEY=API_KEY,
               NO_PROXY='127.0.0.1,localhost,::1', no_proxy='127.0.0.1,localhost,::1')
    env.setdefault('TERM', 'xterm-256color')
    env.setdefault('LANG', 'en_US.UTF-8')
    for key in ('GROK_CLI_CHAT_PROXY_BASE_URL', 'GROK_XAI_API_BASE_URL', 'GROK_MODELS_BASE_URL', 'GROK_FEEDBACK_BASE_URL',
                'GROK_TRACE_UPLOAD_URL', 'GROK_MANAGED_CONFIG_URL', 'GROK_CODE_WEB_URL', 'GROK_CONVERSATIONS_BASE_URL'):
        env[key] = endpoint + '/v1'
    # What Grok's own tests switch off (xai-grok-test-support sandbox.rs); the refusing proxy backs it.
    env.update(GROK_TELEMETRY_ENABLED='false', GROK_TELEMETRY_MIXPANEL_ENABLED='false', GROK_TELEMETRY_MIXPANEL_TOKEN='',
               GROK_TELEMETRY_EVENTS_URL='', GROK_TELEMETRY_EVENTS_API_KEY='', GROK_TELEMETRY_TRACE_UPLOAD='false',
               GROK_TRACE_UPLOAD='false', GROK_FEEDBACK_ENABLED='false', GROK_INSTRUMENTATION='disabled',
               OTEL_SDK_DISABLED='true', DISABLE_TELEMETRY='1', GROK_DISABLE_AUTOUPDATER='1',
               GROK_PROMPT_SUGGESTIONS='true', GROK_TURN_SUMMARY='0', GROK_AGENT_ID='dispatch-fixture',
               GROK_DEFAULT_PERMISSION_MODE='ask', GROK_FILE_LOCK_SLOT_DIR=str(state / 'tmp' / 'lock-slots'))
    if trusted:
        env['GROK_FOLDER_TRUST'] = '0'
    if steer:
        env['GROK_FOLLOW_UP_BEHAVIOR'] = 'steer'
    for key in ('HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY'):
        env[key] = env[key.lower()] = endpoint
    env.update(GIT_SSH_COMMAND='/usr/bin/false', GIT_TERMINAL_PROMPT='0')
    env['PATH'] = str(state / 'offline-bin') + os.pathsep + env.get('PATH', '/usr/bin:/bin')
    return env


def content(message):
    value = message.get('content')
    if isinstance(value, str):
        return value
    if isinstance(value, list):
        return '\n'.join(str(part.get('text', '')) for part in value if isinstance(part, dict))
    return ''


def user_request(body):
    """What the user typed last: grok wraps it in <user_query>, beside reminders of its own."""
    for message in reversed(body['messages']):
        if message.get('role') == 'user':
            found = re.findall(r'<user_query>\n?(.*?)\n?</user_query>', content(message), re.S)
            if found:
                # A goal's rounds say what the goal is in a reminder of Grok's, in the place of the user's words.
                goal = re.match(r'<system-reminder>\nA goal has been set: (.*)', found[-1])
                return goal[1] if goal else found[-1]
    for message in reversed(body['messages']):
        if message.get('role') == 'user':
            return content(message)
    return ''


def after_tool(body):
    return body['messages'][-1].get('role') == 'tool'


def tool_names(body):
    return [(tool.get('function') or {}).get('name') for tool in body.get('tools') or [] if isinstance(tool, dict)]


# What grok 2.0 (the unified build) calls the same tools. Its own keys are in `native`.
UNIFIED = {'run_terminal_command': 'Shell', 'read_file': 'Read', 'todo_write': 'TodoWrite', 'spawn_subagent': 'Task',
           'ask_user_question': 'AskQuestion', 'enter_plan_mode': 'SwitchMode'}


def native(name, a):
    """A call as grok 2.0's tools take it."""
    if name == 'run_terminal_command':
        a = {key: a[key] for key in ('command', 'description', 'block_until_ms') if key in a}
    elif name == 'search_replace':
        if not a['old_string']:
            return 'Write', {'path': a['file_path'], 'contents': a['new_string']}
        return 'StrReplace', {'path': a['file_path'], 'old_string': a['old_string'], 'new_string': a['new_string']}
    elif name == 'read_file':
        a = {'path': a['target_file']}
    elif name == 'spawn_subagent':
        a = {**a, 'subagent_type': 'generalPurpose'}
    elif name == 'enter_plan_mode':
        a = {'target_mode_id': 'plan', 'explanation': 'Plan first'}
    elif name == 'ask_user_question':
        a = {'title': 'Fixture', 'questions': [
            {'id': f'q{index}', 'prompt': question['question'], 'allow_multiple': bool(question.get('multiSelect')),
             'options': [{'id': option['label'].lower(), 'label': option['label']} for option in question['options']]}
            for index, question in enumerate(a['questions'])]}
    return UNIFIED.get(name, name), a


def made(body, name):
    """The calls of one tool since the newest request of the user."""
    calls = []
    for message in body['messages']:
        if message.get('role') == 'user' and '<user_query>' in content(message):
            calls = []
        calls += [call for call in message.get('tool_calls') or [] if (call.get('function') or {}).get('name') in (name, UNIFIED.get(name))]
    return calls


def validate(body):
    messages = body.get('messages') if isinstance(body, dict) else None
    if not isinstance(messages, list) or not messages or len(messages) > 10000 \
            or any(not isinstance(message, dict) for message in messages):
        raise ValueError('Expected a bounded nonempty messages array')
    if not isinstance(body.get('tools') or [], list):
        raise ValueError('Invalid tools')


def call(name, arguments):
    return {'call': (name, arguments)}


def shell(command, **extra):
    return call('run_terminal_command', {'command': command, 'description': 'Fixture command', **extra})


def plan(body, prompt, work):
    """(scenario, frames): each frame is text, {'thought': text} or a list of calls, streamed as one SSE event."""
    thought = [{'thought': 'Synthetic fixture trace: '}, {'thought': 'checking the request.'}] if 'thinking' in prompt else []
    if not body.get('tools'):
        # After each turn Grok asks for the user's likely next message and shows it, faint, in its empty prompt.
        if body['messages'] and 'next message' in content(body['messages'][-1])[-200:]:
            return 'suggestion', [SUGGESTION]
        return 'title', ['Fixture Conversation']
    if SUBAGENT_TASK in prompt:
        return 'subagent_work', [f'tick {i} ' for i in range(1, SUBAGENT_TICKS + 1)] + ['Subagent fixture report.']
    if GOAL_PLANNER in content(body['messages'][-1]) or GOAL_PLANNER in prompt:
        # /goal first has a subagent write a plan where the request says; without one the goal pauses.
        found = re.search(r'write Markdown to `([^`]+)`', json.dumps(body['messages'], ensure_ascii=False))
        if found and not after_tool(body):
            return 'goal_plan', [[call('search_replace', {'file_path': found[1], 'old_string': '', 'new_string': GOAL_PLAN})]]
        return 'goal_planned', ['Done']
    if 'make a plan' in prompt:
        # Plan mode, the plan's file, and the question whether to build it.
        last = ([None] + [(item.get('function') or {}).get('name') for message in body['messages']
                          for item in message.get('tool_calls') or []])[-1]
        file = re.findall(r'(/[^\s"\'`<>\\]+/plan\.md)', json.dumps(body['messages']))
        if not after_tool(body):
            return 'enter_plan', [[call('enter_plan_mode', {})]]
        if 'CreatePlan' in tool_names(body):
            # Grok 2.0: the plan is a tool's input, and its turn ends with it.
            if last != 'CreatePlan':
                return 'write_plan', [[call('CreatePlan', {'name': 'Harbour plan', 'overview': 'Tidy', 'plan': PLAN, 'todos': []})]]
            return 'planned', ['The plan is ready.']
        if last == 'enter_plan_mode' and file:
            return 'write_plan', [[call('search_replace', {'file_path': file[-1], 'old_string': '', 'new_string': PLAN})]]
        if last != 'exit_plan_mode':
            return 'exit_plan', [[call('exit_plan_mode', {})]]
        return 'planned', ['Plan answered: ' + content(body['messages'][-1])[-600:]]
    if prompt.startswith('/goal ') and 'CreateGoal' in tool_names(body) and not made(body, 'CreateGoal'):
        return 'create_goal', [[call('CreateGoal', {'objective': prompt[6:]})]]
    if after_tool(body):
        text = 'The tool finished.'
        if made(body, 'ask_user_question'):
            text += '\n\nAnswers received: ' + content(body['messages'][-1])[-4000:]
        return 'after_tool', thought + [text]
    for code in (400, 429, 500):
        if f'error {code}' in prompt:
            return f'error_{code}', []
    path = str(work / WRITTEN_FILE)
    if 'slow' in prompt:
        return 'slow', thought + [f'tick {i} ' for i in range(1, SLOW_TICKS + 1)]
    if 'two questions' in prompt:
        return 'questions', thought + [[call('ask_user_question', {'questions': [
            {'question': 'Which colour should the fixture use?', 'options': [
                {'label': 'Red', 'description': 'A warm colour'}, {'label': 'Blue', 'description': 'A cold colour'}]},
            {'question': 'Which sizes should it make?', 'multiSelect': True, 'options': [
                {'label': 'Small', 'description': 'One unit'}, {'label': 'Large', 'description': 'Ten units'}]}]})]]
    if 'question' in prompt:
        return 'question', thought + [[call('ask_user_question', {'questions': [
            {'question': 'Which colour should the fixture use?', 'options': [
                {'label': 'Red', 'description': 'A warm colour'}, {'label': 'Blue', 'description': 'A cold colour'}]}]})]]
    if 'write file' in prompt:
        return 'write_file', thought + [[call('search_replace', {'file_path': path, 'old_string': '',
                                                                 'new_string': 'Grok fixture file\n'})]]
    if 'read file' in prompt:
        return 'read_file', thought + [[call('read_file', {'target_file': path})]]
    if 'edit file' in prompt:
        return 'edit_file', thought + [[call('search_replace', {'file_path': path, 'old_string': 'fixture',
                                                                'new_string': 'edited'})]]
    if 'steps' in prompt:
        return 'steps', thought + [[call('todo_write', {'merge': False, 'todos': [
            {'id': '1', 'content': 'Read the notes', 'status': 'completed'},
            {'id': '2', 'content': 'Write the summary', 'status': 'in_progress'},
            {'id': '3', 'content': 'Check the result', 'status': 'pending'}]})]]
    if 'background task' in prompt:
        return 'background_task', thought + [[shell(BACKGROUND_COMMAND, block_until_ms=0)]]
    if 'parallel' in prompt:
        return 'parallel', thought + [[shell(TOOL_COMMAND), shell(TOOL_COMMAND.replace('tool', 'second'))]]
    if 'sleepy tool' in prompt:
        return 'slow_tool', thought + [[shell(SLOW_COMMAND)]]
    if 'subagent' in prompt and made(body, 'spawn_subagent'):
        # Its end wakes grok in a turn of its own, whose newest request is still this one.
        return 'subagent_reported', ['The subagent has reported.']
    if 'subagent' in prompt:
        return 'subagent', thought + [[call('spawn_subagent', {'description': 'Fixture research', 'prompt': SUBAGENT_TASK,
                                                               'subagent_type': 'general-purpose'})]]
    if 'tool' in prompt:
        return 'tool', thought + ['I will run a command.', [shell(TOOL_COMMAND)]]
    words = ('Grok fixture reply: ' + prompt[-4000:]).split(' ')
    frames = [word + (' ' if index < len(words) - 1 else '') for index, word in enumerate(words)]
    if 'long' in prompt:
        frames += [f'\n\n{i}. Local fixture paragraph for scrolling and history.' for i in range(1, 81)]
    return 'long' if 'long' in prompt else 'echo', thought + frames


def chunk(identifier, model, delta, finish=None):
    return {'id': identifier, 'object': 'chat.completion.chunk', 'created': 1, 'model': model,
            'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}


def delta(part, identifier):
    if isinstance(part, str):
        return {'content': part}
    if isinstance(part, dict):
        return {'reasoning_content': part['thought']}
    return {'tool_calls': [{'index': index, 'id': f'call_{identifier}_{index}', 'type': 'function',
                            'function': {'name': item['call'][0], 'arguments': json.dumps(item['call'][1])}}
                           for index, item in enumerate(part)]}


class FixtureServer(ThreadingHTTPServer):
    daemon_threads = False

    def __init__(self, state, port=0, delay=0.04):
        if not math.isfinite(delay) or not 0 <= delay <= 1:
            raise ValueError('delay must be between 0 and 1 second')
        self.state = prepare(state)
        self.delay = delay
        self.lock = threading.Lock()
        self.slots = threading.BoundedSemaphore(32)
        self.request_count = 0
        self.connect_count = 0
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

    def error(self, message, status=400):
        self.json_response({'error': {'message': message, 'type': 'fixture_error', 'code': status}}, status)

    def refuse(self, target):
        """Every proxied request is refused; nothing is forwarded."""
        try:
            self.server.record({'kind': 'connect', 'method': self.command, 'target': target})
        finally:
            self.error('The Dispatch grok fixture refuses all upstream traffic', 403)

    def do_CONNECT(self):
        self.refuse(self.path)

    def proxied(self):
        if self.path.startswith('/'):
            return False
        self.refuse(self.path)
        return True

    def do_GET(self):
        if self.proxied():
            return
        path = urlsplit(self.path).path
        if path == '/health':
            self.json_response({'ok': True, 'fixture': 'dispatch-grok', 'requests': self.server.request_count,
                                'connects': self.server.connect_count})
            return
        self.server.record({'kind': 'get', 'path': path})
        if path == '/v1/models':
            self.json_response({'object': 'list', 'data': [
                {'id': model, 'object': 'model', 'created': 1, 'owned_by': 'fixture', 'name': name}
                for model, name in MODELS.items()]})
        else:
            self.error('Unknown fixture endpoint', 404)

    def do_other(self):
        if not self.proxied():
            self.error('Unknown fixture endpoint', 404)

    do_HEAD = do_PUT = do_PATCH = do_DELETE = do_OPTIONS = do_other

    def do_POST(self):
        try:
            if not self.proxied():
                self.post()
        except FileExistsError:
            self.error('Fixture barrier marker already used', 409)
        except (BarrierCancelled, BrokenPipeError, ConnectionResetError, TimeoutError):
            pass  # Cancellation is expected; no retry and no global turn state.

    def post(self):
        path = urlsplit(self.path).path
        if path != '/v1/chat/completions':
            self.server.record({'kind': 'other', 'path': path})
            self.error('Unknown fixture endpoint', 404)
            return
        if self.headers.get('Authorization') != f'Bearer {API_KEY}':
            self.error('Use only the dummy fixture API key; credentials are never recorded', 401)
            return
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
            self.error('Invalid, incomplete or oversized fixture request')
            return
        prompt = user_request(body)
        scenario, frames = plan(body, prompt, self.server.state / 'work')
        if 'Shell' in tool_names(body):
            frames = [[call(*native(*item['call'])) for item in part] if isinstance(part, list) else part for part in frames]
        # Only the request that opens a turn can carry a barrier: titles and tool follow-ups repeat its prompt.
        barrier = prompt.strip() if body.get('tools') and not after_tool(body) else ''
        with self.server.barriers.request(barrier, self.connection) as request:
            try:
                self.server.record({'kind': 'post', 'id': request.identifier, 'path': path, 'model': body.get('model'),
                                    'request': prompt, 'scenario': scenario, 'after_tool': after_tool(body),
                                    'tools': tool_names(body),
                                    'body': {key: value for key, value in body.items() if key != 'tools'}})
            except ValueError as error:
                self.error(str(error), 507)
                return
            request.wait()
            if scenario.startswith('error_'):
                self.error(f'Fixture HTTP {scenario[6:]}', int(scenario[6:]))
            elif body.get('stream'):
                self.stream(scenario, frames, request.identifier, body.get('model'))
            else:
                text = ''.join(part for part in frames if isinstance(part, str))
                self.json_response({'id': request.identifier, 'object': 'chat.completion', 'created': 1,
                                    'model': body.get('model'), 'usage': self.usage(), 'choices': [
                                        {'index': 0, 'finish_reason': 'stop', 'message': {'role': 'assistant', 'content': text}}]})

    @staticmethod
    def usage():
        return {'prompt_tokens': 100, 'completion_tokens': 80, 'total_tokens': 180}

    def write_event(self, value):
        data = ('data: ' + (value if isinstance(value, str) else json.dumps(value)) + '\n\n').encode()
        self.wfile.write(b'%x\r\n%s\r\n' % (len(data), data))
        self.wfile.flush()

    def pause(self, seconds):
        """Sleep, but stop as soon as the client goes away or the server shuts down."""
        if self.server.barriers.closed.wait(seconds):
            raise BarrierCancelled('Fixture server stopping')
        ready, _, _ = select.select([self.connection], [], [], 0)
        if ready and not self.connection.recv(1, socket.MSG_PEEK):
            raise ConnectionResetError('Fixture client disconnected')

    def stream(self, scenario, frames, identifier, model):
        self.close_connection = True
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Cache-Control', 'no-cache')
        self.send_header('Transfer-Encoding', 'chunked')
        self.send_header('Connection', 'close')
        self.end_headers()
        pace = 1.0 if scenario in ('slow', 'subagent_work') else self.server.delay
        self.write_event(chunk(identifier, model, {'role': 'assistant', 'content': ''}))
        for part in frames:
            self.write_event(chunk(identifier, model, delta(part, identifier)))
            if pace:
                self.pause(pace)
        called = any(isinstance(part, list) for part in frames)
        self.write_event({**chunk(identifier, model, {}, 'tool_calls' if called else 'stop'), 'usage': self.usage()})
        self.write_event('[DONE]')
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
                if json.load(reply).get('fixture') != 'dispatch-grok':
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
                                     epilog='launch passes unknown arguments, and everything after --, on to grok.')
    parser.add_argument('mode', choices=['serve', 'launch'])
    parser.add_argument('--state', type=Path, default=Path('/tmp/dispatch-grok-demo'))
    parser.add_argument('--port', type=int, default=0)
    parser.add_argument('--delay', type=float, default=0.04, help='Seconds between streamed chunks (0–1)')
    parser.add_argument('--grok', default=shutil.which('grok'))
    parser.add_argument('--home', type=Path, help='HOME for grok (default STATE/grok-home), e.g. where the helper installs its hooks')
    parser.add_argument('--untrusted', action='store_true',
                        help='Start grok in STATE/untrusted with folder trust on')
    parser.add_argument('--steer', action='store_true',
                        help='Have grok take a message sent while it works into the running turn')
    parser.add_argument('--status-line', action='store_true', help="Show grok's own status line under its prompt")
    args, extra = parser.parse_known_args(arguments)
    try:
        if args.mode == 'serve':
            if extra or passed:
                parser.error('serve takes no grok arguments')
            signal.signal(signal.SIGTERM, interrupt_fixture)
            with FixtureServer(args.state, args.port, args.delay) as server:
                print(f'Local model endpoint and refusing proxy: http://127.0.0.1:{server.server_port}', flush=True)
                print('In a Dispatch terminal: ' + shlex.join(['python3', str(Path(__file__).resolve()),
                      'launch', '--state', str(server.state)]), flush=True)
                print('Try: hello, thinking, tool, parallel, question, two questions, write file, edit file, steps, '
                      'background task, subagent, slow, long, error 429, error 500. Stop with Ctrl-C.', flush=True)
                server.serve_forever()
        else:
            state = args.state.resolve()
            if not (state / MARKER).is_file():
                parser.error('Start the fixture server first')
            if not args.grok:
                parser.error('grok is required; pass --grok /path/to/grok')
            port = wait_for_server(state)
            os.umask(0o077)
            home = (args.home or state / 'grok-home').resolve()
            configure(home, port, args.status_line)
            folder = state / (UNTRUSTED if args.untrusted else 'work')
            folder.mkdir(mode=0o700, exist_ok=True)
            if args.untrusted:
                # Grok asks only about a folder that has something to trust.
                hooks = folder / '.grok' / 'hooks' / 'fixture.json'
                hooks.parent.mkdir(parents=True, exist_ok=True)
                hooks.write_text('{"hooks": {}}\n')
            os.chdir(folder)
            os.execvpe(args.grok, [args.grok, *extra, *passed], environment(state, port, home, not args.untrusted, args.steer))
    except KeyboardInterrupt:
        pass
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
