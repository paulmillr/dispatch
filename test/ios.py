#!/usr/bin/env python3
"""Run Dispatch for iPhone and iPad's unit tests (DispatchMobileTests) on an iOS simulator, or Apple Watch's on a
watch one.

usage: test/run.sh --platform ios|watch [TESTS...] [--suite fast|full|exhaustive] [--simulator NAME] [--list]

The simulator is an iPhone by default (iPhone Air); --simulator or DISPATCH_IOS_SIMULATOR names another, an iPad for
the iPad run (`DISPATCH_IOS_SIMULATOR="iPad Pro 11-inch (M5)" test/run.sh --platform ios`). The same cases run on
both: those that only mean something on one of them skip on the other (XCTSkip), so a run reports them as skipped.

Selection follows test/suites.json like the Mac runner: its DispatchMobileTests/<Class>/<test> entries classify the
iPhone cases, unclassified cases run in full and exhaustive only, and the default suite is fast. The release tooling's
Python unit tests (test/ios-release.test.py: signing, the release check, device discovery) run first, on the Mac, as
DispatchMobileScripts/<Class>/<test> entries. The run fails when
a selected case did not run (a stale manifest entry or selector) or a case ran that the manifest does not know in a
fast run. Needs no desktop and takes no focus: the simulator runs headless.

--platform watch runs Dispatch for Apple Watch's (DispatchWatchTests, docs/watch.md) the same way, classified as
DispatchWatchTests/<Class>/<test>: no Python cases, no SSH engine, and the watch needs no paired phone.

Cases replay their recordings (docs/replay.md) from replays/ios/<TestFile>/<test>/, the iPhone and iPad's own corpus
beside the Mac's; devices/<simulator hash>/ holds overrides for device-specific recorded paths.
A case without a recording runs live. --capture records live cases into build/ios-captures/ and stores
passed cases in the device's corpus. For concurrent captures, pass a different --captures directory to each run; --replay replays only that capture's cases, --live ignores the corpus.
"""
import argparse
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time
import unittest
import uuid

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / 'scripts'))
from ios_simulator import find_simulator  # noqa: E402
# Recordings name this run's paths (fixture worlds, the capture staging): the checkout is seen through a link in one
# private root, the same on every Mac and in every run (test/xcode.py's).
JOURNAL = Path('/tmp/dt-journal')
CORPUS = ROOT / 'replays/ios'
STAGE = ROOT / 'build/ios-captures'
# The capture tool (dispatch-helper capture store), the Debug helper the phone's build bundles.
TOOL = ROOT / 'build/helper-rust/bin/darwin-arm64'
TARGET = 'DispatchMobileTests'
SCRIPTS = 'DispatchMobileScripts'
SCRIPT_TESTS = ROOT / 'test/ios-release.test.py'
SUITES = ('fast', 'full', 'exhaustive')
# --platform: (XCTest bundle, Python cases or None, scheme, simctl platform, simulator variable, its default, name)
PLATFORMS = {
    'ios': (TARGET, SCRIPTS, 'DispatchMobile', 'iOS', 'DISPATCH_IOS_SIMULATOR', 'iPhone Air', 'iOS'),
    'watch': ('DispatchWatchTests', None, 'DispatchWatch', 'watchOS', 'DISPATCH_WATCH_SIMULATOR',
              'Apple Watch Series 12 (46mm)', 'Apple Watch'),
}


def manifest():
    data = json.loads((ROOT / 'test/suites.json').read_text())
    cases = {case: tier for case, tier in data['cases'].items() if case.split('/')[0] in (TARGET, SCRIPTS)}
    for case, tier in cases.items():
        if tier not in SUITES or len(case.split('/')) != 3:
            raise SystemExit('Invalid suite manifest entry: ' + case)
    return cases


def normalize(selector):
    parts = selector.removesuffix('()').split('/')
    if parts[0] not in (TARGET, SCRIPTS):
        parts.insert(0, TARGET)
    if not 1 <= len(parts) <= 3 or any(not re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', part) for part in parts):
        raise SystemExit('Invalid XCTest identifier: ' + selector)
    return '/'.join(parts)


def script_tests():
    """{DispatchMobileScripts/<Class>/<test>: test} of the release tooling's unittest module."""
    spec = importlib.util.spec_from_file_location('ios_release_tests', SCRIPT_TESTS)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    found = {}
    pending = [unittest.defaultTestLoader.loadTestsFromModule(module)]
    while pending:
        for test in pending.pop():
            if isinstance(test, unittest.TestSuite):
                pending.append(test)
            else:
                found[f'{SCRIPTS}/{type(test).__name__}/{test._testMethodName}'] = test
    return found


def run_script_tests(selectors, everything):
    """Runs the selected script tests in this process: {case: passed|failed}."""
    tests = script_tests()
    chosen = {case: test for case, test in tests.items()
              if everything or any(case == selector or case.startswith(selector + '/') for selector in selectors)}
    ran = {}
    for case, test in sorted(chosen.items()):
        result = unittest.TestResult()
        test.run(result)
        ran[case] = 'passed' if result.wasSuccessful() else 'failed'
        for _, trace in result.failures + result.errors:
            print(f'{case}:\n{trace}')
    return ran


def terminations():
    """SIGTERM and SIGHUP (a leg's timeout, a closed session) end the run through its `finally`s, as Ctrl-C does, so
    the live fixture it started (/tmp/sim-<pid>, its sshd) and the journal are taken down, not left behind."""
    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, lambda received, _: sys.exit(128 + received))


# A failure otherwise has xcodebuild gather a simulator sysdiagnose, which waits out its 600 s timeout.
XCTEST_LIMITS = ['-collect-test-diagnostics', 'never', '-test-timeouts-enabled', 'YES',
                 '-maximum-test-execution-time-allowance', '120']


def xcode_command(scheme, simulator_platform, udid, derived_data):
    return ['xcodebuild', '-project', 'DispatchMobile.xcodeproj', '-scheme', scheme, '-configuration', 'Debug',
               '-destination', f'platform={simulator_platform} Simulator,id={udid}',
               # ./build.sh --ios's DerivedData: not the Mac's build/, whose build database one build at a time holds.
               '-derivedDataPath', derived_data, 'COMPILER_INDEX_STORE_ENABLE=NO',
               *XCTEST_LIMITS]


def build_xctest(command, platform, log):
    # Framework and project generation share checkout files. Serialize preparation/builds; testing uses
    # each device's DerivedData and journal and can overlap the other device's work.
    lock = ROOT / 'build/ios-build.lock'
    lock.parent.mkdir(parents=True, exist_ok=True)
    with lock.open('w') as guard:
        fcntl.flock(guard, fcntl.LOCK_EX)
        # XcodeGen, the Rust toolchain's iOS targets, the helper's locked crates and its XCFramework, which Xcode resolves
        # for every scheme of DispatchMobile.xcodeproj (the watch's too) before any build script. Asks once before any download.
        mobile_env = dict(os.environ, CONFIGURATION='Debug', DISPATCH_MOBILE_PLATFORM='iphonesimulator')
        subprocess.run(['bash', 'scripts/setup.sh', '--mobile'], cwd=ROOT, env=mobile_env, check=True)
        if platform == 'ios':
            # Xcode resolves the binary framework before the app's build script can replace it.
            subprocess.run(['python3', 'scripts/build-mobile-ssh.py', '--platform', 'iphonesimulator', '--profile', 'local'],
                           cwd=ROOT, env=mobile_env, check=True)
        subprocess.run(['python3', 'scripts/generate-project.py', '--mobile'], cwd=ROOT, check=True)
        with log.open('w') as stream:
            built = subprocess.run([*command, 'build-for-testing'], cwd=ROOT, stdout=stream,
                                   stderr=subprocess.STDOUT).returncode
    return built


def main():
    global TARGET, SCRIPTS, JOURNAL, STAGE, CORPUS
    terminations()
    parser = argparse.ArgumentParser(prog='test/run.sh', description=__doc__.split('\n\n')[0])
    parser.add_argument('--platform', choices=PLATFORMS, default='ios',
                        help="ios (default), or watch for Dispatch for Apple Watch's DispatchWatchTests")
    parser.add_argument('tests', nargs='*', help='Explicit Class or Class/testMethod identifiers (cannot combine with --suite)')
    parser.add_argument('--suite', choices=SUITES, help='Default: fast')
    parser.add_argument('--simulator', metavar='NAME',
                        help='Name or UDID; a booted one, then the newest runtime, when several share the name '
                             '(default: DISPATCH_IOS_SIMULATOR or iPhone Air, an iPhone or an iPad; '
                             'DISPATCH_WATCH_SIMULATOR or Apple Watch Series 12 (46mm) for watch)')
    parser.add_argument('--list', action='store_true', help='Show the selection without building')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--capture', action='store_true', help='Record the live cases in build/ios-captures/<TestFile>/<test>/ '
                      '(failed ones too); store the passed ones in replays/ios/')
    mode.add_argument('--replay', action='store_true', help="Replay only build/ios-captures' cases, each from its own "
                      'journal (failed ones too: they reproduce their failure; one without a journal fails)')
    parser.add_argument('--live', action='store_true', help='Run every case live, ignoring replays/ios/')
    parser.add_argument('--derived-data', metavar='PATH',
                        help="xcodebuild's DerivedData (default: build/ios); another keeps parallel runs "
                             'apart')
    parser.add_argument('--captures', type=Path, default=STAGE, help='Capture staging for this device')
    parser.add_argument('--corpus', type=Path, default=CORPUS, help='Replay corpus (capture writes passed cases here)')
    args = parser.parse_args()
    platform = args.platform
    TARGET, SCRIPTS, scheme, simulator_platform, variable, default, name = PLATFORMS[platform]
    args.simulator = args.simulator or os.environ.get(variable, default)
    recording_name = args.simulator
    if re.fullmatch(r'[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}', args.simulator):
        listing = json.loads(subprocess.check_output(['xcrun', 'simctl', 'list', 'devices', 'available', '--json'], text=True))
        recording_name = next((device['name'] for devices in listing['devices'].values() for device in devices
                               if device['udid'].lower() == args.simulator.lower()), args.simulator)
    device = hashlib.sha256((platform + ':' + recording_name).encode()).hexdigest()[:12]
    args.device = device
    args.derived_data = args.derived_data or 'build/ios'
    JOURNAL = Path('/tmp') / ('dt-journal' if platform == 'ios' and recording_name == default
                                                 else 'dt-journal-' + device)
    STAGE, CORPUS = args.captures.resolve(), args.corpus.resolve()
    if args.suite and args.tests:
        parser.error('Choose explicit test identifiers or --suite, not both')
    cases = manifest()
    suite = 'explicit' if args.tests else args.suite or 'fast'
    if args.tests:
        selectors = [normalize(test) for test in args.tests]
    elif suite == 'fast':
        selectors = sorted(case for case, tier in cases.items() if tier == 'fast')
    else:
        # Every case in the bundle: classified ones up to this suite are what must have run.
        selectors = []
    allowed = {case for case, tier in cases.items() if SUITES.index(tier) <= SUITES.index(suite)} if suite in SUITES else set()
    print(f'{name} XCTest suite: {suite}; selected: {len(selectors) or "whole bundle"}; simulator: {args.simulator}',
          flush=True)
    if args.list:
        for selector in selectors:
            print(selector)
        return 0
    if not selectors and suite == 'fast':
        raise SystemExit(f'No fast {name} cases in test/suites.json')
    xctest = [selector for selector in selectors if selector.split('/')[0] == TARGET]
    scripts = [selector for selector in selectors if selector.split('/')[0] == SCRIPTS]
    script_started = time.monotonic()
    ran = run_script_tests(scripts, everything=suite in ('full', 'exhaustive')) if SCRIPTS else {}
    if ran:
        failed_scripts = sum(result == 'failed' for result in ran.values())
        print(f'Release tooling (Python): {len(ran)} cases, {failed_scripts} failed in '
              f'{time.monotonic() - script_started:.1f}s', flush=True)
    if (args.tests or suite == 'fast') and not xctest:
        return finish(ran, selectors, allowed, cases, suite, 0, None, '', name=name)

    udid, description = find_simulator(args.simulator, platform=simulator_platform)
    print(f'Simulator: {description} {udid}', flush=True)
    log = ROOT / 'build/logs' / f'{platform}-test-{time.strftime("%Y%m%d-%H%M%S")}-{device}.log'
    log.parent.mkdir(parents=True, exist_ok=True)
    command = xcode_command(scheme, simulator_platform, udid, args.derived_data)
    command += [f'-only-testing:{selector}' for selector in xctest]
    started = time.monotonic()
    built = build_xctest(command, platform, log)
    if built:
        return finish(ran, selectors, allowed, cases, suite, built, log,
                      log.read_text(errors='replace'), name=name, build_failed=True)
    command.append('test-without-building')
    shutil.rmtree(JOURNAL, ignore_errors=True)
    JOURNAL.mkdir(mode=0o700)
    (JOURNAL / 'checkout').symlink_to(ROOT)
    environment, corpus = replays(args, platform) if platform == 'ios' else ({}, None)
    environment, stop = live_fixture(xctest, corpus, environment) if platform == 'ios' else (dict(os.environ), None)
    left = []
    try:
        with log.open('a') as stream:
            status = subprocess.run(command, cwd=ROOT, env=environment, stdout=stream, stderr=subprocess.STDOUT).returncode
    finally:
        if stop:
            left = stop()
        shutil.rmtree(JOURNAL, ignore_errors=True)
    # Only the iOS run captures (replays()): a watch run's staging is another run's, not its own to store.
    if args.capture and platform == 'ios' and not store(CORPUS / 'devices' / args.device):
        left.append('some passed cases were not stored in replays/ios (above)')
    text = log.read_text(errors='replace')
    outcome = re.compile(r"Test Case '-\[" + TARGET + r"\.(\w+) (\w+)\]' (passed|failed|skipped)")
    for match in outcome.finditer(text):
        ran[f'{TARGET}/{match[1]}/{match[2]}'] = match[3]
    return finish(ran, selectors, allowed, cases, suite, status, log, text, started, name, left, xctest=True)


def replays(args, platform):
    """The tests' replay settings and the corpus they replay from (None: every case live). A capture stages into
    build/ios-captures (it must be empty: move an earlier one away to keep it); a replay of it stores that capture's
    cases, failed ones too, into a scratch corpus of its own and requires every selected case to replay."""
    linked = lambda path: str(JOURNAL / 'checkout' / path.relative_to(ROOT))
    # The unit tests' host app saves nothing, as the UI tests launch it: hosts an earlier live run saved on the simulator
    # would start a helper outside any case (docs/ios.md, Debug hooks).
    environment = {'DISPATCH_MOBILE_STORE': 'memory'}
    corpus = None
    if not args.live and not args.replay:
        # Most recordings work on either device. A recording that includes the installed payload's path
        # belongs to that device's stable journal root; its override wins over the common corpus.
        corpus = ROOT / 'build/ios-replay' / str(uuid.uuid4())
        corpus.mkdir(parents=True)
        for source in (CORPUS, CORPUS / 'devices' / args.device):
            if not source.exists():
                continue
            for group in source.iterdir():
                if not group.is_dir() or group.name == 'devices':
                    continue
                target = corpus / group.name
                target.mkdir(exist_ok=True)
                for case in group.iterdir():
                    link = target / case.name
                    if link.is_symlink():
                        link.unlink()
                    link.symlink_to(case)
    if args.capture:
        if STAGE.exists() and any(STAGE.iterdir()):
            raise SystemExit('build/ios-captures holds an earlier capture: move it away to keep it, or delete it')
        STAGE.mkdir(parents=True, exist_ok=True, mode=0o700)
        (STAGE / 'tests.json').write_text(json.dumps(test_files(), indent=1, sort_keys=True) + '\n')
        environment.update(DISPATCH_TEST_CAPTURE='1', DISPATCH_CAPTURE=linked(STAGE) + '/helper-%p.rpl.zst')
    if args.replay:
        corpus = ROOT / 'build/ios-replay' / str(uuid.uuid4())
        corpus.mkdir(parents=True)
        store(corpus, failed=True)
        environment['DISPATCH_REPLAY_REQUIRED'] = '1'
    # The Mac runner's test root: the app's installed bundle is seen through one link in it (Mobile/Shared/System.swift).
    environment['DISPATCH_TEST_ROOT'] = str(JOURNAL)
    if corpus:
        environment['DISPATCH_REPLAYS'] = linked(corpus)
    else:
        environment['DISPATCH_LIVE'] = '1'
    return {'TEST_RUNNER_' + key: value for key, value in environment.items()}, corpus


def store(corpus, failed=False):
    """The capture's passed cases (`failed`: all of them) into `corpus` (capture store); prints what it left out."""
    stored = subprocess.run([str(TOOL), 'capture', 'store', str(STAGE), str(corpus)] + (['--failed'] if failed else []),
                            stdout=subprocess.PIPE, text=True)
    print(''.join(line + '\n' for line in stored.stdout.splitlines() if not line.startswith('pass\t')), end='', flush=True)
    return stored.returncode == 0


def test_files():
    """{class: the file declaring it, without .swift} for the bundle's test sources (as the bundle's Corpus reads them)."""
    files = {}
    for folder in ('Mobile/Tests', 'DispatchTests'):
        for path in sorted((ROOT / folder).rglob('*.swift')):
            for name in re.findall(r'^\s*(?:@\w+\s+)*(?:final\s+)?class\s+(\w+)\s*:', path.read_text(), re.M):
                files[name] = path.stem
    return files


def unrecorded(selectors, corpus):
    """The selected cases (none selected: every one) of the bundle's test sources without a recording in `corpus`
    (None: all of them), as Class/test."""
    lack = set()
    for path in sorted((ROOT / 'Mobile/Tests').glob('*.swift')):
        owner = None
        for line in path.read_text().splitlines():
            if found := re.match(r'\s*(?:@\w+\s+)*(?:final\s+)?class\s+(\w+)\s*:\s*(?:RecordedCase|XCTestCase)\b', line):
                owner = found[1]
            elif found := re.match(r'\s*extension\s+(\w+)\b', line):
                owner = found[1]
            elif (found := re.match(r'\s*(?:@\w+\s+)*func (test\w*)\(\)', line)) and owner:
                case = f'{TARGET}/{owner}/{found[1]}'
                if selectors and not any(case == s or case.startswith(s + '/') for s in selectors):
                    continue
                if not (corpus and next((corpus / path.stem / found[1]).glob('link-*-0.rpl.zst'), None)):
                    lack.add(f'{owner}/{found[1]}')
    return lack


def live_fixture(selectors, corpus, extra, *, readback=None):
    """Cases on a real helper route (TestSupport.world, open, shell, linked, fixture…, ask) need this Mac as their
    host: when the selection (none: the whole bundle) has one and TEST_RUNNER_DISPATCH_LIVE_FIXTURE names none, start
    scripts/mobile-live-fixture.py with its serve loop and export its live.json. Returns the tests' environment and the
    fixture's stop (None when nothing was started), which says what the run left changed on the host: the cases share
    it, so one that leaves a change behind would decide how the next ones go. A case that replays needs no host."""
    live = re.compile(r'TestSupport\.(?:world|open|shell|linked|fixture\w*|ask)\(')
    classes = {name for path in (ROOT / 'Mobile/Tests').glob('*.swift') if live.search(text := path.read_text())
               for name in re.findall(r'\bclass (\w+)\s*:', text)}
    environment = dict(os.environ, **extra)
    if os.environ.get('TEST_RUNNER_DISPATCH_LIVE_FIXTURE') or not any(
            case.split('/')[0] in classes for case in unrecorded(selectors, corpus)) or 'TEST_RUNNER_DISPATCH_REPLAY_REQUIRED' in extra:
        return environment, None
    root = f'/tmp/sim-{os.getpid()}'
    script = [sys.executable, str(ROOT / 'scripts/mobile-live-fixture.py')]
    password = any(case.split('/')[0] == 'HostStatsSheetTests' or
                   case == 'WatchRequestServerTests/testALockedPhoneServesAPasswordHost' or
                   case == 'HostHoldTests/testALockedPhoneHoldsAPasswordHostButNotAFaceIDOne'
                   for case in unrecorded(selectors, corpus))
    if readback is None:
        readback = any(case.endswith('/testModelReadbackFailurePreservesTheReportedSelection')
                       for case in unrecorded(selectors, corpus))
    if subprocess.run([*script, 'start', root, *(['--password'] if password else []),
                       *(['--readback-relay'] if readback else [])], cwd=ROOT, stdout=subprocess.DEVNULL).returncode:
        # A start that failed half way leaves its sshd running: stop ends what it began.
        subprocess.run([*script, 'stop', root], cwd=ROOT, check=False)
        raise SystemExit('The live fixture did not start (above)')
    serve = subprocess.Popen([*script, 'serve', root], cwd=ROOT, stdout=subprocess.DEVNULL)
    print(f'Live fixture: {root}', flush=True)

    def state():
        return json.loads(subprocess.run([*script, 'state', root], cwd=ROOT, check=True, capture_output=True,
                                         text=True).stdout)
    before = state()

    def stop():
        after = state()
        # The agent's side of the run (fixture logs, requests, transcripts) outlives the root, next to the run's log.
        try:
            shutil.copytree(root, ROOT / 'build/logs' / f'fixture-{os.getpid()}', symlinks=True, ignore=lambda folder, names: [
                name for name in names if not os.path.isdir(os.path.join(folder, name)) and not name.endswith(('.log', '.jsonl'))])
        except (shutil.Error, OSError) as error:
            print(f'fixture logs not all kept: {str(error)[:300]}', flush=True)
        kept = STAGE / 'remote-helper' / f'fixture-{os.getpid()}'
        stopped = subprocess.run([*script, 'stop', root, '--captures', str(kept)], cwd=ROOT, check=False)
        if stopped.returncode:
            serve.terminate()  # The root stays on export failure: its serve loop would otherwise wait forever.
        serve.wait(timeout=10)
        problems = [] if stopped.returncode == 0 else [f'live fixture teardown failed; evidence retained at {root}']
        return problems + [f'the run left the live fixture changed: {part} {sorted(set(after[part]) ^ set(before[part]))}'
                if isinstance(before[part], list) else
                f'the run left the live fixture changed: {part} ' + ', '.join(
                    sorted(key for key in before[part].keys() | after[part].keys()
                           if before[part].get(key) != after[part].get(key)))
                for part in before if before[part] != after[part]]
    return dict(environment, TEST_RUNNER_DISPATCH_LIVE_FIXTURE=f'{root}/live.json'), stop


def build_errors(text, limit=40):
    """The compiler's and linker's error lines of a failed build's log, each once, then xcodebuild's list of the build
    commands that failed."""
    errors = []
    for line in text.splitlines():
        line = line.rstrip()
        if re.search(r'(^|: )(fatal )?error: ', line) and not line.lstrip().startswith(('|', '`-')) and line not in errors:
            errors.append(line)
    marker = 'The following build commands failed:'
    failed = text[text.rfind(marker):].splitlines() if marker in text else []
    return errors[:limit] + ([f'... {len(errors) - limit} more'] if len(errors) > limit else []) + failed


def finish(ran, selectors, allowed, cases, suite, status, log, text, started=None, name='iPhone', left=(), build_failed=False,
           xctest=False):
    """Prints the run's outcome and returns its exit status: non-zero for a failed build, a failed or missing case, a
    test run that executed no XCTest case, or anything the run left changed. The last line says FAILED for each of
    them, so output cut to its tail still tells."""
    failed = sorted(case for case, result in ran.items() if result == 'failed')
    problems = list(left)
    missing = [selector for selector in selectors if not any(case == selector or case.startswith(selector + '/') for case in ran)]
    if build_failed:
        # Nothing of the bundle ran: the build's errors are the run's outcome, not every selected case on its own line.
        print(f'{name} test build failed (xcodebuild exit status {status}):')
        for line in build_errors(text):
            print('  ' + line)
        problems.append(f'the test build failed; {len(missing)} selected cases did not run')
    else:
        problems += ['selected but did not run: ' + selector for selector in missing]
        if xctest and not any(case.split('/')[0] == TARGET for case in ran):
            problems.append(f'no {TARGET} case ran')
        if suite in ('full', 'exhaustive'):
            problems += ['classified but did not run: ' + case for case in sorted(allowed - set(ran))]
    unclassified = sorted(set(ran) - set(cases))
    if suite == 'fast':
        problems += ['ran but is not in test/suites.json: ' + case for case in unclassified]
    for line in failed:
        print('FAILED ' + line)
    for problem in problems:
        print(problem)
    counts = {result: list(ran.values()).count(result) for result in ('passed', 'failed', 'skipped')}
    python = sum(case.split('/')[0] == SCRIPTS for case in ran)
    timing = f' in {time.monotonic() - started:.0f}s' if started is not None else ''
    if log is not None:
        print(f'Log: {os.path.relpath(log)}')
    if status and not ran and not build_failed:
        for line in text.splitlines()[-15:]:
            print('  ' + line)
    code = 1 if status or failed or problems else 0
    if build_failed:
        verdict = 'FAILED: the test build failed'
    elif code:
        verdict = 'FAILED' + (f' (xcodebuild exit status {status})' if status else '') + (f', {len(problems)} problems' if problems else '')
    else:
        verdict = 'OK'
    print(f"{name} tests: {len(ran)} cases ({len(ran) - python} XCTest, {python} Python), {counts['passed']} passed, "
          f"{counts['failed']} failed, {counts['skipped']} skipped{timing}"
          + (f'; {len(unclassified)} unclassified' if unclassified else '') + f'; {verdict}', flush=True)
    return code


if __name__ == '__main__':
    sys.exit(main())
