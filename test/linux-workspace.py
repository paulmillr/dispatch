#!/usr/bin/env python3
"""Measure all Linux Rust workspace test targets, retaining their exit receipts."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import shlex
import subprocess as sp
import tempfile
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('workspace', type=Path)
parser.add_argument('target', type=Path)
parser.add_argument('report', type=Path)
parser.add_argument('--inventory-only', action='store_true')
args = parser.parse_args()
workspace, target, report = (p.resolve() for p in (args.workspace, args.target, args.report))
report.mkdir(exist_ok=False)
path = str(workspace.parent / 'build/test-tools/bin') + ':' + os.environ['PATH']
env = dict(os.environ, PATH=path, CARGO_TARGET_DIR=str(target), RUSTC_BOOTSTRAP='1')
cargo = ['cargo', '+1.100.1', 'test', '--all', '--locked', '--offline']
# Overlap measured bottlenecks in private namespaces, keeping one libtest thread per case:
# for example, bin/tests/process.rs mutates process-global HOME. Mosh cases each launch
# peers, so at most two of those. Predictor cases replay recordings without shared state.
case_targets = {('bin', 'dispatch_helper'): 4, ('bin', 'mux'): 4, ('bin', 'process'): 4,
                ('term', 'dispatch_protocol_term'): 4, ('interop', 'live'): 2,
                ('predict', 'dispatch_protocol_predict'): 4}
runner = ['-Z', 'unstable-options', '--format', 'json', '--report-time']
# Cargo's test environment includes the selected sysroot's shared Rust libraries. Do not copy a host LD_LIBRARY_PATH.
runtime_libdir = sp.check_output(['rustc', '+1.100.1', '--print', 'target-libdir'], cwd=workspace, env=env, text=True).strip()
assert Path(runtime_libdir).is_dir()


def inventory(mode, name):
    with (report / (name + '.out')).open('wb') as out, (report / (name + '.err')).open('wb') as err:
        sp.run(cargo + ['--no-run'] + mode, cwd=workspace, env=env, stdout=out, stderr=err, check=True)


inventory([], 'order')
inventory(['--message-format=json'], 'artifacts')
order = [(workspace / m[1]).resolve() for line in (report / 'order.err').read_text().splitlines()
         if (m := re.match(r'^\s*Executable .* \((.*)\)$', line))]
assert order and len(set(order)) == len(order), 'missing or duplicated Cargo target'
artifacts = {Path(row['executable']).resolve(): Path(row['manifest_path']).parent
             for line in (report / 'artifacts.out').read_text().splitlines()
             if (row := json.loads(line)).get('profile', {}).get('test') and row.get('executable')}
assert set(order) == set(artifacts), 'Cargo text and JSON list different binaries'
(report / 'order.json').write_text(json.dumps([[str(x), str(artifacts[x])] for x in order], indent=2) + '\n')
if args.inventory_only:
    raise SystemExit(0)

# Keep the original binary paths (compiled-in CARGO_BIN_EXE paths and `current_exe`), with each target getting its
# own writable trust-tool staging overlay. A target's nested per-case fixture isolation stays in effect.
for cache in {exe.parent / 'isolation' for exe in order}:
    cache.mkdir(exist_ok=True)


def sandbox(root, cwd, mounts, extra=None):
    for sub in ('home', 'tmp', 'sockets', 'cargo', 'files', 'devshm', 'trust', 'fixtures'):
        (root / sub).mkdir()
    local = f'/tmp/t2643-{os.getpid()}'
    env = dict(PATH=path, LANG='C.UTF-8', TERM='dumb', HOME=f'{local}/home', TMPDIR=f'{local}/tmp',
               XDG_CONFIG_HOME=f'{local}/home/config', XDG_DATA_HOME=f'{local}/home/data', XDG_RUNTIME_DIR=f'{local}/home',
               CODEX_HOME=f'{local}/home/codex', CLAUDE_CONFIG_DIR=f'{local}/home/claude', PI_CODING_AGENT_DIR=f'{local}/home/pi',
               DISPATCH_FIXTURE_ROOT=str(root / 'fixtures'), DISPATCH_TEST_ROOT=f'{local}/sockets', DISPATCH_FILE_TEST_ROOT=f'{local}/files', CARGO_TARGET_DIR=f'{local}/cargo',
               RUST_TEST_THREADS='1', RUSTC_BOOTSTRAP='1', LD_LIBRARY_PATH=runtime_libdir)
    env.update(extra or {})
    child = ['bwrap', '--unshare-user', '--unshare-net', '--unshare-pid', '--die-with-parent', '--new-session',
             '--ro-bind', '/', '/', '--proc', '/proc', '--dev', '/dev', '--bind', str(root / 'devshm'), '/dev/shm',
             '--tmpfs', '/tmp', '--bind', str(root), local, '--bind', str(root), str(root), '--chdir', str(cwd), '--clearenv']
    for key, value in env.items():
        child += ['--setenv', key, value]
    for src, dst, read_only in mounts:
        child += ['--ro-bind' if read_only else '--bind', str(src), str(dst)]
    return child + ['--', '/bin/sh', '-c', '''set -eu
printf 'isolation %s %s %s %s\\n' "$(readlink /proc/self/ns/net)" "$(readlink /proc/self/ns/pid)" "$(readlink /proc/self/ns/mnt)" "$(stat -c '%d:%i' "$HOME")" >&2
exec "$@"
''', 'isolated-target']



def json_events(text):
    for line in text.splitlines():
        if line.startswith('{'):
            yield json.loads(line)


class CaseTarget:
    def __init__(self, exe, cwd, place, output, slots):
        self.slots = slots
        self.command = [str(exe), *runner]
        self.exe = exe
        self.cwd = cwd
        self.place = place
        self.output = output
        place.mkdir()
        discovery = place / 'discovery'
        discovery.mkdir()
        listed = sp.check_output(self.sandbox(discovery) + self.command + ['--list'], text=True)
        rows = list(json_events(listed))
        self.cases = [row for row in rows if row['type'] == 'test' and row['event'] == 'discovered']
        end = rows[-1]
        assert end['type'] == 'suite' and end['event'] == 'completed' and end['tests'] == len(self.cases), exe
        assert self.cases and len(self.cases) == len({row['name'] for row in self.cases}), exe
        shutil.rmtree(discovery)
        self.next = 0
        self.workers = []
        self.counts = dict(ok=0, failed=0, ignored=0)
        self.peak = 0
        self.began = time.monotonic()
        self.write(type='suite', event='started', test_count=len(self.cases))

    def sandbox(self, place):
        return sandbox(place, self.cwd, [(place / 'trust', self.exe.parent / 'isolation', False)])

    def write(self, **row):
        with self.output.open('a') as log:
            print('{ ' + json.dumps(row)[1:-1] + ' }', file=log)

    def fill(self, slots=None):
        slots = self.slots if slots is None else slots
        while self.next < len(self.cases) and len(self.workers) < slots:
            index = self.next
            case = self.cases[index]
            place = self.place / str(index)
            place.mkdir()
            self.write(type='test', event='started', name=case['name'])
            with (place / 'result').open('wb') as output:
                options = self.sandbox(place) + self.command + ['--exact', case['name']]
                proc = sp.Popen(options, stdout=output, stderr=sp.STDOUT)
            self.workers.append((proc, case, place))
            self.next += 1
            self.peak = max(self.peak, len(self.workers))

    def poll(self):
        for job in self.workers[:]:
            proc, case, place = job
            if (code := proc.poll()) is None:
                continue
            self.workers.remove(job)
            self.finish_case(case, place, code)
        self.fill()
        if self.workers:
            return None
        self.write(type='suite', event='failed' if self.counts['failed'] else 'ok',
                   passed=self.counts['ok'], failed=self.counts['failed'], ignored=self.counts['ignored'],
                   measured=0, filtered_out=0, exec_time=time.monotonic() - self.began)
        assert sum(self.counts.values()) == len(self.cases)
        return 101 if self.counts['failed'] else 0

    def finish_case(self, case, place, code):
        text = (place / 'result').read_text(errors='replace')
        isolation = text.split('\n', 1)[0]
        name = case['name']
        expected = 'ignored' if case['ignore'] else 'ok'
        try:
            rows = list(json_events(text))
            tests = [row for row in rows if row['type'] == 'test']
            suites = [row for row in rows if row['type'] == 'suite']
            exact = (len(tests) == 2 and all(row['name'] == name for row in tests) and tests[0]['event'] == 'started'
                     and len(suites) == 2 and suites[0].get('test_count') == 1)
            passed = (exact and isolation.startswith('isolation ') and code == 0
                      and tests[1]['event'] == expected and suites[1]['event'] == 'ok')
        except (ValueError, KeyError):
            passed = False
        result = tests[1] if passed else dict(type='test', name=name, event='failed', stdout=text, exit_code=code)
        self.counts[result['event']] += 1
        # Retain isolation evidence beside the single result without emitting a second libtest receipt.
        result['isolation'] = isolation if isolation.startswith('isolation ') else None
        self.write(**result)
        shutil.rmtree(place)

    def abort(self):
        for proc, _, _ in self.workers:
            if proc.poll() is None:
                proc.terminate()
            proc.wait()


with tempfile.TemporaryDirectory(prefix='rust-tests-', dir=report.parent) as scratch:
    root = Path(scratch)
    started = time.monotonic()
    workers = []
    case_groups = {}
    statuses = []
    with (report / 'run.jsonl').open('w', buffering=1) as receipt:
        def record(**values):
            print(json.dumps(values), file=receipt)

        def launch(name, cwd, command, mounts=(), extra=None):
            place = root / name
            place.mkdir()
            options = sandbox(place, cwd, mounts(place) if callable(mounts) else mounts, extra)
            with (report / (name + '.log')).open('wb') as output:
                begin = time.monotonic()
                proc = sp.Popen(options + command, stdout=output, stderr=sp.STDOUT)
            record(event='start', target=name, command=shlex.join(command), seconds=begin - started)
            workers.append((name, proc, begin))

        try:
            for i, exe in enumerate(order):
                name, cwd = f'{i:02d}-{exe.name}', artifacts[exe]
                if slots := case_targets.get((str(cwd.relative_to(workspace)), exe.name.rsplit('-', 1)[0])):
                    begin = time.monotonic()
                    group = CaseTarget(exe, cwd, root / name, report / (name + '.log'), slots)
                    case_groups[name] = (group, begin)
                    group.fill(1)  # First launch remains in original Cargo target order.
                    record(event='start', target=name, command=shlex.join(group.command), seconds=begin - started)
                else:
                    launch(name, cwd, [str(exe), *runner],
                           lambda place: [(place / 'trust', exe.parent / 'isolation', False)])
            # Preserve Cargo/rustdoc's full doctest discovery and original doc-target order, after all binary launches.
            # The docs' Cargo cache and build writes are separate from binary fixtures; binaries see artifacts read-only.
            homes = ['HOME', 'TMPDIR', 'CARGO_TARGET_DIR', 'DISPATCH_FILE_TEST_ROOT',
                     'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'CODEX_HOME', 'CLAUDE_CONFIG_DIR']
            settings = [item for name in homes for item in ('--config', f'env.{name}.force=false')]
            toolchain = sp.check_output(['rustup', 'which', '--toolchain', '1.100.1', 'cargo'], text=True).strip()
            tool_path = str(Path(toolchain).parent) + ':' + path
            local = f'/tmp/t2643-{os.getpid()}'
            registry = Path(os.environ.get('CARGO_HOME', str(Path.home() / '.cargo'))) / 'registry'
            launch('doc', workspace, [toolchain, *cargo[2:], '--doc', '--no-fail-fast', *settings, '--', *runner],
                   [(target, target, False), (registry, f'{local}/cargo/registry', True)],
                   {'CARGO_TARGET_DIR': str(target), 'PATH': tool_path, 'CARGO_HOME': f'{local}/cargo'})
            # Reap all targets even if one fails. Each case starts once, in libtest discovery order.
            remaining = list(workers)
            while remaining or case_groups:
                for name, proc, begin in remaining[:]:
                    if (code := proc.poll()) is not None:
                        statuses.append(code)
                        remaining.remove((name, proc, begin))
                        record(event='exit', target=name, code=code, seconds=time.monotonic() - begin)
                for name, (group, begin) in list(case_groups.items()):
                    if (code := group.poll()) is not None:
                        statuses.append(code)
                        del case_groups[name]
                        record(event='exit', target=name, code=code, seconds=time.monotonic() - begin,
                               cases=len(group.cases), max_concurrency=group.peak)
                if remaining or case_groups:
                    time.sleep(.005)
        finally:
            for group, _ in case_groups.values():
                group.abort()
            for _, proc, _ in workers:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait()
        wall = time.monotonic() - started
        assert len(statuses) == len(order) + 1
        record(event='complete', targets=len(statuses), success=not any(statuses), wall=wall)
        print(f'{len(statuses)} target receipts in {wall:.3f}s: {sum(code != 0 for code in statuses)} failed')
        raise SystemExit(not statuses or any(statuses) or wall >= 60)
