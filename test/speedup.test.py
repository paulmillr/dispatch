#!/usr/bin/env python3
"""Unit tests for host-parallel Release launch, iOS multi-simulator sharding, and concurrent test orchestration."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import all as run_all  # noqa: E402
import ios  # noqa: E402
import vm  # noqa: E402
import xcode  # noqa: E402


class HostReleaseTests(unittest.TestCase):
    def test_sharded_full_overlaps_host_release_build_and_runs_guest_launch_with_app(self):
        selection = {'selected': ['DispatchTests/AlphaTests/testA', 'DispatchTests/BetaTests/testB'],
                     'excluded': {}, 'unclassified': [], 'suite': 'full'}
        args = type('Args', (), {'selection': selection, 'tests': [], 'suite': 'full', 'skip': [],
                                 'recheck': False, 'benchmarks': False, 'live': False, 'capture': False,
                                 'guest_build': False})()
        events = []
        build_started = threading.Event()
        shards_running = threading.Event()
        commands = []

        class FakeProc:
            def __init__(self, command, **kwargs):
                commands.append(command)
                self.vm_name = command[command.index('--vm') + 1]
                self.run_id = command[command.index('--run-id') + 1]
                self.cls = command[command.index('--shard-classes') + 1]
                self.root = kwargs['cwd']
                self.stdout = iter([f'Running tests inside {self.vm_name}; log: test.log\n'])

            def wait(self):
                # Wait briefly so the overlapped host release build begins while shards are active.
                build_started.wait(2)
                shards_running.set()
                build_dir = self.root / 'build/vm-tests' / self.run_id / 'build'
                build_dir.mkdir(parents=True, exist_ok=True)
                case_id = 'DispatchTests/AlphaTests/testA' if 'Alpha' in self.cls else 'DispatchTests/BetaTests/testB'
                (build_dir / 'TestSummary.json').write_text(json.dumps({
                    'totalTestCount': 1, 'passedTests': 1, 'failedTests': 0, 'skippedTests': 0,
                    'expectedFailures': 0, 'testFailures': [], 'devicesAndConfigurations': [],
                    'topInsights': [], 'startTime': 1, 'finishTime': 2, 'result': 'Passed',
                }))
                (build_dir / 'TestTimings.json').write_text(json.dumps({
                    'complete': True, 'source_fingerprint': 'abc',
                    'cases': [{'identifier': case_id, 'seconds': 1.0, 'outcome': 'Passed'}],
                }))
                return 0

        def fake_release_build(log_path):
            events.append('host_release_build')
            build_started.set()
            return 0, 12.5

        def fake_release_launch(target_vm, log_path):
            events.append(('guest_release_launch', target_vm))
            return 0, 8.2

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with patch.object(vm, 'ROOT', root), \
                 patch.object(vm, 'run'), \
                 patch.object(vm, 'host_build'), \
                 patch.object(vm, 'host_lock', side_effect=lambda *a, **k: contextmanager(lambda: (yield))()), \
                 patch.object(vm.subprocess, 'Popen', side_effect=FakeProc), \
                 patch.object(vm, 'host_release_build', side_effect=fake_release_build), \
                 patch.object(vm, 'guest_release_launch', side_effect=fake_release_launch), \
                 patch('builtins.print'):
                code = vm.test_sharded('disp1', 'disp2', args,
                                       [['DispatchTests/AlphaTests'], ['DispatchTests/BetaTests']], [10.0, 10.0])
            self.assertEqual(code, 0)
            self.assertEqual(events, ['host_release_build', ('guest_release_launch', 'disp1')])
            for cmd in commands:
                self.assertIn('--skip-release-launch', cmd)
            merged_files = list((root / 'build/vm-tests').glob('*/TestTimings.json'))
            self.assertEqual(len(merged_files), 1)
            merged = json.loads(merged_files[0].read_text())
            self.assertEqual(merged['release_launch']['build_exit_code'], 0)
            self.assertEqual(merged['release_launch']['launch_exit_code'], 0)
            self.assertIn('host_build_seconds', merged)

    def test_xcode_skips_release_launch_when_env_set_and_passes_app_override(self):
        parent = Path(__file__).resolve().parent.parent / 'build/runner-tests'
        parent.mkdir(parents=True, exist_ok=True)
        selection = {'selected': ['DispatchTests/Example/test'], 'suite': 'full'}
        timing = dict(complete=True, missing_identifiers=[], unexpected_identifiers=[], duplicate_identifiers=[])

        for env_extra, expected_release_cmd in [
            ({'DISPATCH_TEST_SKIP_RELEASE_LAUNCH': '1'}, None),
            ({'DISPATCH_TEST_RELEASE_APP': '/tmp/Release/Dispatch.app'}, ['--app', '/tmp/Release/Dispatch.app']),
        ]:
            with self.subTest(env=env_extra), tempfile.TemporaryDirectory(dir=parent) as directory:
                root = Path(directory)
                release_calls = []

                def fake_run(command, **kwargs):
                    if len(command) > 1 and str(command[1]).endswith('release.py'):
                        release_calls.append(command[2:])
                    return subprocess.CompletedProcess(command, 0)

                with patch.dict(os.environ, env_extra), \
                     patch.object(xcode, 'machine', return_value=[]), \
                     patch.object(xcode, 'processes', return_value=[]), \
                     patch.object(xcode, 'unique_keys', return_value=[]), \
                     patch.object(xcode, 'ensure_build', return_value=root / 'plan'), \
                     patch.object(xcode, 'JOURNAL', str(root / 'dt')), \
                     patch.object(xcode.subprocess, 'run', side_effect=fake_run), \
                     patch.object(xcode.subprocess, 'check_output', return_value='Xcode'), \
                     patch.object(xcode.platform, 'platform', return_value='macOS'), \
                     patch.object(xcode.codex_fixture, 'resources', return_value={}), \
                     patch.object(xcode, 'fingerprint', return_value='inputs'), \
                     patch.object(xcode, 'report', return_value=timing):
                    xcode.execute(root, selection['selected'], selection=selection, live=True)
                if expected_release_cmd is None:
                    self.assertEqual(release_calls, [])
                else:
                    self.assertEqual(release_calls, [expected_release_cmd])


class IOSShardingTests(unittest.TestCase):
    def test_discover_ios_classes_covers_manifest(self):
        classes, counts = ios.discover_ios_classes(ios.ROOT)
        self.assertGreaterEqual(len(classes), 100)
        manifest_classes = {c.split('/')[1] for c in ios.manifest() if c.startswith('DispatchMobileTests/')}
        self.assertTrue(manifest_classes <= set(classes))
        self.assertGreater(sum(counts.values()), 1200)
        # Base classes have no tests of their own: a lane given one ran nothing (XCTest threw building its suite).
        self.assertNotIn('XCTestCase', classes)
        self.assertNotIn('RecordedCase', classes)

    def test_plan_ios_shards_balances_classes_and_pins_primary_only(self):
        class_sels = {f'Class{i}Tests': [f'DispatchMobileTests/Class{i}Tests'] for i in range(10)}
        timings = {f'Class{i}Tests': float((i + 1) * 10) for i in range(10)}
        shard_maps, loads = ios.plan_ios_shards(class_sels, 4, timings=timings, primary_only={'Class0Tests'})
        self.assertEqual(len(shard_maps), 4)
        self.assertIn('Class0Tests', shard_maps[0])
        union = set().union(*shard_maps)
        self.assertEqual(union, set(class_sels))
        self.assertEqual(sum(len(s) for s in shard_maps), len(class_sels))
        self.assertLessEqual(max(loads) - min(loads), 50.0)

    def test_plan_ios_shards_splits_a_class_heavier_than_a_lanes_share(self):
        # One slow class (eight cases, 180 s) beside many quick ones: its cases spread over the lanes.
        class_sels = {'SlowTests': ['DispatchMobileTests/SlowTests'], 'PinnedTests': ['DispatchMobileTests/PinnedTests']}
        class_sels.update({f'Quick{i}Tests': [f'DispatchMobileTests/Quick{i}Tests'] for i in range(12)})
        timings = {'SlowTests': 180.0, 'PinnedTests': 200.0, **{f'Quick{i}Tests': 10.0 for i in range(12)}}
        slow = [f'DispatchMobileTests/SlowTests/test{i}' for i in range(8)]
        pinned = [f'DispatchMobileTests/PinnedTests/test{i}' for i in range(8)]
        shard_maps, loads = ios.plan_ios_shards(class_sels, 4, timings=timings, primary_only={'PinnedTests'},
                                                class_cases={'SlowTests': slow, 'PinnedTests': pinned})
        pieces = [k for shard in shard_maps for k in shard if k.startswith('SlowTests#')]
        self.assertGreater(len(pieces), 1)
        self.assertEqual(sorted(sel for shard in shard_maps for k, sels in shard.items() if k.startswith('SlowTests#')
                                for sel in sels), sorted(slow))
        self.assertNotIn('SlowTests', set().union(*shard_maps))
        # A recorded class stays whole on the primary lane: its recordings name that lane's journal.
        self.assertEqual(shard_maps[0]['PinnedTests'], ['DispatchMobileTests/PinnedTests'])
        self.assertLess(max(loads), 180.0 + 200.0)

    def test_plan_ios_shards_keeps_only_recorded_cases_of_a_heavy_pinned_class_on_the_primary_lane(self):
        class_sels = {'MixedTests': ['DispatchMobileTests/MixedTests']}
        class_sels.update({f'Quick{i}Tests': [f'DispatchMobileTests/Quick{i}Tests'] for i in range(12)})
        timings = {'MixedTests': 200.0, **{f'Quick{i}Tests': 10.0 for i in range(12)}}
        mixed = [f'DispatchMobileTests/MixedTests/test{i}' for i in range(10)]
        shard_maps, loads = ios.plan_ios_shards(class_sels, 4, timings=timings, primary_only={'MixedTests'},
                                                class_cases={'MixedTests': mixed}, recorded=set(mixed[:2]))
        self.assertEqual(shard_maps[0]['MixedTests#recorded'], mixed[:2])
        placed = sorted(sel for shard in shard_maps for key, sels in shard.items() if key.startswith('MixedTests#')
                        for sel in sels)
        self.assertEqual(placed, sorted(mixed))
        self.assertTrue(any(key.startswith('MixedTests#live') for shard in shard_maps[1:] for key in shard))
        self.assertLess(max(loads), 200.0)

    def test_ensure_shard_simulators_reuses_and_creates_missing(self):
        fake_listing = json.dumps({
            'devices': {
                'com.apple.CoreSimulator.SimRuntime.iOS-27-2': [
                    {'udid': 'UUID-0', 'name': 'iPhone Air', 'isAvailable': True,
                     'deviceTypeIdentifier': 'com.apple.CoreSimulator.SimDeviceType.iPhone-Air'},
                    {'udid': 'UUID-1', 'name': 'Dispatch Shard 1 (iPhone Air)', 'isAvailable': True,
                     'deviceTypeIdentifier': 'com.apple.CoreSimulator.SimDeviceType.iPhone-Air'},
                ]
            }
        })
        created_calls = []

        def fake_run(cmd, **kwargs):
            if cmd[:3] == ['xcrun', 'simctl', 'list']:
                return subprocess.CompletedProcess(cmd, 0, stdout=fake_listing)
            if cmd[:3] == ['xcrun', 'simctl', 'create']:
                created_calls.append(cmd)
                return subprocess.CompletedProcess(cmd, 0, stdout=f'UUID-{len(created_calls) + 1}\n')
            raise AssertionError(f'Unexpected command: {cmd}')

        udids = ios.ensure_shard_simulators('UUID-0', 'iPhone Air', 3, run=fake_run)
        self.assertEqual(udids, ['UUID-0', 'UUID-1', 'UUID-2'])
        self.assertEqual(len(created_calls), 1)
        self.assertEqual(created_calls[0][3], 'Dispatch Shard 2 (iPhone Air)')

    def test_a_run_shuts_down_only_the_simulators_it_booted_and_nobody_else_uses(self):
        up, calls = {'UP'}, []

        def spawn(cmd, **kwargs):
            verb, udid = cmd[2:]
            calls.append((verb, udid))
            refused = verb == 'boot' and udid in up
            (up.add if verb == 'boot' else up.discard)(udid)
            return type('Process', (), {'wait': lambda self: 149 if refused else 0})()

        with tempfile.TemporaryDirectory() as folder:
            runs = [ios.Simulators(spawn, Path(folder)) for _ in range(2)]
            with self.assertRaises(SystemExit):  # A run that is ended cleans up too.
                with runs[0] as first:
                    first.boot(['UP', 'SHARED', 'OWN'])
                    runs[1].boot(['SHARED'])
                    raise SystemExit(143)
            self.assertEqual([call for call in calls if call[0] == 'shutdown'], [('shutdown', 'OWN')])
            self.assertEqual(up, {'UP', 'SHARED'})
            with runs[1]:
                pass
            self.assertEqual(up, {'UP', 'SHARED'}, 'the second run did not boot it')


class AllRunnerTests(unittest.TestCase):
    def test_build_commands_includes_selected_legs(self):
        args = type('Args', (), {
            'no_mac': False, 'no_ios': False, 'with_watch': True, 'with_rust': True,
            'suite': 'full', 'vm': 'disp1', 'shard_vm': 'disp2', 'mac_shards': '2',
            'ios_shards': '4', 'simulator': None, 'simulators': None, 'live': False, 'recheck': False,
        })()
        legs = run_all.build_commands(args)
        self.assertEqual([label for label, _, _ in legs], ['mac', 'ios', 'watch', 'rust'])
        mac_cmd = legs[0][1]
        self.assertIn('--vm', mac_cmd)
        self.assertIn('disp1', mac_cmd)
        ios_cmd = legs[1][1]
        self.assertIn('--shards', ios_cmd)
        self.assertIn('4', ios_cmd)


if __name__ == '__main__':
    unittest.main()
