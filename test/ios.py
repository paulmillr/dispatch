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
from concurrent.futures import ThreadPoolExecutor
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
import threading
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
# The capture tool (dispatch-helper capture store): the Debug helper built with captures, from its own variant. The
# shared bin/ holds whatever was built last, and a Release build (vm.py's host build) replaces it with one that has no
# `capture` (seen: a Mac suite running beside an iPhone capture stored nothing).
TOOL = next((path for path in (ROOT / 'build/helper-rust/variants/local-capture/darwin-arm64',
                               ROOT / 'build/helper-rust/bin/darwin-arm64') if path.is_file()),
            ROOT / 'build/helper-rust/bin/darwin-arm64')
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
        # XcodeGen, the Rust toolchain's iOS targets and the helper's XCFramework, which Xcode resolves
        # for every scheme of DispatchMobile.xcodeproj (the watch's too) before any build script. Asks once before any download.
        mobile_env = dict(os.environ, CONFIGURATION='Debug', DISPATCH_MOBILE_PLATFORM='iphonesimulator')
        phases = []
        def phase(name, run):
            started = time.monotonic()
            result = run()
            phases.append(f'{name} {time.monotonic() - started:.1f}s')
            return result
        phase('setup', lambda: subprocess.run(['bash', 'scripts/setup.sh', '--mobile'], cwd=ROOT, env=mobile_env, check=True))
        if platform == 'ios':
            # Xcode resolves the binary framework before the app's build script can replace it.
            phase('helper', lambda: subprocess.run(['python3', 'scripts/build-mobile-ssh.py', '--platform', 'iphonesimulator',
                                                    '--profile', 'local'], cwd=ROOT, env=mobile_env, check=True))
        phase('project', lambda: subprocess.run(['python3', 'scripts/generate-project.py', '--mobile'], cwd=ROOT, check=True))
        with log.open('w') as stream:
            built = phase('build', lambda: subprocess.run([*command, 'build-for-testing'], cwd=ROOT, stdout=stream,
                                                          stderr=subprocess.STDOUT).returncode)
        # Where a run's time goes before its tests (docs/benchmarks.md keeps no iPhone recipe for this).
        print('Preparation: ' + ', '.join(phases), flush=True)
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
    parser.add_argument('--shards', default=os.environ.get('DISPATCH_IOS_SHARDS', 'auto'),
                        help='Number of parallel iOS simulators (auto, or 1..8; default auto on ios)')
    parser.add_argument('--simulators', metavar='LIST',
                        help='Comma-separated simulator names/UDIDs to use for shards instead of auto-created shard simulators')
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
    shard_count = resolve_shard_count(args.shards, platform, args, xctest, suite)
    if shard_count > 1:
        with Simulators() as simulators:
            return run_sharded(args, platform, scheme, simulator_platform, udid, recording_name, name,
                               selectors, allowed, cases, suite, ran, xctest, shard_count, simulators)
    return run_single(args, platform, scheme, simulator_platform, udid, name,
                      selectors, allowed, cases, suite, ran, xctest)


def run_single(args, platform, scheme, simulator_platform, udid, name,
               selectors, allowed, cases, suite, ran, xctest):
    log = ROOT / 'build/logs' / f'{platform}-test-{time.strftime("%Y%m%d-%H%M%S")}-{args.device}.log'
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
    outcome = re.compile(r"Test Case '-\[" + TARGET + r"\.(\w+) (\w+)\]' (passed|failed|skipped)(?: \(([\d.]+) seconds\))?")
    durations = {}
    for match in outcome.finditer(text):
        cls = match[1]
        ran[f'{TARGET}/{cls}/{match[2]}'] = match[3]
        if match[4] is not None:
            durations[cls] = durations.get(cls, 0.0) + float(match[4])
    if platform == 'ios' and durations:
        save_ios_timings(durations)
    return finish(ran, selectors, allowed, cases, suite, status, log, text, started, name, left, xctest=True)


def discover_ios_classes(root=ROOT):
    """Discover all DispatchMobileTests classes from project-mobile.yml sources and test/suites.json."""
    pm = (root / 'project-mobile.yml').read_text()
    block = re.search(r'^  DispatchMobileTests:\n(.*?)(?=^  \w+:|\Z)', pm, re.M | re.S)
    paths = []
    if block:
        sources = re.search(r'^\s+sources:\n(.*?)(?=^\s+\w+:|\Z)', block.group(1), re.M | re.S)
        if sources:
            for line in sources.group(1).splitlines():
                stripped = line.strip()
                if stripped.startswith('- path:'):
                    folder = root / stripped.split(':', 1)[1].strip()
                    if folder.is_dir():
                        paths.extend(sorted(folder.rglob('*.swift')))
                elif stripped.startswith('- ') and stripped.endswith('.swift'):
                    item = root / stripped[2:].strip()
                    if item.is_file():
                        paths.append(item)
    class_re = re.compile(r'\s*(?:@\w+\s+)*(?:final\s+)?class\s+(\w+)\s*:\s*(\w+)')
    bases = {}
    for path in paths:
        for cls_name, base in class_re.findall(path.read_text()):
            bases[cls_name] = base
    test_bases = {'XCTestCase'}
    for _ in bases:
        test_bases |= {cls_name for cls_name, base in bases.items() if base in test_bases}
    classes = set()
    counts = {}
    for path in paths:
        owner = None
        for line in path.read_text().splitlines():
            decl = (found := class_re.match(line)) and found[2] in test_bases and found
            ext = (found := re.match(r'\s*extension\s+(\w+)\b', line)) and found[1] in test_bases and found
            if decl or ext:
                owner = (decl or ext)[1]
                classes.add(owner)
            elif owner and re.match(r'\s*(?:@\w+\s+)?func\s+(test\w+)\s*\(\s*\)', line):
                counts[owner] = counts.get(owner, 0) + 1
    for case in manifest():
        parts = case.split('/')
        if parts[0] == TARGET and len(parts) >= 2:
            classes.add(parts[1])
            counts.setdefault(parts[1], 1)
    # Only classes with test methods of their own: an `-only-testing` naming a base class (RecordedCase) or XCTestCase
    # itself (test support extends it) made XCTest throw while building the suite, and that lane ran nothing.
    classes = {cls for cls in classes if counts.get(cls, 0) > 0 and cls != 'XCTestCase'}
    return sorted(classes), counts


def live_fixture_classes(root=ROOT):
    live = re.compile(r'TestSupport\.(?:world|open|shell|linked|fixture\w*|ask)\(')
    return {cls_name for path in (root / 'Mobile/Tests').glob('*.swift') if live.search(text := path.read_text())
            for cls_name in re.findall(r'\bclass (\w+)\s*:', text)}


def ios_timings_path(root=ROOT):
    return root / 'build/logs/ios-timings.json'


def load_ios_timings(root=ROOT):
    path = ios_timings_path(root)
    try:
        data = json.loads(path.read_text())
        return {k: float(v) for k, v in data.items() if isinstance(v, (int, float))} if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def save_ios_timings(durations, root=ROOT):
    path = ios_timings_path(root)
    merged = load_ios_timings(root)
    merged.update(durations)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix('.tmp')
    try:
        tmp.write_text(json.dumps(merged, indent=2, sort_keys=True) + '\n')
        tmp.replace(path)
    except OSError:
        tmp.unlink(missing_ok=True)


def resolve_shard_count(raw, platform, args, xctest, suite):
    if platform != 'ios' or args.capture or args.replay:
        return 1
    if raw == 'auto':
        if suite == 'explicit' and len({s.split('/')[1] for s in xctest if len(s.split('/')) >= 2}) < 4:
            return 1
        cpus = os.cpu_count() or 4
        return min(4, max(1, cpus // 4))
    try:
        count = int(raw)
    except ValueError:
        raise SystemExit(f'Invalid --shards value: {raw} (use auto or 1..8)')
    if not 1 <= count <= 8:
        raise SystemExit(f'Invalid --shards value: {raw} (use auto or 1..8)')
    return count


def plan_ios_shards(class_selectors, count, timings=None, live_classes=None, primary_only=None, case_counts=None,
                    class_cases=None, recorded=None):
    """Longest-processing-time class partition across `count` iOS simulator lanes. A class heavier than a lane's share
    whose cases are known (`class_cases`: its case selectors) is split into pieces of its cases, so one slow class
    (ChatThreadWindowTests: 8 cases, three minutes) no longer makes the whole run's longest lane."""
    timings = timings or {}
    live_classes = live_classes or set()
    primary_only = primary_only or set()
    case_counts = case_counts or {}
    class_cases = class_cases or {}
    # `recorded`: the case selectors with a recording. Only those must run on the primary lane (their journal root);
    # a pinned class's other cases are free like any class's.
    recorded = recorded or set()
    if count <= 1 or len(class_selectors) <= 1:
        return [dict(class_selectors)], [sum(timings.get(c, 1.0) for c in class_selectors)]
    count = min(count, len(class_selectors))
    weights = {}
    for cls, sels in class_selectors.items():
        timed = [timings[case] for case in class_cases.get(cls, []) if case in timings]
        if timed and len(timed) == len(class_cases[cls]):
            weights[cls] = max(0.1, sum(timed))
        elif cls in timings:
            weights[cls] = max(0.1, float(timings[cls]))
        else:
            n = case_counts.get(cls, len(sels))
            weights[cls] = max(12.0, 2.5 * n) if cls in live_classes else max(1.0, 0.25 * n)
    def part(cases_of, whole, weight):
        # A piece's weight: its cases' own times when every one is known, else its share of the class's.
        timed = [timings[case] for case in cases_of if case in timings]
        return max(0.1, sum(timed)) if len(timed) == len(cases_of) else weight * len(cases_of) / len(whole)
    share = sum(weights.values()) / count
    for cls in [c for c in list(class_selectors) if c in primary_only and recorded and class_cases.get(c)
                and any(case not in recorded for case in class_cases[c])]:
        cases_of, weight = sorted(class_cases[cls]), weights.pop(cls)
        kept = [case for case in cases_of if case in recorded]
        free = [case for case in cases_of if case not in recorded]
        class_selectors = {k: v for k, v in class_selectors.items() if k != cls}
        primary_only = (primary_only - {cls}) | ({f'{cls}#recorded'} if kept else set())
        if kept:
            class_selectors[f'{cls}#recorded'] = kept
            weights[f'{cls}#recorded'] = part(kept, cases_of, weight)
        if free:
            class_selectors[f'{cls}#live'] = free
            weights[f'{cls}#live'] = part(free, cases_of, weight)
            class_cases[f'{cls}#live'] = free
    share = sum(weights.values()) / count
    for cls in [c for c in list(class_selectors) if c not in primary_only and weights[c] > share and len(class_cases.get(c, [])) > 1]:
        cases_of, weight = sorted(class_cases[cls]), weights.pop(cls)
        class_selectors = {k: v for k, v in class_selectors.items() if k != cls}
        pieces = min(count, len(cases_of), max(2, -(-int(weight) // max(1, int(share)))))
        for index in range(pieces):
            piece = cases_of[index::pieces]
            class_selectors[f'{cls}#{index + 1}'] = piece
            weights[f'{cls}#{index + 1}'] = part(piece, cases_of, weight)
    shards = [{} for _ in range(count)]
    loads = [0.0] * count
    for cls in sorted(c for c in class_selectors if c in primary_only):
        shards[0][cls] = class_selectors[cls]
        loads[0] += weights[cls]
    for cls in sorted((c for c in class_selectors if c not in primary_only), key=lambda c: (-weights[c], c)):
        idx = min(range(count), key=lambda i: (loads[i], i))
        shards[idx][cls] = class_selectors[cls]
        loads[idx] += weights[cls]
    # Drop empty shards if primary_only absorbed everything.
    non_empty = [(s, l) for s, l in zip(shards, loads) if s]
    return [s for s, _ in non_empty], [l for _, l in non_empty]


def ensure_shard_simulators(primary_udid, base_name, count, explicit=None, run=subprocess.run):
    """Return `count` distinct simulator UDIDs: primary_udid + reused/created shard simulators."""
    if explicit:
        wanted = [item.strip() for item in explicit.split(',') if item.strip()]
        if len(wanted) < count:
            raise SystemExit(f'--simulators gave {len(wanted)} simulator(s) for --shards {count}')
        udids = [find_simulator(item, run=run, platform='iOS')[0] for item in wanted[:count]]
        if len(set(udids)) != count:
            raise SystemExit('--simulators must resolve to distinct simulator UDIDs')
        return udids
    listing = json.loads(run(['xcrun', 'simctl', 'list', 'devices', 'available', '--json'],
                             capture_output=True, text=True, check=True).stdout or '{}')
    primary_runtime, primary_type = None, None
    by_runtime = {}
    for runtime, devices in (listing.get('devices') or {}).items():
        for dev in devices:
            if not dev.get('isAvailable', True) or not dev.get('udid'):
                continue
            by_runtime.setdefault(runtime, []).append(dev)
            if dev['udid'].lower() == primary_udid.lower():
                primary_runtime = runtime
                primary_type = dev.get('deviceTypeIdentifier')
    if not primary_runtime or not primary_type:
        raise SystemExit(f'Could not resolve runtime/deviceType for primary simulator {primary_udid}')
    udids = [primary_udid]
    existing = {dev.get('name'): dev['udid'] for dev in by_runtime.get(primary_runtime, [])
                if dev.get('deviceTypeIdentifier') == primary_type}
    for index in range(1, count):
        shard_name = f'Dispatch Shard {index} ({base_name})'
        if shard_name in existing and existing[shard_name] not in udids:
            udids.append(existing[shard_name])
        else:
            created = run(['xcrun', 'simctl', 'create', shard_name, primary_type, primary_runtime],
                          capture_output=True, text=True, check=True).stdout.strip()
            udids.append(created)
    return udids


class Simulators:
    """The simulators a sharded run uses. Those it booted shut down when it ends, however it ends; one that was up before
    stays up. Left booted, each keeps about 280 processes, and over 2,730 on the Mac macOS's PerfPowerServices spins at
    two cores until it is restarted. Checkouts share the shard simulators, so each run holds a shared lock on those it
    uses, and one another run still holds stays up."""

    def __init__(self, spawn=subprocess.Popen, locks=Path('/tmp')):
        self.spawn, self.locks, self.used = spawn, locks, []

    def __enter__(self):
        return self

    def simctl(self, verb, udid):
        return self.spawn(['xcrun', 'simctl', verb, udid], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def boot(self, udids):
        for udid in udids:
            lock = (self.locks / f'dispatch-simulator-{udid}.lock').open('w')
            fcntl.flock(lock, fcntl.LOCK_SH)
            self.used.append((udid, lock, self.simctl('boot', udid)))

    def __exit__(self, *_):
        closing = []
        for udid, lock, booting in self.used:
            # simctl refuses to boot one that is up (149): not this run's.
            if booting.wait() == 0:
                try:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    continue
                closing.append(self.simctl('shutdown', udid))
        for process in closing:
            process.wait()
        for _, lock, _ in self.used:
            lock.close()


def run_sharded(args, platform, scheme, simulator_platform, primary_udid, recording_name, name,
                selectors, allowed, cases, suite, ran, xctest, shard_count, simulators):
    all_classes, case_counts = discover_ios_classes(ROOT)
    if suite in ('full', 'exhaustive'):
        class_selectors = {cls: [f'{TARGET}/{cls}'] for cls in all_classes}
    else:
        class_selectors = {}
        for sel in xctest:
            parts = sel.split('/')
            if len(parts) == 1:
                for cls in all_classes:
                    class_selectors.setdefault(cls, []).append(f'{TARGET}/{cls}')
            else:
                class_selectors.setdefault(parts[1], []).append(sel)
    # If replays/ios/ has recordings (not --live), keep classes with recordings on shard 0 (/tmp/dt-journal).
    primary_only = set()
    if not args.live and CORPUS.is_dir() and next(CORPUS.rglob('link-*-0.rpl.zst'), None):
        tfiles = test_files()
        for cls in class_selectors:
            stem = tfiles.get(cls, cls)
            # Recordings name the primary lane's journal root (/tmp/dt-journal): the common corpus and this device's.
            for folder in (CORPUS / stem, CORPUS / 'devices' / getattr(args, 'device', 'default') / stem):
                if folder.is_dir() and next(folder.rglob('link-*-0.rpl.zst'), None):
                    primary_only.add(cls)
    live_cls = live_fixture_classes(ROOT)
    class_cases = {}
    for case in sorted(allowed):
        parts = case.split('/')
        if len(parts) == 3 and parts[0] == TARGET and parts[1] in class_selectors and class_selectors[parts[1]] == [f'{TARGET}/{parts[1]}']:
            class_cases.setdefault(parts[1], []).append(case)
    recorded = set()
    if primary_only:
        tfiles = test_files()
        for cls, cases_of in class_cases.items():
            stem = tfiles.get(cls, cls)
            for case in cases_of:
                test = case.rsplit('/', 1)[1]
                if any(next((folder / stem / test).glob('link-*-0.rpl.zst'), None)
                       for folder in (CORPUS, CORPUS / 'devices' / getattr(args, 'device', 'default'))):
                    recorded.add(case)
    shard_maps, loads = plan_ios_shards(class_selectors, shard_count, timings=load_ios_timings(ROOT),
                                        live_classes=live_cls, primary_only=primary_only, case_counts=case_counts,
                                        class_cases=class_cases, recorded=recorded)
    actual_shards = len(shard_maps)
    if actual_shards <= 1:
        return run_single(args, platform, scheme, simulator_platform, primary_udid, name,
                          selectors, allowed, cases, suite, ran, xctest)
    udids = ensure_shard_simulators(primary_udid, recording_name, actual_shards, explicit=args.simulators)
    # Boot the simulators now, beside the build and the fixtures: a cold boot takes about 20 s, which each lane would
    # otherwise wait for before its first test.
    simulators.boot(udids)
    stamp = time.strftime('%Y%m%d-%H%M%S')
    build_log = ROOT / 'build/logs' / f'{platform}-test-{stamp}-build.log'
    build_log.parent.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
    # Build once for the whole bundle (no -only-testing on build-for-testing) so every shard shares one .xctestrun.
    build_cmd = xcode_command(scheme, simulator_platform, primary_udid, args.derived_data)
    built = build_xctest(build_cmd, platform, build_log)
    if built:
        return finish(ran, selectors, allowed, cases, suite, built, build_log,
                      build_log.read_text(errors='replace'), started, name=name, build_failed=True)
    products_dir = ROOT / args.derived_data / 'Build/Products'
    plans = sorted(products_dir.glob(f'{scheme}_*.xctestrun'), key=lambda p: p.stat().st_mtime, reverse=True)
    if not plans:
        raise SystemExit(f'Build produced no {scheme}_*.xctestrun in {products_dir}')
    plan = plans[0]
    print(f'iOS sharded run: {actual_shards} simulators, {len(class_selectors)} classes '
          f'(planned loads: {[round(l) for l in loads]}s)', flush=True)
    # Signals reach the main thread only: on Ctrl-C or SIGTERM it ends the lanes' xcodebuild runs and waits for their
    # `finally`s, which stop their live fixtures; a lane not started yet starts none. (Cut off at exit instead, a lane
    # left its fixture's sshd, tmux server and helpers running.)
    lanes, lanes_lock, interrupted = {}, threading.Lock(), threading.Event()

    def run_lane(index, shard_udid, shard_map):
        lane_selectors = [sel for cls in sorted(shard_map) for sel in shard_map[cls]]
        lane_log = ROOT / 'build/logs' / f'{platform}-test-{stamp}-shard{index + 1}.log'
        token = hashlib.sha256(f'{shard_udid}:{os.getpid()}:{index}'.encode()).hexdigest()[:12]
        lane_journal = JOURNAL if index == 0 else Path('/tmp') / f'dt-journal-{token}'
        shutil.rmtree(lane_journal, ignore_errors=True)
        lane_journal.mkdir(mode=0o700)
        (lane_journal / 'checkout').symlink_to(ROOT)
        lane_tmp = lane_journal / 'tmp'
        lane_tmp.mkdir(mode=0o700)
        lane_env, lane_corpus = replays(args, platform, journal=lane_journal)
        lane_env['TMPDIR'] = str(lane_tmp)
        stop = None
        lane_left = []
        status = 1
        try:
            # The lanes' fixtures start together (each 13 s: its sshd, tmux and Claude fixture, all its own). Their ports
            # are picked free and handed to sshd, so two lanes could in theory pick one: a start that failed stops what
            # it began, and the lane tries once more.
            base_env = lane_env
            for attempt in (1, 2):
                if interrupted.is_set():
                    raise KeyboardInterrupt
                try:
                    lane_env, stop = live_fixture(lane_selectors, lane_corpus, base_env,
                                                  fixture_id=f'{os.getpid()}-s{index + 1}' + ('' if attempt == 1 else 'b'),
                                                  stage=STAGE)
                    break
                except SystemExit:
                    if attempt == 2:
                        raise
                    print(f'  [shard {index + 1}] the live fixture did not start; trying once more', flush=True)
            subprocess.run(['xcrun', 'simctl', 'bootstatus', shard_udid, '-b'], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL)
            lane_cmd = ['xcodebuild', '-xctestrun', str(plan),
                        '-destination', f'platform={simulator_platform} Simulator,id={shard_udid}',
                        '-parallel-testing-enabled', 'NO', *XCTEST_LIMITS,
                        *[f'-only-testing:{sel}' for sel in lane_selectors],
                        'test-without-building']
            with lane_log.open('w') as stream, lanes_lock:
                if interrupted.is_set():
                    raise KeyboardInterrupt
                lanes[index] = subprocess.Popen(lane_cmd, cwd=ROOT, env=lane_env, stdout=stream, stderr=subprocess.STDOUT)
            try:
                status = lanes[index].wait()
            finally:
                with lanes_lock:
                    lanes.pop(index, None)
        finally:
            if stop:
                lane_left = stop()
            shutil.rmtree(lane_journal, ignore_errors=True)
        text = lane_log.read_text(errors='replace')
        outcome = re.compile(r"Test Case '-\[" + TARGET + r"\.(\w+) (\w+)\]' (passed|failed|skipped)(?: \(([\d.]+) seconds\))?")
        lane_ran, lane_durations = {}, {}
        for match in outcome.finditer(text):
            cls = match[1]
            lane_ran[f'{TARGET}/{cls}/{match[2]}'] = match[3]
            if match[4] is not None:
                lane_durations[cls] = lane_durations.get(cls, 0.0) + float(match[4])
                # Each case's own time too (a replayed case takes a fraction of its live time): pieces are planned by it.
                lane_durations[f'{TARGET}/{cls}/{match[2]}'] = float(match[4])
        print(f'  [shard {index + 1}/{actual_shards}] {len(lane_ran)} cases, exit={status} ({lane_log.name})', flush=True)
        return status, lane_ran, lane_durations, lane_left, lane_log, text

    overall_status = 0
    all_left = []
    combined_durations = {}
    last_log, last_text = build_log, ''
    pool = ThreadPoolExecutor(max_workers=actual_shards)
    futures = [pool.submit(run_lane, i, u, m) for i, (u, m) in enumerate(zip(udids, shard_maps))]
    try:
        results = [future.result() for future in futures]
    except BaseException:
        interrupted.set()
        with lanes_lock:
            running = list(lanes.values())
        for process in running:
            process.terminate()
        for future in futures:
            try:
                future.result()
            except BaseException:
                pass
        raise
    finally:
        pool.shutdown(wait=True)
    for lane_status, lane_ran, lane_durations, lane_left, lane_log, lane_text in results:
        overall_status = overall_status or lane_status
        ran.update(lane_ran)
        for cls, sec in lane_durations.items():
            combined_durations[cls] = combined_durations.get(cls, 0.0) + sec
        all_left.extend(lane_left)
        if lane_status:
            last_log, last_text = lane_log, lane_text
    if combined_durations:
        save_ios_timings(combined_durations)
    return finish(ran, selectors, allowed, cases, suite, overall_status, last_log, last_text,
                  started, name, all_left, xctest=True)


def replays(args, platform, *, journal=None):
    """The tests' replay settings and the corpus they replay from (None: every case live). A capture stages into
    build/ios-captures (it must be empty: move an earlier one away to keep it); a replay of it stores that capture's
    cases, failed ones too, into a scratch corpus of its own and requires every selected case to replay."""
    active_journal = journal or JOURNAL
    linked = lambda path: str(active_journal / 'checkout' / path.relative_to(ROOT))
    # The unit tests' host app saves nothing, as the UI tests launch it: hosts an earlier live run saved on the simulator
    # would start a helper outside any case (docs/ios.md, Debug hooks).
    environment = {'DISPATCH_MOBILE_STORE': 'memory'}
    corpus = None
    if not args.live and not args.replay:
        # Most recordings work on either device. A recording that includes the installed payload's path
        # belongs to that device's stable journal root; its override wins over the common corpus.
        corpus = ROOT / 'build/ios-replay' / str(uuid.uuid4())
        corpus.mkdir(parents=True)
        for source in (CORPUS, CORPUS / 'devices' / getattr(args, 'device', 'default')):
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
    environment['DISPATCH_TEST_ROOT'] = str(active_journal)
    if corpus:
        environment['DISPATCH_REPLAYS'] = linked(corpus)
    else:
        environment['DISPATCH_LIVE'] = '1'
    return {'TEST_RUNNER_' + key: value for key, value in environment.items()}, corpus


def store(corpus, failed=False):
    """The capture's passed cases (`failed`: all of them) into `corpus` (capture store); prints what it left out."""
    if Path(corpus).resolve().is_relative_to((ROOT / 'replays').resolve()):
        # The corpus is public: scrubbed first, as the Mac's (test/xcode.py), so its pre-push check passes.
        import scrub
        try:
            stored = scrub.store(STAGE, corpus, TOOL, failed)
        except SystemExit as error:
            print(error, file=sys.stderr, flush=True)
            return False
    else:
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
    (None: all of them), as Class/test. One that always runs live (AppCase.swift `alwaysLive`) counts as without one."""
    live = set(re.findall(rf'"{TARGET}/(\w+/\w+)"', (ROOT / 'DispatchTests/AppCase.swift').read_text())) if corpus else set()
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
                if f'{owner}/{found[1]}' in live or not (
                        corpus and next((corpus / path.stem / found[1]).glob('link-*-0.rpl.zst'), None)):
                    lack.add(f'{owner}/{found[1]}')
    return lack


def live_fixture(selectors, corpus, extra, *, readback=None, fixture_id=None, stage=None):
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
    tag = fixture_id or str(os.getpid())
    active_stage = stage or STAGE
    root = f'/tmp/sim-{tag}'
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
            shutil.copytree(root, ROOT / 'build/logs' / f'fixture-{tag}', symlinks=True, ignore=lambda folder, names: [
                name for name in names if not os.path.isdir(os.path.join(folder, name)) and not name.endswith(('.log', '.jsonl'))])
        except (shutil.Error, OSError) as error:
            print(f'fixture logs not all kept: {str(error)[:300]}', flush=True)
        kept = active_stage / 'remote-helper' / f'fixture-{tag}'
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
