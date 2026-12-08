"""Runner admission tests; no native interaction captures are invented here."""
import io
import json
import os
import subprocess
import sys
import tempfile
import threading
import types
import unittest
from pathlib import Path
from unittest.mock import patch

import timings
import shards
import xcode
import scrub
import vm


class Corpus(unittest.TestCase):
    def test_runs_replay_the_corpus_and_capture_runs_store_their_passed_tests_after_xctest(self):
        parent = Path(__file__).resolve().parent.parent / 'build/runner-tests'
        parent.mkdir(parents=True, exist_ok=True)
        selection = {'selected': ['DispatchTests/Example/test'], 'suite': 'full'}
        timing = dict(complete=False, missing_identifiers=selection['selected'], unexpected_identifiers=[], duplicate_identifiers=[])
        for mode in ('default', 'capture', 'scratch', 'live', 'replay'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory(dir=parent) as directory:
                root = Path(directory)
                # A test class declared in a file named otherwise: staging is per file, as the corpus.
                (root / 'DispatchTests').mkdir()
                (root / 'DispatchTests/ExampleTests.swift').write_text('final class Example: XCTestCase {\n    func testOne() {}\n}\n')
                events, environments, stores = [], [], []

                def run(command, **kwargs):
                    if command[0] == 'xcodebuild':
                        events.append('xctest')
                        environments.append(kwargs['env'])
                    elif command[1:3] == ['capture', 'store']:
                        events.append('store')
                        stores.append(command[3:])
                        return subprocess.CompletedProcess(command, 0, stdout='stored 1 new captures\n')
                    elif command[-1].endswith('release.py'):
                        events.append('release')
                    return subprocess.CompletedProcess(command, 0)

                # The runner's fixed journal root (/tmp/dt-journal) is the Mac's; this test keeps its own.
                # The account's own locale (made up), as a shell hands it over.
                private = {'LANG': 'xx_YY.UTF-8', 'LANGUAGE': 'xx_YY:en', 'LC_ALL': 'xx_YY.UTF-8', 'LC_TIME': 'xx_YY.UTF-8',
                           '__CF_USER_TEXT_ENCODING': '0x1F5:0x0:0x7'}
                with patch.dict(os.environ, private), patch.object(xcode, 'ensure_build', side_effect=lambda *a, **k: events.append('build') or root / 'plan'), \
                     patch.object(xcode, 'JOURNAL', str(root / 'dt')), \
                     patch.object(xcode.subprocess, 'run', side_effect=run), \
                     patch.object(xcode.subprocess, 'check_output', return_value='Xcode'), \
                     patch.object(xcode.platform, 'platform', return_value='macOS'), \
                     patch.object(xcode.codex_fixture, 'resources', return_value={}), \
                     patch.object(xcode, 'fingerprint', return_value='inputs'), \
                     patch.object(xcode, 'report', return_value=timing), \
                     patch.object(scrub, 'store', side_effect=lambda stage, target, helper, failed: run([str(helper), 'capture', 'store', str(stage), str(target)])) as scrubbed:
                    xcode.execute(root, selection['selected'], selection=selection, capture=mode in ('capture', 'scratch'), **({'no_scrub': True} if mode == 'scratch' else {}),
                                  replays=root / 'scratch' if mode == 'replay' else None, required=mode == 'replay', live=mode == 'live')
                variables = {key: environments[0].get('TEST_RUNNER_DISPATCH_' + key)
                             for key in ('REPLAYS', 'LIVE', 'REPLAY_REQUIRED', 'TEST_CAPTURE', 'CAPTURE', 'APP_CAPTURE')}
                # Tests see the checkout through the root's link: recorded paths are the same on every Mac.
                self.assertEqual(variables, {'REPLAYS': str(root / 'dt/checkout' / ('scratch' if mode == 'replay' else 'replays')),
                                             'LIVE': '1' if mode == 'live' else None, 'REPLAY_REQUIRED': '1' if mode == 'replay' else None,
                                             'TEST_CAPTURE': '1' if mode in ('capture', 'scratch') else None,
                                             # One staging root, no run in its path: every case writes <TestFile>/<test>/ in it.
                                             'CAPTURE': str(root / 'dt/checkout/build/captures/helper-%p.rpl.zst') if mode in ('capture', 'scratch') else None,
                                             'APP_CAPTURE': None})
                staged = root / 'build/captures'
                self.assertEqual((json.loads((staged / 'tests.json').read_text()) if mode in ('capture', 'scratch') else None, stores),
                                 ({'Example': 'ExampleTests'}, [[str(staged), str(root / ('build/captured-replays' if mode == 'scratch' else 'replays'))]]) if mode in ('capture', 'scratch') else (None, []))
                self.assertEqual(events, ['build', 'xctest'] + (['store'] if mode in ('capture', 'scratch') else []) + (['release'] if mode != 'replay' else []))
                self.assertEqual(scrubbed.call_count, int(mode == 'capture'))
                if mode in ('capture', 'scratch'):
                    stages = json.loads((root / 'build/TestProfile.json').read_text())['stages']
                    self.assertTrue(any(stage['name'] == 'capture_store' and stage['seconds'] >= 0 for stage in stages))
                # Tests run in UTC and one basic locale: agents write the machine's time zone into what is recorded (Codex's
                # context), and every recorded environment holds the locale (the helper's, each command's).
                uid = '0x%X:0x0:0x0' % os.getuid()
                locale = {key: value for key, value in environments[0].items()
                          if key.removeprefix('TEST_RUNNER_') in ('TZ', 'LANG', 'LANGUAGE', '__CF_USER_TEXT_ENCODING') or 'LC_' in key}
                self.assertEqual(locale, {'TEST_RUNNER_TZ': 'UTC', 'LANG': 'en_US.UTF-8', 'TEST_RUNNER_LANG': 'en_US.UTF-8',
                                          '__CF_USER_TEXT_ENCODING': uid, 'TEST_RUNNER___CF_USER_TEXT_ENCODING': uid})


class GuestCapture(unittest.TestCase):
    def test_vm_capture_uses_private_unscrubbed_store_without_disabling_recording(self):
        parent = Path(__file__).resolve().parent.parent / 'build/runner-tests'
        parent.mkdir(parents=True, exist_ok=True)
        for capture in (False, True):
            with self.subTest(capture=capture), tempfile.TemporaryDirectory(dir=parent) as directory:
                commands = []
                def shell(name, script, *args, **kwargs):
                    if 'exec caffeinate' in script:
                        commands.append(args)
                        raise RuntimeError('stop before any guest execution')
                with patch.object(vm, 'ROOT', Path(directory)), patch.object(vm, 'start'), patch.object(vm, 'guest'), \
                     patch.object(vm, 'prepare_test_inputs', return_value='fixture'), \
                     patch.object(vm, 'shell', side_effect=shell):
                    with self.assertRaisesRegex(RuntimeError, 'stop before any guest execution'):
                        vm.test_guest('fixture', [], selection={'suite': 'fast', 'selected': [], 'excluded': {}},
                                      host_ready=True, capture=capture)
                self.assertEqual('--capture' in commands[0], capture)
                self.assertEqual('--no-scrub' in commands[0], capture)

    def test_no_scrub_without_recording_stops_before_any_build_or_run(self):
        with patch.object(xcode, 'ensure_build') as build:
            with self.assertRaisesRegex(ValueError, '--no-scrub requires --capture'):
                xcode.execute(Path('unused'), [], no_scrub=True)
        build.assert_not_called()

    def test_no_scrub_cli_reaches_private_store_option(self):
        selection = {'selected': ['DispatchTests/Example/test'], 'suite': 'explicit'}
        with patch.object(sys, 'argv', ['xcode.py', '--live', '--capture', '--no-scrub']), \
             patch.object(xcode, 'resolve', return_value=selection), patch.object(xcode, 'describe'), \
             patch.object(xcode, 'execute', return_value=0) as execute:
            self.assertEqual(xcode.main(), 0)
        self.assertTrue(execute.call_args.kwargs['no_scrub'])


class Machine(unittest.TestCase):
    def test_machine_facts_read_outside_system_stop_the_run_before_building(self):
        parent = Path(__file__).resolve().parent.parent / 'build/runner-tests'
        parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=parent) as directory:
            root = Path(directory)
            sources = {'Dispatch/Helper/System.swift': 'let home = NSHomeDirectory()\n',
                       'Dispatch/Helper/AppReplay.swift': 'let all = ProcessInfo.processInfo.environment\n',
                       'Dispatch/Views/Card.swift': 'let v = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion")\n'
                                                    'let path = Bundle.main.bundlePath\n'
                                                    'gethostname(&name, 255)\n'
                                                    'let limit = ProcessInfo.processInfo.physicalMemory / 64\n'
                                                    'let host = ProcessInfo.processInfo.hostName\n',
                       'DispatchTests/Fixture.swift': 'func f(file: StaticString = #filePath) {}\n'
                                                      'let t = FileManager.default.temporaryDirectory\n'
                                                      'let r = URL(fileURLWithPath: #filePath).deletingLastPathComponent()\n'
                                                      'let u = NSUserName() + NSTemporaryDirectory()\n'
                                                      'let x = URL(fileURLWithPath: "/tmp").resolvingSymlinksInPath()\n'
                                                      'let m = Launch.Machine.current\n',
                       'Vendor/Term/Sources/TermApple/Session.swift': 'let options = HandlerOptions()\n'
                                                                     'gethostname(&name, 255)\n',
                       'Vendor/Term/Sources/TermApple/Launch.swift': 'getpwuid_r(getuid(), &pw, buf, count, &result)\n',
                       'Vendor/Term/Sources/TermApple/Theme.swift': 'return getpwuid(getuid()).map { $0.pointee.pw_dir }\n',
                       'Vendor/Term/Sources/TermApple/TerminalView.swift': 'directory: NSHomeDirectory(), machine: .current\n'}
            for name, text in sources.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            found = ['Dispatch/Views/Card.swift:2', 'Dispatch/Views/Card.swift:3', 'Dispatch/Views/Card.swift:4',
                     'Dispatch/Views/Card.swift:5', 'DispatchTests/Fixture.swift:2', 'DispatchTests/Fixture.swift:3',
                     'DispatchTests/Fixture.swift:4', 'DispatchTests/Fixture.swift:5', 'DispatchTests/Fixture.swift:6',
                     'Vendor/Term/Sources/TermApple/Session.swift:2']
            self.assertEqual(xcode.machine(root), found)
            events = []
            with patch.object(xcode, 'ensure_build', side_effect=lambda *a, **k: events.append('build')), \
                 patch.object(xcode, 'JOURNAL', str(root / 'dt')):
                with self.assertRaises(ValueError) as raised:
                    xcode.execute(root, ['DispatchTests/Example/test'])
            self.assertEqual((str(raised.exception), events), (
                'Machine facts come from System (docs/replay.md); read directly at:\n  ' + '\n  '.join(found), []))


class Processes(unittest.TestCase):
    def test_processes_a_test_runs_itself_stop_the_run_before_building(self):
        parent = Path(__file__).resolve().parent.parent / 'build/runner-tests'
        parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=parent) as directory:
            root = Path(directory)
            sources = {'DispatchTests/TestSupport.swift': 'try process.run(); process.waitUntilExit()\n',
                       'Dispatch/Helper/System.swift': 'try process.run()\n',
                       'DispatchTests/Fixture.swift': 'let exit = try System.run(process)\n'
                                                      'try process.run()\n'
                                                      'send(herdr.launch())\n'
                                                      'child.waitUntilExit()\n'}
            for name, text in sources.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            self.assertEqual(xcode.processes(root), ['DispatchTests/Fixture.swift:2', 'DispatchTests/Fixture.swift:4'])
            events = []
            with patch.object(xcode, 'ensure_build', side_effect=lambda *a, **k: events.append('build')), \
                 patch.object(xcode, 'JOURNAL', str(root / 'dt')):
                with self.assertRaises(ValueError) as raised:
                    xcode.execute(root, ['DispatchTests/Example/test'])
            self.assertEqual((str(raised.exception), events), (
                'Test processes run through TestSupport.live or start (docs/replay.md); run directly at:\n'
                '  DispatchTests/Fixture.swift:2\n  DispatchTests/Fixture.swift:4', []))


class UniqueKeys(unittest.TestCase):
    def test_dictionaries_that_trap_on_a_repeated_key_stop_the_run_before_building(self):
        parent = Path(__file__).resolve().parent.parent / 'build/runner-tests'
        parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=parent) as directory:
            root = Path(directory)
            sources = {'Dispatch/Chat/Form.swift': 'let a = Dictionary(uniqueKeysWithValues: questions.map { ($0.id, $0) })\n'
                                                   'let b = Dictionary(questions.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })\n'
                                                   'let c = Dictionary(uniqueKeysWithValues: Kind.allCases.map { ($0, 1) }) // unique-keys: an enum\'s cases\n'
                                                   'let d = Dictionary(uniqueKeysWithValues: x) // unique-keys:\n',
                       'Mobile/Tabs/Rows.swift': 'let e = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })\n',
                       'Mobile/Tests/RowsTests.swift': 'let f = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })\n',
                       'Mobile/Transport/Tests/EngineTests.swift': 'let g = Dictionary(uniqueKeysWithValues: rows)\n',
                       'DispatchTests/FormTests.swift': 'let h = Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) })\n'}
            for name, text in sources.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            self.assertEqual(xcode.unique_keys(root), ['Dispatch/Chat/Form.swift:1', 'Dispatch/Chat/Form.swift:4', 'Mobile/Tabs/Rows.swift:1'])
            found = ['Dispatch/Chat/Form.swift:1', 'Dispatch/Chat/Form.swift:4']
            events = []
            with patch.object(xcode, 'ensure_build', side_effect=lambda *a, **k: events.append('build')), \
                 patch.object(xcode, 'JOURNAL', str(root / 'dt')):
                with self.assertRaises(ValueError) as raised:
                    xcode.execute(root, ['DispatchTests/Example/test'])
            self.assertEqual((str(raised.exception), events), (
                'Dictionary(uniqueKeysWithValues:) traps on a repeated key: use uniquingKeysWith:, or say why the keys are '
                'unique on the line (// unique-keys: <why>), at:\n  ' + '\n  '.join(found), []))

    def test_the_app_sources_build_no_dictionary_that_traps_on_a_repeated_key(self):
        self.assertEqual(xcode.unique_keys(Path(__file__).resolve().parent.parent), [])


class Results(unittest.TestCase):
    def test_missing_failure_timing_preserves_all_outcomes(self):
        nodes = [dict(nodeType='Test Case', nodeIdentifier='Example/testPass()', result='Passed', durationInSeconds=1.5),
                 dict(nodeType='Test Case', nodeIdentifier='Example/testCrash()', result='Failed')]
        expected = [dict(identifier='DispatchTests/Example/testPass', seconds=1.5, outcome='Passed'),
                    dict(identifier='DispatchTests/Example/testCrash', seconds=None, outcome='Failed')]
        self.assertEqual(timings.cases_from_result(dict(testNodes=nodes)), expected)
        selected = dict(selected=[x['identifier'] for x in expected], excluded=[], suite='full')
        result = timings.report(selected, expected, 'source', {}, [])
        self.assertTrue(result['complete'])
        self.assertEqual(result['missing_duration_identifiers'], ['DispatchTests/Example/testCrash'])
        self.assertEqual(result['slowest_classes'], [dict(identifier='DispatchTests/Example', seconds=1.5)])
        merged = shards.merge_timings(selected, [result])
        self.assertEqual(merged['cases'], expected)
        self.assertEqual(merged['slowest_cases'], expected[:1])
        self.assertEqual(merged['missing_duration_identifiers'], ['DispatchTests/Example/testCrash'])
        for invalid in (None, -1, float('nan')):
            nodes[0]['durationInSeconds'] = invalid
            with self.assertRaises(ValueError):
                timings.cases_from_result(dict(testNodes=nodes))

    def test_a_case_past_the_watchdog_has_its_evidence_taken_once_while_the_output_passes_on(self):
        lines = ["Test Case '-[DispatchTests.Example testFast]' started.",
                 "Test Case '-[DispatchTests.Example testFast]' passed (0.001 seconds).",
                 "Test Case '-[DispatchTests.Example testHang]' started."]
        # The hang outlasts the watchdog's first look (every 5 s); a 61 s timeout looks for cases past 1 s.
        script = ';'.join([f'print({line!r}, flush=True)' for line in lines] + ['import time', 'time.sleep(7)', "print('end')"])
        taken, output = [], io.BytesIO()
        with patch.object(xcode, 'evidence', lambda root, folder: taken.append(folder)), \
                patch.object(xcode.sys, 'stdout', types.SimpleNamespace(buffer=output)):
            status = xcode.run_watched([sys.executable, '-c', script], 61, Path('/root'), Path('/hangs'))
        self.assertEqual((status, taken, output.getvalue().decode()),
                         (0, [Path('/hangs/DispatchTests.Example.testHang')], '\n'.join(lines + ['end']) + '\n'))


class ReleaseOverlap(unittest.TestCase):
    def setUp(self):
        (Path(__file__).resolve().parent.parent / 'build/runner-tests').mkdir(parents=True, exist_ok=True)

    def execute(self, root, events, build_code=0, launch_code=0, primary='1', live=True, interrupt=False, xctest_code=0, sharded=True):
        started, tested = threading.Event(), threading.Event()
        selection = {'selected': ['DispatchTests/Example/test'], 'suite': 'full'}
        case = {'identifier': selection['selected'][0], 'seconds': 1, 'outcome': 'Passed'}
        timing = dict(complete=True, missing_identifiers=[], unexpected_identifiers=[], duplicate_identifiers=[])

        def run(command, **kwargs):
            if command[0] == 'xcodebuild':
                events.append('xctest')
                self.assertEqual([arg for arg in command if arg.startswith('-only-testing:')],
                                 ['-only-testing:' + case for case in selection['selected']])
                if primary == '1' and live and sharded:
                    self.assertTrue(started.wait(2), 'Release build must start during XCTest')
                tested.set()
                if interrupt:
                    raise KeyboardInterrupt()
                return subprocess.CompletedProcess(command, xctest_code)
            elif command[0].endswith('build.sh'):
                events.append('release-build')
                # 0.1.9's Release build (its test/release.py): its tree has no run.sh.
                self.assertEqual(command[1:], ['--release'])
                started.set()
                self.assertTrue(tested.wait(2), 'Build must overlap, not block XCTest')
                if build_code:
                    raise subprocess.CalledProcessError(build_code, command)
            elif len(command) > 1 and command[1].endswith('release.py'):
                events.append('release-launch')
                self.assertTrue(tested.is_set(), 'Release UI must wait for XCTest exit')
                if primary == '1' and live and sharded:
                    self.assertEqual(command[2:], ['--app', str(root / 'build/Build/Products/Release/Dispatch.app')])
                return subprocess.CompletedProcess(command, launch_code)
            return subprocess.CompletedProcess(command, 0)

        environment = dict(os.environ)
        environment.pop('DISPATCH_TEST_SHARD_PRIMARY', None)
        environment.pop('DISPATCH_TEST_SHARD', None)
        if sharded:
            environment['DISPATCH_TEST_SHARD'] = 'Example'
        if primary:
            environment['DISPATCH_TEST_SHARD_PRIMARY'] = primary
        with patch.dict(os.environ, environment, clear=True), \
             patch.object(xcode, 'JOURNAL', str(root / 'dt')), \
             patch.object(xcode, 'ensure_build', return_value=root / 'plan'), \
             patch.object(xcode.subprocess, 'run', side_effect=run), \
             patch.object(xcode.subprocess, 'check_output', return_value='Xcode'), \
             patch.object(xcode.platform, 'platform', return_value='macOS'), \
             patch.object(xcode.codex_fixture, 'resources', return_value={}), \
             patch.object(xcode, 'fingerprint', return_value='inputs'), \
             patch.object(xcode, 'report', return_value=timing), \
             patch.object(xcode, 'cases_from_result', return_value=[case]), \
             patch.object(xcode, 'validate_summary', return_value=True):
            # Export path exists; the fake export creates the actual case tree.
            (root / 'build').mkdir()
            # execute clears old results; create its result when XCTest finishes instead.
            original = run
            def completed(command, **kwargs):
                value = original(command, **kwargs)
                if command[0] == 'xcodebuild':
                    (root / 'build/TestResults.xcresult').mkdir()
                if command[:4] == ['xcrun', 'xcresulttool', 'get', 'test-results']:
                    kwargs['stdout'].write(json.dumps({'totalTestCount': 1}) if command[4] == 'summary' else '{}')
                return value
            with patch.object(xcode.subprocess, 'run', side_effect=completed):
                return xcode.execute(root, selection['selected'], selection=selection, live=live)

    def test_build_overlaps_xctest_but_release_ui_waits_and_failure_is_red(self):
        for build_code, launch_code in ((0, 0), (17, 0), (0, 23)):
            with self.subTest(build=build_code, launch=launch_code), tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent.parent / 'build/runner-tests') as directory:
                events = []
                status = self.execute(Path(directory), events, build_code, launch_code)
                self.assertEqual(status, build_code or launch_code)
                self.assertEqual(events.count('release-build'), 1)
                self.assertEqual(events.count('release-launch'), 0 if build_code else 1)
                stages = json.loads((Path(directory) / 'build/TestProfile.json').read_text())['stages']
                self.assertNotIn('running', [stage['status'] for stage in stages])

    def test_xctest_failure_is_red_even_when_release_passes(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent.parent / 'build/runner-tests') as directory:
            events = []
            self.assertEqual(self.execute(Path(directory), events, xctest_code=65), 65)
            self.assertEqual(events.count('release-launch'), 1)

    def test_nonlive_and_unsharded_keep_the_serial_release_path(self):
        for primary, live, sharded in (('1', False, True), ('', True, False), ('1', True, False)):
            with self.subTest(primary=primary, live=live), tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent.parent / 'build/runner-tests') as directory:
                events = []
                self.assertEqual(self.execute(Path(directory), events, primary=primary, live=live, sharded=sharded), 0)
                self.assertEqual(events, ['xctest', 'release-launch'])

    def test_secondary_does_not_build_or_launch_release(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent.parent / 'build/runner-tests') as directory:
            events = []
            self.assertEqual(self.execute(Path(directory), events, primary='0'), 0)
            self.assertEqual(events, ['xctest'])

    def test_interrupt_joins_release_build_without_launching_ui(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent.parent / 'build/runner-tests') as directory:
            events = []
            self.assertEqual(self.execute(Path(directory), events, interrupt=True), 130)
            self.assertIn('release-build', events)
            self.assertNotIn('release-launch', events)


if __name__ == '__main__':
    unittest.main()
