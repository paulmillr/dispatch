#!/usr/bin/env python3
"""Run unchanged live iPhone XCTest cases in two private simulator lanes."""
import argparse
from collections import Counter
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import time
from types import SimpleNamespace

import ios

CASES = ('testOpenPagesTheRealClaudeTranscriptIntoBubblesAndStepCaptions',
         'testAPromptStaysOneBubbleAndWorkingAcrossTheTurnBoundary')
PREFIX = f'{ios.TARGET}/ChatSessionTests/'
MIN_DISK = 20 * (1 << 30)


def command(*args):
    return sp.check_output(args, text=True).strip()


def plan(full_class):
    if not full_class:
        return {case: (case,) for case in CASES}
    source = ios.unrecorded([PREFIX.rstrip('/')], None)
    cases = sorted(case.split('/')[1] for case in source)
    if len(cases) < 2:
        raise RuntimeError('ChatSessionTests discovery returned fewer than two methods')
    return {f'lane-{index + 1}': cases[index::2] for index in range(2)}


def events(log, cases):
    text = log.read_text(errors='replace')
    prefix = r"^Test Case '-\[DispatchMobileTests\.ChatSessionTests "
    began = re.findall(prefix + r"(\w+)\]' started\.$", text, re.M)
    ran = re.findall(prefix + r"(\w+)\]' (passed|failed|skipped) \(([\d.]+) seconds\)\.$", text, re.M)
    expected = Counter(cases)
    if Counter(began) != expected or Counter(case for case, _, _ in ran) != expected:
        raise RuntimeError(f'Expected one native start and outcome per selected case: {cases}; got {began}, {ran}')
    return {case: (outcome, float(wall)) for case, outcome, wall in ran}


def files(root):
    # Hash only the installed executable, not the case's private state or profiles.
    return [{'version': p.parent.name, 'sha256': hashlib.sha256(p.read_bytes()).hexdigest(),
             'uid': p.stat().st_uid, 'mode': oct(p.stat().st_mode & 0o777), 'inode': p.stat().st_ino}
            for p in (root / 'home/.dispatch/bin/versions').glob('*/dispatch-helper') if p.is_file()]


def xcode_env(env):
    return {**os.environ, **env, 'HOME': os.environ['PILOT_XCODE_HOME']}


def lane(report, case, uid, build, *, cases=None):
    ios.terminations()
    selectors = [PREFIX + name for name in (cases or (case,))]
    out = report / case
    token = hashlib.sha256(f'{uid}:{case}'.encode()).hexdigest()[:12]
    ios.JOURNAL = Path('/tmp') / f'dt-journal-{token}'
    (out / 'journal-root').write_text(str(ios.JOURNAL) + '\n')
    ios.STAGE = out / 'staging'
    ios.JOURNAL.mkdir(mode=0o700)
    (ios.JOURNAL / 'checkout').symlink_to(ios.ROOT)
    temp = ios.JOURNAL / 'tmp'
    temp.mkdir(mode=0o700)
    os.environ['TMPDIR'] = str(temp.resolve())
    # The fixture process is private; Xcode's controller alone retains its broker HOME.
    env, corpus = ios.replays(SimpleNamespace(live=True, replay=False, capture=False), 'ios')
    root = Path(f'/tmp/sim-{os.getpid()}')
    (out / 'fixture-root').write_text(str(root) + '\n')
    mark = {}
    def stamp(key):
        mark[key] = time.monotonic()
        (out / 'timings.json').write_text(json.dumps(mark, indent=2) + '\n')
    mark['epoch_minus_monotonic'] = time.time() - time.monotonic()
    stamp('begin')
    stop = None
    try:
        # The fixture's sshd allocates two ports by bind/release. Finish that startup before starting another.
        with (report / 'fixture.lock').open('a') as guard:
            fcntl.flock(guard, fcntl.LOCK_EX)
            stamp('fixture_start')
            env, stop = ios.live_fixture(selectors, corpus, env)
            stamp('fixture_ready')
        profile = Path(env['TEST_RUNNER_DISPATCH_LIVE_FIXTURE'])
        assert profile.resolve() == (root / 'live.json').resolve()
        info = json.loads(profile.read_text())
        endpoint = json.loads((root / 'cl/endpoint.json').read_text())
        info = {k: info[k] for k in ('home', 'port', 'alternatePort', 'tmuxSocket')}
        info.update(claudePort=endpoint['port'], simulator=uid, tmp=str((root / 'tmp').resolve()))
        (out / 'ready.json').write_text(json.dumps(info, indent=2) + '\n')
        if sys.stdin.buffer.read(1) != b'G':
            return 1
        stamp('dispatch')
        log = out / 'xctest.log'
        command = ['xcodebuild', '-xctestrun', str(build), '-destination', f'platform=iOS Simulator,id={uid}',
                   *ios.XCTEST_LIMITS, *[f'-only-testing:{selector}' for selector in selectors],
                   '-resultBundlePath', str(out / 'result.xcresult'), 'test-without-building']
        if cases is not None:
            command[1:1] = ['-parallel-testing-enabled', 'NO']  # exactly the two explicit, isolated simulators
        with log.open('x') as stream:
            status = sp.run(command, cwd=ios.ROOT, env=xcode_env(env), stdout=stream, stderr=sp.STDOUT).returncode
        stamp('xcode_returned')
        result = {'exit': status}
        try:
            outcomes = events(log, cases or (case,))
            if cases is None:
                result['outcome'], result['case_s'] = outcomes[case]
            else:
                result['cases'] = outcomes
        finally:
            (out / 'native-result.json').write_text(json.dumps(result) + '\n')
        (out / 'installed.json').write_text(json.dumps(files(root), indent=2) + '\n')
        return int(status != 0 or any(outcome != 'passed' for outcome, _ in outcomes.values()))
    finally:
        try:
            if stop:
                left = stop()
                if left:
                    raise RuntimeError(f'{case}: {left}')
        finally:
            shutil.rmtree(ios.JOURNAL)
            stamp('end')


def sample(report, lanes):
    disk = shutil.disk_usage(report).free
    memory = command('/usr/bin/vm_stat')
    swaps = command('/usr/sbin/sysctl', '-n', 'vm.swapusage')
    # Filesystem free counts actual device allocation; du per lane is an allocated-block estimate, not APFS charge.
    lane_kib = []
    for out, uid, worker in lanes:
        paths = [out, Path.home() / 'Library/Developer/CoreSimulator/Devices' / uid / 'data']
        if worker:
            paths.append(Path(f'/tmp/sim-{worker.pid}'))
        sizes = [int(row.split()[0]) for row in sp.run(['/usr/bin/du', '-sk', *map(str, paths)],
                 capture_output=True, text=True).stdout.splitlines()]
        lane_kib.append(sum(sizes))
    with (report / 'resources.jsonl').open('a') as stream:
        stream.write(json.dumps({'at': time.monotonic(), 'disk_free': disk, 'vm_stat': memory,
                                 'swap': swaps, 'lane_kib': lane_kib}) + '\n')
    if disk < MIN_DISK:
        raise RuntimeError('Disk under 20 GiB; stop')


def main(report, uids, *, full_class=False):
    if len(set(uids)) != 2 or not all(re.fullmatch(r'[0-9A-F-]{36}', uid) for uid in uids):
        raise ValueError('Provide two distinct task-owned simulator UUIDs')
    assignments = plan(full_class)
    report.mkdir(mode=0o700)
    if full_class:
        (report / 'assignments.json').write_text(json.dumps(assignments, indent=2) + '\n')
    derived = ios.ROOT / 'build/ios-overlap'
    lanes = [(report / name, uid, None) for name, uid in zip(assignments, uids)]
    for out, _, _ in lanes:
        out.mkdir(mode=0o700)
    sample(report, lanes)
    # Single immutable build; worker invocations use -xctestrun, not a second Xcode build database.
    start = time.monotonic()
    build_command = ios.xcode_command('DispatchMobile', 'iOS', uids[0], derived)
    build_command += [f'-only-testing:{PREFIX}{case}' for cases in assignments.values() for case in cases]
    if ios.build_xctest(build_command, 'ios', report / 'build.log'):
        return 1
    builds = list((derived / 'Build/Products').glob('DispatchMobile_*.xctestrun'))
    assert len(builds) == 1, builds
    (report / 'build-s.json').write_text(json.dumps(time.monotonic() - start) + '\n')
    sample(report, lanes)
    workers = []
    released = False
    try:
        for (out, uid, _), case in zip(lanes, assignments):
            home = out / 'home'
            home.mkdir(mode=0o700)
            with (out / 'worker.log').open('x') as stream:
                worker = sp.Popen([sys.executable, __file__, str(report), '--lane', case, uid, str(builds[0]),
                                   *(['--full-class'] if full_class else [])],
                                  stdin=sp.PIPE, stdout=stream, stderr=sp.STDOUT, cwd=ios.ROOT,
                                  env=dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home),
                                           PILOT_XCODE_HOME=str(Path.home()), DISPATCH_IOS_PILOT='1'))
            workers.append(worker)
            lanes[len(workers) - 1] = (out, uid, worker)
        ready = [out / 'ready.json' for out, _, _ in lanes]
        while any(worker.poll() is None for worker in workers):
            sample(report, lanes)
            if not released and all(path.exists() and path.read_text().endswith('\n') for path in ready):
                a, b = [json.loads(path.read_text()) for path in ready]
                ports = ('port', 'alternatePort', 'claudePort')
                if any(a[k] == b[k] for k in a) or len({row[k] for row in (a, b) for k in ports}) != 6:
                    raise RuntimeError('fixture namespaces or listener ports collide')
                for worker in workers:
                    worker.stdin.write(b'G'); worker.stdin.close()
                released = True
            if not released and any(worker.poll() is not None for worker in workers):
                raise RuntimeError('lane failed before overlap; no fallback or retry')
            time.sleep(0.5)
        if not released:
            raise RuntimeError('overlap barrier was never released')
        return int(any(worker.returncode for worker in workers))
    finally:
        for worker in workers:
            if worker.stdin and not worker.stdin.closed:
                worker.stdin.close()
            if worker.poll() is None:
                # EOF releases the waiting lane, but after dispatch only the owned runner is interrupted.
                if released:
                    worker.send_signal(2)
                worker.wait()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('report', type=Path)
    parser.add_argument('simulators', nargs='*')
    parser.add_argument('--lane', nargs=3)
    parser.add_argument('--full-class', action='store_true', help='Shard the entire live ChatSessionTests class')
    args = parser.parse_args()
    if args.lane:
        case, uid, build = args.lane
        cases = plan(args.full_class)[case] if args.full_class else None
        if not args.full_class and case not in CASES:
            parser.error(f'Unknown probe lane: {case}')
        sys.exit(lane(args.report.resolve(), case, uid, Path(build), cases=cases))
    sys.exit(main(args.report.resolve(), args.simulators, full_class=args.full_class))
