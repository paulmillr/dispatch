#!/usr/bin/env python3
"""Extracts the mux crate's fixtures from Dispatch replay recordings (the dispatch-replays corpus).

    python3 generate.py HELPER REPLAYS

HELPER is a dispatch-helper built with the capture feature (docs/replay.md, "The capture tool"); REPLAYS is a
checkout of the corpus. Writes `<name>.lines` and PROVENANCE.md next to this script.

A `.lines` file is the multiplexer conversation of one recording, line by line, in recorded order:
`<in|out> <channel> <length>\\n<bytes>\\n` per line. `in` is what the multiplexer sent, `out` what the recorded
helper (or app) wrote to it. Channel `control` is tmux's control client or herdr's API (every herdr request is
its own connection; their reply and event lines are merged in the order they completed); `pane:<id>` is one herdr
terminal stream (`herdr terminal session control <id>`). Line ends are cut; a tmux line keeps its `\\r`.
Records `app topology` hold, as JSON, the topology the recorded helper reported to the app for this multiplexer at
that point (`notify topology` frames, each one that differs from the one before; without its reopen key and the
node fields `agent` (chat bindings) and `tty` (a device number of the recording machine)): what a model fed the
same lines is compared with.

`tmux(..., fault=sink)` and `herdr(..., fault=sink)` report captured IO errors separately to the sink, retaining
their fd, operation, channel, error value and both partial line buffers (hexadecimal). These observations are not
native bytes. Without a sink, SourceFault refuses an incomplete byte-only replay. Consumers must retain the fault
metadata and account for that evidence separately from topology comparisons.
"""
import hashlib, json, os, re, subprocess, sys

# name, recording (corpus-relative), kind, capture section, fd of the control stream (tmux), byte limit (or None),
# channel prefix kept (None: all)
SOURCES = [
    ('tmux-startup', 'HostLinuxIntegrationTests/testLinuxIdentityAndCreationInRemoteTmux/'
     'c0fa729c5d6bd9ae93d3ff29fe9c2ec6695ff631e7222a516c768c041fd49846.rpl.zst', 'tmux', 'mux/1', 27, None, None),
    ('tmux-border', 'TmuxEdgeCaseTests/testPaneBorderRowsAndRestoredTitles/'
     '208d9fa3c0e233ef5f30b321ca34f6741caa50ad07a1d3e0e1ef6fb7ec4ce691.rpl.zst', 'tmux', 'mux/1', 22, None, None),
    ('tmux-control', 'TmuxIntegrationTests/testControlModeCreatesNativePanesAndReconnectsToSurvivingShells/'
     '2bddd4f9bcef1f4135788c6ec0db8986ff50e92e8f786628007394eaa4bfa1dc.rpl.zst', 'tmux', 'mux/1', 22, None, None),
    ('tmux-layouts', 'TmuxChatIntegrationTests/testLayoutsRearrangeFourExistingWindowsWithoutCreatingShells/'
     '31e7c56318f6a6fca78971986ad458e5f25e4ff0f2b176415b0e4973e7d52d31.rpl.zst', 'tmux', 'mux/1', 22, None, None),
    ('tmux-session', 'TmuxEdgeCaseTests/testInitialFocusNativeWindowSelectionAndSessionSwitch/'
     '17cedbb6fe78d4868259cc8c5afcbc95b7e095c7709b2ba2fc334c364bf660dc.rpl.zst', 'tmux', 'mux/1', 22, None, None),
    # Speed: `find` printing many paths (few escapes) and a coding agent's TUI (escapes everywhere).
    ('tmux-find', 'TmuxOutputPerformanceTests/testFindAndLargeOutputKeepNativePaneResponsive/'
     '4830d5a8a234dafdf71283669a27a43234da082347f977215d53a9eac1c81fb8.rpl.zst', 'tmux', 'mux/1', 22, 1 << 18, None),
    ('tmux-tui', 'SSHPiIntegrationTests/testRemoteTmuxPiChatAndBranchReconnect/'
     '737bccf308d4b041226072569ffa452bb412a0555e9c735614352377bae80df3.rpl.zst', 'tmux', 'mux/1', 22, 1 << 18, None),
    ('herdr-moves', 'HerdrTests/testMovedSplitWindowKeepsItsServerSplitInNewAndExistingSpaces/'
     'c30497460f05991387d970c55cb7c079e70bed72722f07aaae8731745b866fd9.rpl.zst', 'herdr', 'mux/2', None, None, None),
    # A coding agent's states as herdr reports them: unknown, blocked on a question, idle, working.
    ('herdr-agents', 'SSHClaudeIntegrationTests/testRemoteHerdrClaudeReattachmentRejectsOldApprovalAndRecoversQuestions/'
     '5951d37209a67120a50375e39157be476a8814a1fb246b04f5c4224e578e7348.rpl.zst', 'herdr', 'mux/2', None, None, None),
    ('herdr-frames', 'ChatModelPickerTests/testRealSSHHerdrChatCommands/'
     '43762cf861a3c5d96da08046aa2784447f9eb74f15cbe94d658d3ea1c61f64f7.rpl.zst', 'herdr', 'mux/2', None, 1 << 18,
     'pane:'),
]

LINE = re.compile(r'^\d+ \d+\.\d{3} (\S+) (\S+) ?(.*)$')
TOPOLOGY = re.compile(r'-> notify \d+ topology ')
IO = re.compile(r'\{fd: (\d+), length: \d+\} -> ')
DCS = b'\x1bP1000p'


def literal(text, pos):
    """The bytes of a Rust Debug literal b"..." or hex(...) that `capture inspect` printed at pos."""
    if text.startswith('hex(', pos):
        return bytes.fromhex(text[pos + 4:text.index(')', pos)])
    assert text.startswith('b"', pos), text[pos:pos + 40]
    simple = {'n': '\n', 'r': '\r', 't': '\t', '\\': '\\', '"': '"', "'": "'", '0': '\0'}
    out, i = [], pos + 2
    while text[i] != '"':
        if text[i] != '\\':
            out.append(text[i])
            i += 1
        elif text[i + 1] == 'u':
            close = text.index('}', i)
            out.append(chr(int(text[i + 3:close], 16)))
            i = close + 1
        else:
            out.append(simple[text[i + 1]])
            i += 2
    return ''.join(out).encode('utf-8')


def value(text, pos=0):
    """A value as `capture inspect` prints it (JSON-like: bare keys, Rust Debug strings), as Python; and its end."""
    if text[pos] in '{[':
        close, items, pos = '}]'['{['.index(text[pos])], [], pos + 1
        while text[pos] != close:
            key = None
            if close == '}':
                colon = text.index(': ', pos)
                key, pos = text[pos:colon], colon + 2
            item, pos = value(text, pos)
            items.append((key, item))
            pos += 2 if text.startswith(', ', pos) else 0
        return (dict(items) if close == '}' else [item for _, item in items]), pos + 1
    if text[pos] == '"':
        end = pos + 1
        while text[end] != '"':
            end += 2 if text[end] == '\\' else 1
        return literal('b' + text[pos:end + 1], 0).decode('utf-8'), end + 1
    end = pos
    while end < len(text) and text[end] not in ',}] ':
        end += 1
    word = text[pos:end]
    return ({'null': None, 'true': True, 'false': False}[word] if word in ('null', 'true', 'false') else int(word)), end


def reap(proc):
    """Both native Popen and checked wrappers report the same process exit status."""
    try:
        return proc.wait(timeout=5)
    except subprocess.CalledProcessError as error:
        return error.returncode


def records(helper, path, section, backend=None):
    """(op, rest) of one section's records, streamed from `capture inspect`; with `backend` (a multiplexer's
    index), also ('topology', JSON) for each topology the helper reported for it."""
    proc = subprocess.Popen([helper, 'capture', 'inspect', path, '--limit', '1000000000'], stdout=subprocess.PIPE,
                            text=True, encoding='utf-8', errors='strict')
    last, complete = None, False
    try:
        for line in proc.stdout:
            m = LINE.match(line.rstrip('\n'))
            if m and m.group(1) == section:
                yield m.group(2), m.group(3)
            elif m and backend is not None and m.group(1) == 'startup' and m.group(2) == 'write':
                found = TOPOLOGY.search(line)
                topology = found and value(line, found.end())[0]
                if topology and topology['backend'] >> 48 == backend:
                    topology.pop('key', None)
                    for node in topology['nodes']:
                        for field in ('agent', 'tty'):
                            node.pop(field)
                    text = json.dumps(topology, ensure_ascii=False, separators=(',', ':'))
                    if text != last:
                        yield 'topology', text
                    last = text
        complete = True
    finally:
        proc.stdout.close()
        if not complete and proc.poll() is None:
            proc.terminate()
        try:
            status = reap(proc)
        except subprocess.TimeoutExpired:
            proc.kill()
            reap(proc)
            if complete:
                raise RuntimeError('capture inspect did not exit')
    if status:
        raise RuntimeError(f'capture inspect exited with status {status}')


class Lines:
    """Complete lines of one byte stream."""

    def __init__(self):
        self.buffer = b''

    def feed(self, data):
        self.buffer += data
        *lines, self.buffer = self.buffer.split(b'\n')
        return lines


class SourceFault(RuntimeError):
    """Captured IO evidence which a byte-only consumer cannot represent."""

    def __init__(self, observation):
        self.observation = observation
        super().__init__(f'{observation["op"]} fd{observation["fd"]} ({observation["channel"]}): {observation["error"]["code"]}')


def transfer(op, rest, channel, received, written, fault):
    """Decode captured bytes or explicitly report an IO error without consuming line buffers."""
    m = IO.match(rest)
    assert m, 'unexpected captured IO record'
    if rest.startswith('{', m.end()):
        error, _ = value(rest, m.end())
        assert error.get('kind') == 'error', 'unexpected captured IO result variant'
        observation = dict(op=op, fd=int(m[1]), channel=channel, error=error,
                           received=received.buffer.hex(), written=written.buffer.hex())
        if fault is None:
            raise SourceFault(observation)
        fault(observation)
        return None
    return literal(rest, m.end())


def tmux(helper, path, section, fd, *, fault=None):
    """The control sessions on one fd: from the DCS that starts control mode to %exit; writes in between."""
    active, received, written = False, Lines(), Lines()
    for op, rest in records(helper, path, section, 0):
        if op == 'topology':
            yield 'app', 'topology', rest.encode()
            continue
        m = IO.match(rest)
        if op not in ('read', 'write') or not m or int(m.group(1)) != fd:
            continue
        data = transfer(op, rest, 'control', received, written, fault)
        if data is None:
            continue
        if op == 'write':
            if active:
                yield from (('out', 'control', line) for line in written.feed(data))
            continue
        if not active:
            start = data.find(DCS)
            if start < 0:
                continue
            active, received, written, data = True, Lines(), Lines(), data[start:]
        for line in received.feed(data):
            yield 'in', 'control', line
            if line.startswith(b'%exit'):
                active = False
                break


def herdr(helper, path, section, *, fault=None):
    """API connections (control) and terminal streams (pane:<terminal>), line by line."""
    streams = {}  # fd -> (direction, channel, Lines)
    for op, rest in records(helper, path, section, 2):
        if op == 'topology':
            yield 'app', 'topology', rest.encode()
        elif op == 'connect' and 'herdr.sock"}' in rest and re.search(r' -> (\d+)$', rest):
            fd = int(re.search(r' -> (\d+)$', rest).group(1))
            streams[fd] = (None, 'control', Lines(), Lines())
        elif op == 'spawn' and 'b"terminal", b"session", b"control"' in rest:
            terminal = re.search(r'b"terminal", b"session", b"control", b"([^"]+)"', rest).group(1)
            m = re.search(r' -> \{pid: \d+, input: (\d+), output: (\d+)', rest)
            for fd in map(int, m.groups()):
                streams[fd] = (None, 'pane:' + terminal, Lines(), Lines())
        elif op == 'close' and rest.isdigit():
            streams.pop(int(rest), None)
        elif op in ('read', 'write') and IO.match(rest) and int(IO.match(rest).group(1)) in streams:
            m = IO.match(rest)
            _, channel, received, written = streams[int(m.group(1))]
            data = transfer(op, rest, channel, received, written, fault)
            if data is None:
                continue
            lines = (received if op == 'read' else written).feed(data)
            yield from (('in' if op == 'read' else 'out', channel, line) for line in lines)


def main():
    helper, replays = sys.argv[1:3]
    here = os.path.dirname(os.path.abspath(__file__))
    commit = subprocess.run(['git', '-C', replays, 'rev-parse', 'HEAD'], capture_output=True, text=True).stdout.strip()
    rows = []
    for name, recording, kind, section, fd, limit, only in SOURCES:
        path = os.path.join(replays, recording)
        found = tmux(helper, path, section, fd) if kind == 'tmux' else herdr(helper, path, section)
        size, count = 0, 0
        with open(os.path.join(here, name + '.lines'), 'wb') as out:
            for direction, channel, line in found:
                if only and not channel.startswith(only):
                    continue
                out.write(f'{direction} {channel} {len(line)}\n'.encode() + line + b'\n')
                size, count = size + len(line), count + 1
                if limit and size >= limit:
                    break
        digest = hashlib.sha256(open(path, 'rb').read()).hexdigest()
        rows.append((name, recording, digest, count, size, limit, only))
    with open(os.path.join(here, 'PROVENANCE.md'), 'w') as out:
        out.write('# Fixtures\n\nExtracted by `generate.py` from the Dispatch replay corpus '
                  f'(https://github.com/paulmillr/dispatch-replays, commit {commit}): real tmux control-mode and herdr '
                  'API/terminal-stream traffic recorded by Dispatch\'s tests. `in` lines are what the multiplexer sent, '
                  '`out` lines what the recorded client wrote.\n\n')
        for name, recording, digest, count, size, limit, only in rows:
            cut = (f', `{only}` lines only' if only else '') + (f', cut after {limit} bytes' if limit else '')
            out.write(f'- `{name}.lines`: {count} lines, {size} bytes{cut}\n  - `{recording}`\n  - sha256 `{digest}`\n')


if __name__ == '__main__':
    main()
