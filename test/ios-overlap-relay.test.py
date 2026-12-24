#!/usr/bin/env python3
"""An ordinary pilot lane does not build or request the fault-injection relay."""
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('pilot', Path(__file__).with_name('ios-overlap-pilot.py'))
pilot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pilot)


class StartingWorkers(Exception):
    pass


class StartingFixture(Exception):
    pass


class RelayWork(unittest.TestCase):
    def test_driver_reaches_workers_without_loading_the_relay_builder(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            products = root / 'build/ios-overlap/Build/Products'
            products.mkdir(parents=True)
            (products / 'DispatchMobile_probe.xctestrun').touch()
            with patch.object(pilot.ios, 'ROOT', root), patch.object(pilot, 'sample'), \
                 patch.object(pilot.ios, 'build_xctest', return_value=0), \
                 patch.object(importlib.util, 'spec_from_file_location',
                              side_effect=AssertionError('The driver tried to load the relay builder')), \
                 patch.object(pilot.sp, 'Popen', side_effect=StartingWorkers):
                with self.assertRaises(StartingWorkers):
                    pilot.main(root / 'report', ['A' * 36, 'B' * 36])

    def test_ordinary_native_cases_start_the_standard_fixture(self):
        # Exercise the real ios.live_fixture selector/argument handling; stop at the subprocess boundary.
        for case in pilot.CASES:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch)
                (root / case).mkdir()
                invocations = []

                def at_spawn(command, **_):
                    invocations.append(command)
                    raise StartingFixture

                with patch.dict(os.environ, {'TEST_RUNNER_DISPATCH_LIVE_FIXTURE': ''}), \
                     patch.multiple(pilot.ios, JOURNAL=root, STAGE=root), \
                     patch.object(pilot.ios, 'terminations'), \
                     patch.object(pilot, 'Path', side_effect=lambda value: root if value == '/tmp' else Path(value)), \
                     patch.object(subprocess, 'run', side_effect=at_spawn):
                    with self.assertRaises(StartingFixture):
                        pilot.lane(root, case, 'owned-simulator', root / 'app.xctestrun')
                [command] = invocations
                self.assertEqual(command[2], 'start')
                self.assertNotIn('--readback-relay', command)


if __name__ == '__main__':
    unittest.main()
