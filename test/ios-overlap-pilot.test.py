#!/usr/bin/env python3
"""Local runner regression; does not launch a simulator or an XCTest."""
import importlib.util
import os
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('pilot', Path(__file__).with_name('ios-overlap-pilot.py'))
pilot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pilot)


class LaneEnvironment(unittest.TestCase):
    def test_controller_gets_broker_home_without_losing_private_paths(self):
        for lane in ('A', 'B'):
            with self.subTest(lane=lane):
                inherited = {'HOME': f'/private/{lane}/home', 'TMPDIR': f'/private/{lane}/tmp',
                             'PILOT_XCODE_HOME': '/simulator-broker', 'PATH': '/usr/bin'}
                fixture = {**inherited, 'TEST_RUNNER_DISPATCH_LIVE_FIXTURE': f'/private/{lane}/live.json'}
                with patch.dict(os.environ, inherited, clear=True):
                    env = pilot.xcode_env(fixture)
                self.assertEqual(list(env).count('HOME'), 1)
                self.assertEqual(list(env).count('TMPDIR'), 1)
                self.assertEqual(env['HOME'], '/simulator-broker')
                self.assertEqual(env['TMPDIR'], inherited['TMPDIR'])
                self.assertEqual(env['TEST_RUNNER_DISPATCH_LIVE_FIXTURE'], fixture['TEST_RUNNER_DISPATCH_LIVE_FIXTURE'])
                self.assertEqual(fixture['HOME'], inherited['HOME'])


if __name__ == '__main__':
    unittest.main()
