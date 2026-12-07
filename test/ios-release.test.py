#!/usr/bin/env python3
"""Unit tests of the iPhone release tooling: scripts/ios-signing.py, the release check (test/ios-release.py) and the
device and simulator discovery of scripts/run.py. No Xcode, network or device; test/ios.py runs them in the iPhone suites
(test/suites.json: DispatchMobileScripts/<Class>/<test>)."""
import contextlib
import gzip
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parent.parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


signing = load('ios_signing', 'scripts/ios-signing.py')
release = load('ios_release', 'test/ios-release.py')
sys.path.insert(0, str(ROOT / 'scripts'))
runner = load('run_script', 'scripts/run.py')
simulators = load('ios_simulator', 'scripts/ios_simulator.py')
watches = load('watch_simulator', 'scripts/watch_simulator.py')
setup_mobile = load('setup_mobile', 'scripts/setup_mobile.py')
adhoc = load('release_adhoc', 'scripts/release/adhoc.py')


class RunnerSignalTests(unittest.TestCase):
    def test_a_terminated_run_still_stops_its_live_fixture(self):
        """ios.py stops its live fixture (/tmp/sim-<pid>, its sshd) only in the `finally` around xcodebuild; SIGTERM (a
        leg's timeout, a killed run) ended Python without it (0.1.9 the same). A terminated run exits through it."""
        import signal
        import textwrap
        with tempfile.TemporaryDirectory() as folder:
            marker = Path(folder) / 'stopped'
            code = textwrap.dedent(f'''
                import importlib.util, os, signal, time
                spec = importlib.util.spec_from_file_location('ios_runner', {str(ROOT / 'test/ios.py')!r})
                ios = importlib.util.module_from_spec(spec)
                spec.loader.exec_module(ios)
                ios.terminations()
                try:
                    os.kill(os.getpid(), signal.SIGTERM)
                    time.sleep(10)
                finally:
                    open({str(marker)!r}, 'w').close()
            ''')
            done = subprocess.run([sys.executable, '-c', code], timeout=30, capture_output=True)
            self.assertEqual(done.returncode, 128 + signal.SIGTERM, done.stderr)
            self.assertTrue(marker.exists())


class LiveFixtureCaptureTests(unittest.TestCase):
    def test_fixture_teardown_keeps_remote_captures_beside_app_captures(self):
        ios = load('ios_runner', 'test/ios.py')
        fixture = load('mobile_live_fixture', 'scripts/mobile-live-fixture.py')
        # The runner only moves recordings, never decodes them: any bytes prove they are kept unchanged.
        recording = bytes(range(256)) * 4
        for staging, collision in (('build/ios-captures', False), ('build/ipad-captures', False),
                                   ('build/ios-captures', True)):
            with self.subTest(staging=staging, collision=collision), tempfile.TemporaryDirectory() as checkout, \
                 tempfile.TemporaryDirectory(prefix='sim-') as directory, contextlib.ExitStack() as stack:
                root, host = Path(checkout), Path(directory)
                sources = root / 'Mobile/Tests'
                sources.mkdir(parents=True)
                (sources / 'Example.swift').write_text('final class Example: XCTestCase {\n'
                                                      ' func testOne() { TestSupport.open() }\n}\n')
                stage = root / staging
                stage.mkdir(parents=True)
                app = stage / 'Example/testOne/observed-app.rpl.zst'
                app.parent.mkdir(parents=True)
                app.write_bytes(recording)
                remote = host / 'home/.cache/dispatch-capture'
                for case in ('aabbcc', 'ddeeff'):
                    folder = remote / case
                    folder.mkdir(parents=True)
                    for name in ('helper-42.rpl.zst', 'reactor-42-0.rpl.zst'):
                        (folder / name).write_bytes(recording)
                (host / 'sshd.log').write_text('fixture log\n')
                kept = stage / 'remote-helper' / ('fixture-' + host.name.removeprefix('sim-'))
                if collision:
                    kept.mkdir(parents=True)
                    (kept / 'earlier.rpl.zst').write_bytes(recording)
                serve = Mock()
                # A still-running serve loop would time out if the runner retained live.json after failed export.
                serve.wait.side_effect = lambda **kw: self.assertTrue(not collision or serve.terminate.called)
                # Native process setup is macOS-only. The runner's stop closure and the fixture's actual
                # teardown run here, including removal by the SSH fixture, after evidence is exported.
                def run(command, **kwargs):
                    action = command[2]
                    if command[1].endswith('mobile-ssh-fixture.py'):
                        self.assertEqual(action, 'stop')
                        shutil.rmtree(host)
                    elif action == 'stop':
                        captures = Path(command[command.index('--captures') + 1]) if '--captures' in command else None
                        if captures is None:
                            fixture.stop(host)
                        else:
                            try:
                                fixture.stop(host, captures=captures)
                            except OSError:
                                return subprocess.CompletedProcess(command, 1)
                    return subprocess.CompletedProcess(command, 0, stdout='{}')

                stack.enter_context(patch.object(ios, 'ROOT', root))
                stack.enter_context(patch.object(ios, 'STAGE', stage))
                stack.enter_context(patch.object(ios.os, 'getpid', return_value=host.name.removeprefix('sim-')))
                stack.enter_context(patch.dict(os.environ, {}, clear=True))
                stack.enter_context(patch.object(ios.subprocess, 'run', side_effect=run))
                stack.enter_context(patch.object(ios.subprocess, 'Popen', return_value=serve))
                for name in ('git_signature', 'fixture_helper', 'chat_readback', 'stop_password', 'stop_sshd', 'git_gate'):
                    stack.enter_context(patch.object(fixture, name))
                _, stop = ios.live_fixture(['DispatchMobileTests/Example/testOne'], None, {})
                self.assertIsNotNone(stop)
                if collision:
                    self.assertIn('teardown failed', stop()[0])
                    self.assertTrue(host.exists())
                    self.assertEqual((kept / 'earlier.rpl.zst').read_bytes(), recording)
                    self.assertEqual((remote / 'aabbcc/helper-42.rpl.zst').read_bytes(), recording)
                    continue
                self.assertEqual(stop(), [])
                self.assertFalse(host.exists())
                self.assertEqual(sorted(str(path.relative_to(kept)) for path in kept.rglob('*.rpl.zst')),
                                 [f'{case}/{name}' for case in ('aabbcc', 'ddeeff')
                                  for name in ('helper-42.rpl.zst', 'reactor-42-0.rpl.zst')])
                for path in kept.rglob('*.rpl.zst'):
                    self.assertEqual(path.read_bytes(), recording)
                self.assertEqual(app.read_bytes(), recording)


class LiveFixtureGitHistoryTests(unittest.TestCase):
    def test_linear_history_does_not_make_case_cleanup_visit_every_git_object(self):
        fixture = load('commits_fixture', 'scripts/commits_fixture.py')
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory) / 'history'
            hashes = fixture.build(repo, fixture.linear(120, None), {'refs/heads/main': '0'}, 'refs/heads/main', None)
            self.assertEqual(fixture.git(repo, 'rev-list', '--count', 'HEAD'), '120')
            self.assertEqual(fixture.git(repo, 'rev-parse', 'HEAD'), hashes['0'])
            self.assertEqual(fixture.git(repo, 'show', '-s', '--format=%s', hashes['119']), 'Change 1')
            self.assertEqual(fixture.git(repo, 'status', '--porcelain'), '')
            storage = dict(line.split(': ', 1) for line in fixture.git(repo, 'count-objects', '-v').splitlines())
            self.assertEqual(int(storage['count']), 0, 'unrelated case cleanup walks every loose fixture object')


class LiveFixtureStartTests(unittest.TestCase):
    def test_a_start_that_fails_after_the_claude_fixture_began_leaves_none_once_stopped(self):
        """test/ios.py stops a start that failed half way; the Claude fixture it had begun ends with it (a failed
        password build or tmux start once left mobile-claude-fixture.py serving for good)."""
        import signal
        import time
        fixture = load('mobile_live_fixture', 'scripts/mobile-live-fixture.py')
        real = subprocess.run
        serving = lambda root: [line.split(None, 1)[0] for line in real(['/bin/ps', '-axww', '-o', 'pid=,command='],
                                capture_output=True, text=True).stdout.splitlines() if f'serve --state {root}/cl' in line]
        with tempfile.TemporaryDirectory(prefix='sim-', dir='/tmp') as directory, contextlib.ExitStack() as stack:
            root = Path(directory)
            self.addCleanup(lambda: [os.kill(int(pid), signal.SIGKILL) for pid in serving(root)])

            def run(command, *args, **kwargs):
                # The SSH fixture's own start (sshd, its user): only the profile the live fixture reads from it.
                if len(command) > 1 and str(command[1]).endswith('mobile-ssh-fixture.py'):
                    if command[2] == 'start':
                        home = root / 'home'
                        home.mkdir()
                        (root / 'profile.json').write_text(json.dumps({'home': str(home), 'user': 'user', 'port': 1}))
                        (root / 'sshd_config').write_text('')
                    return subprocess.CompletedProcess(command, 0)
                return real(command, *args, **kwargs)
            stack.enter_context(patch.object(fixture.subprocess, 'run', side_effect=run))
            for name in ('stop_sshd', 'start_sshd', 'git_gate'):
                stack.enter_context(patch.object(fixture, name))
            # tmux failing to start: the start fails after the Claude fixture began.
            stack.enter_context(patch.object(fixture, 'tmux', return_value=subprocess.CompletedProcess([], 1, '', 'no server')))
            with self.assertRaises(SystemExit):
                fixture.start(root)
            self.assertTrue(serving(root), 'the Claude fixture had begun')
            fixture.stop(root)
            deadline = time.monotonic() + 5
            while serving(root) and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertEqual(serving(root), [], 'the stop ended the Claude fixture')


class SigningConfigTests(unittest.TestCase):
    def test_writes_a_config_the_check_accepts_and_reports_what_it_replaced(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'build/signing.xcconfig'
            self.assertIsNone(signing.write('ABCDE12345', '.paul', path))
            settings, other = signing.parse(path.read_text())
            self.assertEqual(settings, {'DEVELOPMENT_TEAM': 'ABCDE12345', 'DISPATCH_BUNDLE_ID_SUFFIX': '.paul'})
            self.assertEqual(signing.problems(settings, other), [])
            self.assertEqual(signing.bundle_id(settings), 'yachts.dispatch.pilot.mobile.paul')
            previous = signing.write('ZYXWV98765', '', path)
            self.assertEqual(previous['DEVELOPMENT_TEAM'], 'ABCDE12345')
            self.assertEqual(signing.parse(path.read_text())[0], {'DEVELOPMENT_TEAM': 'ZYXWV98765'})
            self.assertEqual(list(Path(directory, 'build').iterdir()), [path])

    def test_refuses_what_cannot_sign(self):
        for team, suffix in (('abcde12345', ''), ('ABCDE1234', ''), ('', ''), ('ABCDE12345', 'paul'),
                             ('ABCDE12345', '.pa ul'), ('ABCDE12345', '.'), ('ABCDE12345', '.a..b')):
            with self.subTest(team=team, suffix=suffix), tempfile.TemporaryDirectory() as directory:
                with self.assertRaises(ValueError):
                    signing.write(team, suffix, Path(directory) / 'signing.xcconfig')

    def test_parses_comments_conditions_and_includes_and_flags_other_lines(self):
        text = ('// a comment\n#include? "other.xcconfig"\nDEVELOPMENT_TEAM = ABCDE12345 // trailing\n'
                'CODE_SIGN_IDENTITY[sdk=iphoneos*] = Apple Development\nnot a setting\n')
        settings, other = signing.parse(text)
        self.assertEqual(settings['DEVELOPMENT_TEAM'], 'ABCDE12345')
        self.assertEqual(settings['CODE_SIGN_IDENTITY[sdk=iphoneos*]'], 'Apple Development')
        self.assertEqual(other, ['not a setting'])
        self.assertEqual(signing.problems(settings, other), ['not an xcconfig setting: not a setting'])
        self.assertIn('DEVELOPMENT_TEAM is missing', signing.problems({})[0])

    def test_check_fails_without_a_config_and_passes_with_one(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'signing.xcconfig'
            signing.known_teams, original = (lambda: {}), signing.known_teams
            try:
                with contextlib.redirect_stdout(io.StringIO()) as printed:
                    self.assertEqual(signing.check(path), 1)
                    path.write_text('DEVELOPMENT_TEAM = nope\n')
                    self.assertEqual(signing.check(path), 1)
                    signing.write('ABCDE12345', '', path)
                    self.assertEqual(signing.check(path), 0)
                self.assertIn('Team ABCDE12345, bundle id yachts.dispatch.pilot.mobile\n', printed.getvalue())
            finally:
                signing.known_teams = original

    def test_the_tracked_xcconfig_includes_the_written_one_and_names_the_suffix(self):
        tracked = (ROOT / 'Mobile/Config/Signing.xcconfig').read_text()
        self.assertIn('#include? "../../build/signing.xcconfig"', tracked)
        self.assertEqual(signing.parse(tracked)[0], {'DISPATCH_BUNDLE_ID_SUFFIX': ''})
        project = (ROOT / 'project-mobile.yml').read_text()
        self.assertIn('PRODUCT_BUNDLE_IDENTIFIER: $(DISPATCH_BUNDLE_ID_PREFIX).mobile$(DISPATCH_BUNDLE_ID_SUFFIX)', project)
        # The prefix ios-signing.py reports is the projects' default.
        self.assertIn(f'    DISPATCH_BUNDLE_ID_PREFIX: {signing.PREFIX}\n', (ROOT / 'project-shared.yml').read_text())


class SigningTeamTests(unittest.TestCase):
    def test_reads_both_layouts_of_xcodes_teams(self):
        plist = {'IDEProvisioningTeams': {'me@example.com': [
                     {'teamID': 'ABCDE12345', 'teamName': 'Paul (Personal Team)', 'isFreeProvisioningTeam': True}]},
                 'IDEProvisioningTeamByIdentifier': {'x': [{'teamID': 'ZYXWV98765', 'teamName': 'Company'},
                                                           {'teamID': 'bad'}]}}
        self.assertEqual(signing.xcode_teams(plist), {'ABCDE12345': 'Paul (Personal Team) (free: 7-day profiles)',
                                                      'ZYXWV98765': 'Company'})
        self.assertEqual(signing.xcode_teams({}), {})

    def test_a_certificates_team_is_its_organisational_unit_not_the_name(self):
        pem = '-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n'

        def run(command, **kwargs):
            if command[0] == 'security':
                return subprocess.CompletedProcess(command, 0, pem * 2, '')
            subject = 'subject=UID=XYZ,CN=Apple Development: Paul (PERSON1234),OU=ABCDE12345,O=Paul,C=US\n'
            return subprocess.CompletedProcess(command, 0, subject, '')

        self.assertEqual(signing.certificate_teams(run), {'ABCDE12345': 'Apple Development: Paul (PERSON1234)'})


class DeviceDiscoveryTests(unittest.TestCase):
    def device(self, name, reality, connected=True, platform='iOS', kind='iPhone', udid=None):
        return {'identifier': 'core-' + name, 'properties': {
            'hardware': {'reality': reality, 'platform': platform, 'deviceType': kind, 'udid': udid or 'udid-' + name},
            'state': {'name': name}, 'connection': {'state': 'connected' if connected else 'disconnected'}}}

    def test_lists_real_iphones_and_ipads_only_connected_first(self):
        document = {'result': {'devices': [
            self.device('dispatch-release', 'simulated'), self.device('Old phone', 'physical', connected=False),
            self.device('Work iPhone', 'physical'), self.device('Mac', 'physical', platform='macOS', kind='Mac'),
            self.device('iPad', 'physical', kind='iPad'), self.device('Vision', 'physical', platform='xrOS', kind='RealityDevice'),
            self.device('iPad sim', 'simulated', kind='iPad')]}}
        self.assertEqual(runner.paired_iphones(document),
                         [('udid-Work iPhone', 'Work iPhone'), ('udid-iPad', 'iPad'), ('udid-Old phone', 'Old phone')])
        self.assertEqual(runner.paired_iphones({}), [])

    def test_this_xcodes_simulator_listing_has_no_phone(self):
        # The shape devicectl 642 prints for a simulator (Xcode 27): listed, but never a device to install on.
        simulator = {'identifier': '24B1', 'hardwareProperties': {'reality': 'simulated', 'platform': 'iOS'},
                     'properties': {'hardware': {'reality': 'simulated', 'platform': 'iOS', 'deviceType': 'iPhone',
                                                 'udid': '24B1'}, 'state': {'name': 'iPhone 17'}}}
        self.assertEqual(runner.paired_iphones({'result': {'devices': [simulator]}}), [])

    def test_chooses_by_name_or_udid_else_the_first(self):
        phones = [('udid-a', "Paul's iPhone"), ('udid-b', 'Work')]
        self.assertEqual(runner.choose_iphone(phones, ''), phones[0])
        self.assertEqual(runner.choose_iphone(phones, 'work'), phones[1])
        self.assertEqual(runner.choose_iphone(phones, 'UDID-B'), phones[1])
        self.assertIsNone(runner.choose_iphone(phones, 'other'))
        self.assertIsNone(runner.choose_iphone([], ''))

    def test_a_phone_is_the_destination_so_signing_can_register_it(self):
        args = type('Args', (), {'ios_device': '', 'simulator': 'iPhone Air'})()
        self.assertEqual(runner.ios_target(args, ('udid-a', 'Paul')), ('platform=iOS,id=udid-a', 'iphoneos'))
        self.assertEqual(runner.ios_target(args), ('generic/platform=iOS', 'iphoneos'))
        args.ios_device = None
        self.assertEqual(runner.ios_target(args, simulator=('SIM-A', 'iPhone Air (iOS 27.0)')),
                         ('platform=iOS Simulator,id=SIM-A', 'iphonesimulator'))

    def test_a_shared_simulator_name_picks_the_booted_one_then_the_newest_runtime(self):
        def device(udid, name='iPhone Air', state='Shutdown', available=True):
            return {'udid': udid, 'name': name, 'state': state, 'isAvailable': available}
        prefix = 'com.apple.CoreSimulator.SimRuntime.'
        # Two of one name on one runtime: what xcodebuild's name= destination refuses.
        document = {'devices': {prefix + 'iOS-27-0': [device('SIM-A'), device('SIM-B', state='Booted')]}}
        self.assertEqual(simulators.choose_simulator(document, 'iPhone Air'), ('SIM-B', 'iPhone Air (iOS 27.0, booted)'))
        document = {'devices': {
            prefix + 'iOS-26-2': [device('SIM-OLD')], prefix + 'iOS-27-0-1': [device('SIM-NEW')],
            prefix + 'iOS-27-0': [device('SIM-MID'), device('SIM-GONE', available=False)],
            prefix + 'watchOS-26-0': [device('SIM-WATCH', name='iPhone Air', state='Booted')],
            prefix + 'xrOS-26-0': [device('SIM-VISION', name='Apple Vision Pro')]}}
        self.assertEqual(simulators.choose_simulator(document, 'iphone air'), ('SIM-NEW', 'iPhone Air (iOS 27.0.1)'))
        self.assertEqual(simulators.choose_simulator(document, 'sim-old'), ('SIM-OLD', 'iPhone Air (iOS 26.2)'))
        self.assertIsNone(simulators.choose_simulator(document, 'SIM-GONE'))
        self.assertIsNone(simulators.choose_simulator(document, 'Apple Vision Pro'))
        self.assertIsNone(simulators.choose_simulator({}, 'iPhone Air'))

    def test_ipads_are_chosen_alike_and_named_by_their_family(self):
        prefix = 'com.apple.CoreSimulator.SimRuntime.'
        kind = 'com.apple.CoreSimulator.SimDeviceType.'

        def device(udid, name, device_type, state='Shutdown'):
            return {'udid': udid, 'name': name, 'state': state, 'isAvailable': True,
                    'deviceTypeIdentifier': kind + device_type}
        # iPads have no 27.1 runtime: the 27.0 one is found for an iPad's name; a custom name gets its family.
        document = {'devices': {
            prefix + 'iOS-27-1': [device('DUO', 'iPhone Duo', 'iPhone-Duo')],
            prefix + 'iOS-27-0': [device('PRO', 'iPad Pro 11-inch (M5)', 'iPad-Pro-11-inch-M5'),
                                  device('MINE', 'dispatch-ipad', 'iPad-mini-A17-Pro', state='Booted'),
                                  device('PHONE', 'dispatch-ipad-iphone', 'iPhone-17'),
                                  device('OLD', 'iPad Pro 11-inch (M5)', 'iPad-Pro-11-inch-M5')],
            prefix + 'iOS-26-2': [device('PRO26', 'iPad Pro 11-inch (M5)', 'iPad-Pro-11-inch-M5')]}}
        chosen = simulators.choose_simulator(document, 'iPad Pro 11-inch (M5)')
        self.assertEqual(chosen[1], 'iPad Pro 11-inch (M5) (iOS 27.0)')
        self.assertIn(chosen[0], ('PRO', 'OLD'))
        self.assertTrue(simulators.is_ipad(chosen[1]))
        self.assertEqual(simulators.choose_simulator(document, 'dispatch-ipad'), ('MINE', 'dispatch-ipad (iPad, iOS 27.0, booted)'))
        self.assertTrue(simulators.is_ipad('dispatch-ipad (iPad, iOS 27.0, booted)'))
        phone = simulators.choose_simulator(document, 'dispatch-ipad-iphone')
        self.assertEqual(phone, ('PHONE', 'dispatch-ipad-iphone (iPhone, iOS 27.0)'))
        self.assertFalse(simulators.is_ipad(phone[1]), 'an iPhone whose name mentions iPad')
        self.assertEqual(simulators.choose_simulator(document, 'iPhone Duo'), ('DUO', 'iPhone Duo (iOS 27.1)'))
        # Xcode 27.2 gives the Duo a runtime of its own, named after its model.
        document['devices'][prefix + 'iOS-27-2-iPhone19-4'] = [device('DUO2', 'iPhone Duo', 'iPhone-Duo')]
        self.assertEqual(simulators.choose_simulator(document, 'iPhone Duo'), ('DUO2', 'iPhone Duo (iOS 27.2)'))
        self.assertEqual(simulators.family('com.apple.CoreSimulator.SimDeviceType.Apple-Vision-Pro'), '')

    def test_an_unknown_simulator_stops_before_the_build(self):
        def run(command, **kwargs):
            self.assertEqual(command, ['xcrun', 'simctl', 'list', 'devices', 'available', '--json'])
            return subprocess.CompletedProcess(command, 0, stdout='{"devices": {}}')
        with self.assertRaisesRegex(OSError, 'No available iOS simulator named iPhone 99'):
            simulators.find_simulator('iPhone 99', run)

    def test_a_watch_keeps_its_pair_or_is_paired_with_our_phone_on_a_runtime_that_supports_it(self):
        prefix = 'com.apple.CoreSimulator.SimRuntime.'
        watch = {'udid': 'WATCH', 'name': 'Apple Watch Series 12 (46mm)', 'state': 'Shutdown'}
        devices = {'devices': {prefix + 'watchOS-27-0': [watch],
                               prefix + 'iOS-27-0': [{'udid': 'IN-USE', 'name': 'iPhone 18 Pro', 'state': 'Booted'}]}}
        # The newest runtime supports only another device type: the phone goes on the older one.
        runtimes = {'runtimes': [
            {'identifier': prefix + 'iOS-27-1', 'platform': 'iOS', 'version': '27.1', 'isAvailable': True,
             'supportedDeviceTypes': [{'name': 'iPhone Duo', 'identifier': 'type.Duo'}]},
            {'identifier': prefix + 'iOS-27-0', 'platform': 'iOS', 'version': '27.0', 'isAvailable': True,
             'supportedDeviceTypes': [{'name': 'iPhone 18 Pro', 'identifier': 'type.18Pro'}]}]}
        pairs = {'pairs': {}}
        commands = []

        def run(command, **kwargs):
            commands.append(command[2:])
            output = {('list', 'devices'): devices, ('list', 'pairs'): pairs, ('list', 'runtimes'): runtimes}
            if command[2] == 'create':
                phone = {'udid': 'OURS', 'name': command[3], 'state': 'Shutdown'}
                devices['devices'][prefix + 'iOS-27-0'].append(phone)
                return subprocess.CompletedProcess(command, 0, stdout='OURS\n')
            if command[2] == 'pair':
                pairs['pairs']['PAIR'] = {'watch': {'udid': command[3]}, 'phone': {'udid': command[4]},
                                          'state': '(active, disconnected)'}
                return subprocess.CompletedProcess(command, 0, stdout='PAIR\n')
            return subprocess.CompletedProcess(command, 0, stdout=json.dumps(output.get(tuple(command[2:4]), {})))

        found = watches.find_pair('apple watch series 12 (46mm)', run)
        self.assertEqual(found, (('OURS', 'Dispatch Watch iPhone (iOS 27.0)'),
                                 ('WATCH', 'Apple Watch Series 12 (46mm) (watchOS 27.0)')))
        self.assertEqual([command for command in commands if command[0] != 'list'],
                         [['create', 'Dispatch Watch iPhone', 'type.18Pro', prefix + 'iOS-27-0'],
                          ['pair', 'WATCH', 'OURS']])
        # Again: the pair is kept; an inactive one is made active, and nothing is created or paired twice.
        pairs['pairs']['PAIR']['state'] = '(inactive, disconnected)'
        commands.clear()
        self.assertEqual(watches.find_pair('WATCH', run)[0][0], 'OURS')
        self.assertEqual([command for command in commands if command[0] != 'list'], [['pair_activate', 'PAIR']])
        with self.assertRaisesRegex(OSError, 'No available watchOS simulator named Apple Watch Ultra'):
            watches.find_pair('Apple Watch Ultra', run)

    def test_a_device_build_stops_early_without_a_valid_config(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'signing.xcconfig'
            self.assertIn('scripts/ios-signing.py', runner.signing_problem(path))
            path.write_text('DEVELOPMENT_TEAM = x\n')
            self.assertIn('not a team id', runner.signing_problem(path))
            signing.write('ABCDE12345', '', path)
            self.assertIsNone(runner.signing_problem(path))


class EngineFrameworkTests(unittest.TestCase):
    def test_a_changed_header_makes_the_built_engine_stale(self):
        # The package compiles against the XCFramework before the app's pre-build script runs: a pull that adds to
        # the C header must rebuild it during setup, or Swift cannot find the new names.
        with tempfile.TemporaryDirectory() as directory:
            headers, framework = Path(directory) / 'include', Path(directory) / 'Engine.xcframework'
            headers.mkdir()
            (headers / 'engine.h').write_text('#define DMS_REFUSED (-10)\n')
            (headers / 'module.modulemap').write_text('module Engine {}\n')
            self.assertFalse(setup_mobile.current(framework, headers))
            for platform in ('ios-arm64', 'ios-arm64-simulator'):
                (framework / platform).mkdir(parents=True)
                shutil.copytree(headers, framework / platform / 'Headers')
            self.assertTrue(setup_mobile.current(framework, headers))
            (headers / 'engine.h').write_text('#define DMS_REFUSED (-10)\n#define DMS_HOST_NOT_FOUND (-11)\n')
            self.assertFalse(setup_mobile.current(framework, headers))
            shutil.copy(headers / 'engine.h', framework / 'ios-arm64/Headers')
            self.assertFalse(setup_mobile.current(framework, headers))
            shutil.copy(headers / 'engine.h', framework / 'ios-arm64-simulator/Headers')
            self.assertTrue(setup_mobile.current(framework, headers))
            (framework / 'ios-arm64/Headers/module.modulemap').unlink()
            self.assertFalse(setup_mobile.current(framework, headers))


def elf(machine):
    return b'\x7fELF\x02\x01\x01' + bytes(11) + machine.to_bytes(2, 'little') + bytes(40)


class AdHocTests(unittest.TestCase):
    """scripts/release/adhoc.py: the Ad Hoc profiles release/iphone.sh signs with, and the install page."""
    TEAM, PHONE = 'ABCDE12345', 'example.fictional.mobile'
    CERTIFICATE = b'fictional distribution certificate'

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.folder = self.root / 'profiles'
        self.folder.mkdir()
        self.decoded = {}
        xcode = [self.root / 'xcode-new', self.root / 'xcode-old']
        patcher = unittest.mock.patch.object(adhoc, 'XCODE', xcode)
        patcher.start()
        self.addCleanup(patcher.stop)
        patcher = unittest.mock.patch.object(adhoc.subprocess, 'run', self.run_tool)
        patcher.start()
        self.addCleanup(patcher.stop)

    def run_tool(self, command, **_):
        if command[:2] == ['security', 'find-identity']:
            digest = hashlib.sha1(self.CERTIFICATE).hexdigest().upper()
            return subprocess.CompletedProcess(command, 0, f'  1) {digest} "Apple Distribution: Fictional Person ({self.TEAM})"\n', '')
        return subprocess.CompletedProcess(command, 0, plistlib.dumps(self.decoded[command[-1]]), b'')

    def profile(self, bundle, name=None, **changes):
        from datetime import datetime, timedelta
        entitlements = {'application-identifier': f'{self.TEAM}.{bundle}'}
        if bundle != self.PHONE:
            entitlements['com.apple.security.application-groups'] = ['group.' + self.PHONE]
        profile = {'Name': f'Fictional {bundle}', 'UUID': f'UUID-{bundle}', 'TeamIdentifier': [self.TEAM],
                   'Entitlements': entitlements, 'ProvisionedDevices': ['fictional-udid-1', 'fictional-udid-2'],
                   'DeveloperCertificates': [self.CERTIFICATE], 'CreationDate': datetime(2026, 1, 1),
                   'ExpirationDate': datetime.now() + timedelta(days=200)}
        profile.update(changes)
        path = self.folder / f'{name or bundle}.mobileprovision'
        path.write_bytes(b'signed')
        self.decoded[str(path)] = profile

    def check(self):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            adhoc.profiles(str(self.folder), self.TEAM, self.PHONE, str(self.root / 'options.plist'))
        return output.getvalue()

    def test_profiles_are_installed_and_named_in_the_export_options(self):
        bundles = [self.PHONE, self.PHONE + '.watchkitapp', self.PHONE + '.watchkitapp.widgets']
        for bundle in bundles:
            self.profile(bundle)
        self.assertRegex(self.check(), r'^3 profiles, until \d{4}-\d\d-\d\d, 2 devices\n$')
        options = plistlib.loads((self.root / 'options.plist').read_bytes())
        self.assertEqual(options['provisioningProfiles'], {bundle: f'UUID-{bundle}' for bundle in bundles})
        self.assertEqual((options['method'], options['signingStyle'], options['teamID']), ('release-testing', 'manual', self.TEAM))
        for folder in adhoc.XCODE:
            self.assertEqual(sorted(path.name for path in folder.iterdir()),
                             sorted(f'UUID-{bundle}.mobileprovision' for bundle in bundles))

    def test_the_newest_usable_profile_of_a_bundle_wins(self):
        from datetime import datetime
        for bundle in [self.PHONE, self.PHONE + '.watchkitapp', self.PHONE + '.watchkitapp.widgets']:
            self.profile(bundle)
        self.profile(self.PHONE, name='newer', UUID='UUID-newer', CreationDate=datetime(2026, 6, 1))
        self.check()
        options = plistlib.loads((self.root / 'options.plist').read_bytes())
        self.assertEqual(options['provisioningProfiles'][self.PHONE], 'UUID-newer')

    def test_names_what_is_wrong_with_each_profile(self):
        from datetime import datetime
        self.profile(self.PHONE, ProvisionedDevices=[])
        self.profile(self.PHONE, name='expired', ExpirationDate=datetime(2025, 1, 1))
        self.profile(self.PHONE + '.watchkitapp', Entitlements={'application-identifier': f'{self.TEAM}.{self.PHONE}.watchkitapp'})
        self.profile(self.PHONE + '.watchkitapp.widgets', DeveloperCertificates=[b'another certificate'])
        self.profile(self.PHONE + '.watchkitapp.widgets', name='managed', IsXcodeManaged=True)
        with self.assertRaises(SystemExit) as stopped:
            self.check()
        message = str(stopped.exception.code)
        for expected in ('not a Distribution, Ad Hoc profile', 'expired on 2025-01-01', 'no App Group group.' + self.PHONE,
                         'made for another certificate', 'Xcode-managed',
                         f'no usable Ad Hoc profile for {self.PHONE}, {self.PHONE}.watchkitapp, {self.PHONE}.watchkitapp.widgets'):
            self.assertIn(expected, message)
        self.assertFalse((self.root / 'options.plist').exists())

    def test_another_teams_identity_signs_nothing(self):
        self.TEAM = 'ZYXWV98765'
        with self.assertRaises(SystemExit) as stopped:
            adhoc.profiles(str(self.folder), 'ZYXWV98764', self.PHONE, str(self.root / 'options.plist'))
        self.assertIn('no valid Apple Distribution identity of team ZYXWV98764', str(stopped.exception.code))

    def site(self, page='<div class="fine"><span>version 0.0.1</span><span>iOS 26+</span></div>', url=None):
        folder = self.root / 'site'
        folder.mkdir(exist_ok=True)
        (folder / 'index.html').write_text(f'<h1>Fictional</h1>{page}')
        (folder / 'manifest.plist').write_bytes(plistlib.dumps({'items': [{
            'assets': [{'kind': 'software-package', 'url': url or 'https://example.invalid/hidden/Dispatch.ipa'},
                       {'kind': 'display-image', 'url': 'https://example.invalid/hidden/icon.png'}],
            'metadata': {'bundle-identifier': self.PHONE, 'bundle-version': '0.0.1', 'kind': 'software', 'title': 'Dispatch'}}]}))
        return folder

    def test_the_site_gets_the_build_and_keeps_its_addresses(self):
        folder, ipa = self.site(), self.root / 'built.ipa'
        ipa.write_bytes(b'fictional ipa')
        before = plistlib.loads((folder / 'manifest.plist').read_bytes())
        with contextlib.redirect_stdout(io.StringIO()) as output:
            adhoc.site(str(folder), self.PHONE)
        self.assertEqual(output.getvalue(), 'installs Dispatch.ipa, from 2 files\n')
        adhoc.site(str(folder), self.PHONE, str(ipa), '1.2.3', adhoc.label('1.2.3', '20260101.1200'))
        self.assertEqual((folder / 'Dispatch.ipa').read_bytes(), b'fictional ipa')
        after = plistlib.loads((folder / 'manifest.plist').read_bytes())
        self.assertEqual(after['items'][0]['metadata']['bundle-version'], '1.2.3')
        self.assertEqual(after['items'][0]['assets'], before['items'][0]['assets'])
        self.assertEqual((folder / 'index.html').read_text(),
                         '<h1>Fictional</h1><div class="fine"><span>version 1.2.3-20260101.1200</span><span>iOS 26+</span></div>')
        self.assertEqual(adhoc.label('0.1.7', '20261110.0403'), '0.1.7-20261110.0403')
        self.assertEqual(adhoc.address(str(folder)), 'https://example.invalid/hidden/')

    def test_the_configured_address_replaces_the_manifests(self):
        folder, ipa = self.site(), self.root / 'built.ipa'
        ipa.write_bytes(b'fictional ipa')
        elsewhere = 'https://example.invalid/elsewhere'
        self.assertEqual(adhoc.address(str(folder), elsewhere + '/'), elsewhere + '/')
        adhoc.site(str(folder), self.PHONE, str(ipa), '1.2.3', '1.2.3-20260101.1200', elsewhere)
        after = plistlib.loads((folder / 'manifest.plist').read_bytes())
        self.assertEqual([asset['url'] for asset in after['items'][0]['assets']],
                         [elsewhere + '/Dispatch.ipa', elsewhere + '/icon.png'])
        with self.assertRaises(SystemExit) as stopped:
            adhoc.site(str(folder), self.PHONE, url='http://example.invalid/elsewhere')
        self.assertIn('must be an https:// address', str(stopped.exception.code))

    def test_a_site_it_cannot_fill_in_stops_it(self):
        for page, url, expected in [('<p>no version</p>', None, 'must say the version once'),
                                    ('<span>version 1</span><span>version 2</span>', None, 'must say the version once'),
                                    (None, 'http://example.invalid/Dispatch.ipa', 'an https:// address ending in .ipa'),
                                    (None, 'https://example.invalid/Dispatch.zip', 'an https:// address ending in .ipa')]:
            with self.subTest(expected=expected, page=page, url=url):
                folder = self.site(**({'page': page} if page else {}), url=url)
                with self.assertRaises(SystemExit) as stopped:
                    adhoc.site(str(folder), self.PHONE)
                self.assertIn(expected, str(stopped.exception.code))
        with self.assertRaises(SystemExit) as stopped:
            adhoc.site(str(self.site()), 'example.fictional.other')
        self.assertIn('the bundle-identifier must be example.fictional.other', str(stopped.exception.code))
        with self.assertRaises(SystemExit):
            adhoc.site(str(self.root / 'nothing'), self.PHONE)


class ReleaseScriptTests(unittest.TestCase):
    """scripts/release/ui.sh, which the signing machine's scripts share."""

    def test_a_step_hides_none_of_the_callers_variables(self):
        # iphone.sh's publish_record runs in a step and names the record's folder and the page after $label: a local
        # of step's under that name made every build "recorded".
        script = ('source "$1/scripts/release/ui.sh"; out="$2" label=0.1.7-20261110.1432 log=mine begun=early; '
                  'record() { echo "$label $log $begun" > "$out/seen"; }; step recorded "$out/step.log" record')
        with tempfile.TemporaryDirectory() as folder:
            result = subprocess.run(['bash', '-c', script, '_', str(ROOT), folder], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((Path(folder) / 'seen').read_text(), '0.1.7-20261110.1432 mine early\n')
        self.assertIn('recorded', result.stdout)


class ReleaseBundleTests(unittest.TestCase):
    def bundle(self, directory):
        helper = Path(directory) / 'DispatchMobile.app/helper'
        helper.mkdir(parents=True)
        binaries = {'darwin-arm64': b'\xca\xfe\xba\xbe mac', 'linux-aarch64': elf(183), 'linux-x86_64': elf(62)}
        for name, binary in binaries.items():
            (helper / (name + '.gz')).write_bytes(gzip.compress(binary))
        digest = b''.join(hashlib.sha256(binaries[name]).digest() for name in release.HELPERS)
        (helper / 'version').write_text(hashlib.sha256(digest).hexdigest() + '\n')
        return helper.parent

    def test_a_complete_bundle_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            app = self.bundle(directory)
            version = (app / 'helper/version').read_text().strip()
            self.assertEqual(release.helper_problems(app, lambda _: ['arm64'], version), [])

    def test_names_every_helper_fault(self):
        with tempfile.TemporaryDirectory() as directory:
            app = self.bundle(directory)
            (app / 'helper/linux-x86_64.gz').write_bytes(gzip.compress(elf(183)))
            # A universal Mac helper is a fault now: Apple silicon only.
            problems = release.helper_problems(app, lambda _: ['x86_64', 'arm64'], 'other')
            self.assertTrue(any('darwin-arm64 has' in problem for problem in problems), problems)
            self.assertTrue(any('linux-x86_64 is not an ELF for machine 62' in problem for problem in problems))
            self.assertTrue(any('not the hash of the bundled binaries' in problem for problem in problems))
            self.assertTrue(any('differs from build/helper-rust' in problem for problem in problems))
        with tempfile.TemporaryDirectory() as directory:
            app = self.bundle(directory)
            (app / 'helper/linux-aarch64.gz').unlink()
            self.assertEqual(release.helper_problems(app, lambda _: []), ['missing helper/linux-aarch64.gz'])
        # A helper bundled as is: what App Store Connect refused ("Invalid bundle structure").
        with tempfile.TemporaryDirectory() as directory:
            app = self.bundle(directory)
            (app / 'helper/darwin-arm64').write_bytes(b'\xca\xfe\xba\xbe mac')
            problems = release.helper_problems(app, lambda _: ['arm64'])
            self.assertEqual(problems, ['helper/darwin-arm64 is bundled as is; App Store Connect refuses it (bundle it gzipped)'])

    IPHONE = ['UIInterfaceOrientationPortrait', 'UIInterfaceOrientationLandscapeLeft', 'UIInterfaceOrientationLandscapeRight']

    def info(self, **changes):
        info = {'CFBundleIdentifier': 'yachts.dispatch.pilot.mobile', 'NSFaceIDUsageDescription': 'Keys',
                'NSLocalNetworkUsageDescription': 'Hosts', 'NSMicrophoneUsageDescription': 'Dictation',
                'NSSpeechRecognitionUsageDescription': 'Dictation on this device', 'UIBackgroundModes': ['fetch'],
                'BGTaskSchedulerPermittedIdentifiers': ['yachts.dispatch.pilot.mobile.refresh'], 'UIDeviceFamily': [1, 2],
                'UISupportedInterfaceOrientations': self.IPHONE,
                'UISupportedInterfaceOrientations~ipad': self.IPHONE + ['UIInterfaceOrientationPortraitUpsideDown']}
        info.update(changes)
        return info

    def test_info_plist_needs_the_prompts_and_refresh(self):
        self.assertEqual(release.info_problems(self.info()), [])
        bare = {'CFBundleIdentifier': 'x', 'UIDeviceFamily': [1, 2], 'UISupportedInterfaceOrientations': self.IPHONE,
                'UISupportedInterfaceOrientations~ipad': self.info()['UISupportedInterfaceOrientations~ipad']}
        self.assertEqual(len(release.info_problems(bare)), 6, release.info_problems(bare))
        problems = release.info_problems(self.info(NSSpeechRecognitionUsageDescription='Dictation on this iPhone.'))
        self.assertEqual(len(problems), 1)
        self.assertIn('names a device', problems[0])

    def test_info_plist_is_for_iphone_and_ipad(self):
        for changes, expected in (({'UIDeviceFamily': [1]}, 'UIDeviceFamily'),
                                  ({'UISupportedInterfaceOrientations~ipad': self.IPHONE}, 'UISupportedInterfaceOrientations~ipad'),
                                  ({'UISupportedInterfaceOrientations': self.IPHONE + ['UIInterfaceOrientationPortraitUpsideDown']},
                                   'UISupportedInterfaceOrientations is'),
                                  ({'UIRequiresFullScreen': True}, 'Split View')):
            with self.subTest(changes=changes):
                problems = release.info_problems(self.info(**changes))
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(expected, problems[0])
        self.assertEqual(release.info_problems(self.info(UIDeviceFamily=[2, 1], UIRequiresFullScreen=False)), [])

    def test_the_apps_info_plist_and_project_pass(self):
        # The built plist gets UIDeviceFamily from TARGETED_DEVICE_FAMILY (project-mobile.yml), the rest from the source.
        project = (ROOT / 'project-mobile.yml').read_text()
        self.assertIn('TARGETED_DEVICE_FAMILY: "1,2"', project)
        source = plistlib.loads((ROOT / 'Mobile/App/Info.plist').read_bytes())
        source['CFBundleIdentifier'] = 'yachts.dispatch.pilot.mobile'
        source['BGTaskSchedulerPermittedIdentifiers'] = ['yachts.dispatch.pilot.mobile.refresh']
        source['UIDeviceFamily'] = [1, 2]
        self.assertEqual(release.info_problems(source), [])


class PrivacyManifestTests(unittest.TestCase):
    def test_the_apps_manifest_is_well_formed(self):
        manifest = plistlib.loads((ROOT / 'Mobile/App/PrivacyInfo.xcprivacy').read_bytes())
        self.assertEqual(release.privacy_problems(manifest), [])
        self.assertIs(manifest['NSPrivacyTracking'], False)
        self.assertEqual(manifest['NSPrivacyCollectedDataTypes'], [])
        self.assertEqual(release.declared(manifest), {'NSPrivacyAccessedAPICategoryUserDefaults',
                                                      'NSPrivacyAccessedAPICategoryFileTimestamp'})

    def test_flags_tracking_collection_and_wrong_reasons(self):
        manifest = {'NSPrivacyTracking': True, 'NSPrivacyTrackingDomains': ['x.com'],
                    'NSPrivacyCollectedDataTypes': [{}], 'Extra': 1, 'NSPrivacyAccessedAPITypes': [
                        {'NSPrivacyAccessedAPIType': 'NSPrivacyAccessedAPICategoryUserDefaults',
                         'NSPrivacyAccessedAPITypeReasons': ['C617.1']},
                        {'NSPrivacyAccessedAPIType': 'NSPrivacyAccessedAPICategoryDiskSpace',
                         'NSPrivacyAccessedAPITypeReasons': []},
                        {'NSPrivacyAccessedAPIType': 'Unknown'}]}
        problems = release.privacy_problems(manifest)
        self.assertEqual(len(problems), 7, problems)

    def test_maps_imports_and_selectors_to_categories(self):
        used = release.used_categories({'_stat', '_fstat', '_OBJC_CLASS_$_NSUserDefaults', '_malloc'},
                                       {'setEarliestBeginDate:', 'systemUptime'})
        self.assertEqual(used, {'NSPrivacyAccessedAPICategoryFileTimestamp': ['_fstat', '_stat'],
                                'NSPrivacyAccessedAPICategoryUserDefaults': ['_OBJC_CLASS_$_NSUserDefaults'],
                                'NSPrivacyAccessedAPICategorySystemBootTime': ['systemUptime']})
        self.assertEqual(release.used_categories({'_statfs'}, {'activeInputModes'}).keys(),
                         {'NSPrivacyAccessedAPICategoryDiskSpace', 'NSPrivacyAccessedAPICategoryActiveKeyboards'})


class SizeTableTests(unittest.TestCase):
    MAP = '''# Path: /x/DispatchMobile.app/DispatchMobile
# Arch: arm64
# Object files:
[  0] linker synthesized
[  1] /b/DispatchMobile.build/Objects-normal/arm64/MobileRoot.o
[  2] /b/Release-iphoneos/libdispatch_mobile_ssh.a(dispatch_mobile_ssh-1.cgu.0.rcgu.o)
[  3] /b/Release-iphoneos/Term.framework/Term(Surface.o)
# Sections:
# Address\tSize    \tSegment\tSection
0x100000000\t0x00001000\t__TEXT\t__text
# Symbols:
# Address\tSize    \tFile  Name
0x100000000\t0x00000100\t[  1] _main
0x100000100\t0x00000200\t[  2] _ssh_connect
0x100000300\t0x00000010\t[  2] _ssh_close
0x100000310\t0x00000040\t[  3] _surface
0x100000350\t0x00000008\t[  0] __mh_execute_header
# Dead Stripped Symbols:
#        \tSize    \tFile  Name
<<dead>> \t0x00009000\t[  2] _unused
'''

    def test_counts_live_symbols_per_object_and_leaves_dead_ones_out(self):
        sizes = release.parse_link_map(self.MAP)
        self.assertEqual(sizes['/b/Release-iphoneos/libdispatch_mobile_ssh.a(dispatch_mobile_ssh-1.cgu.0.rcgu.o)'], 0x210)
        self.assertEqual(sum(sizes.values()), 0x100 + 0x210 + 0x40 + 0x8)
        self.assertEqual({release.code_group(path) for path in sizes},
                         {'App code (Mobile/ and shared Dispatch/)', 'SSH engine (Rust russh, ring, tokio)',
                          'Term (emulator)', 'Linker and system stubs'})

    def test_rows_add_up_to_the_bundle(self):
        with tempfile.TemporaryDirectory() as directory:
            app = ReleaseBundleTests.bundle(None, directory)
            (app / 'DispatchMobile').write_bytes(bytes(1000))
            (app / 'TermFonts').mkdir()
            (app / 'TermFonts/a.ttf').write_bytes(bytes(300))
            (app / 'ThirdPartyLicenses').mkdir()
            (app / 'Info.plist').write_bytes(bytes(5))
            rows = release.size_rows(app, release.parse_link_map(self.MAP))
            total = rows[0][1]
            self.assertEqual(total, sum(size for label, size, indented in rows[1:] if not indented))
            self.assertEqual(dict((label, size) for label, size, _ in rows)['The rest (assets, themes, plists, icons)'], 5)
            self.assertIn('SSH engine', release.format_rows(rows))


if __name__ == '__main__':
    unittest.main()
