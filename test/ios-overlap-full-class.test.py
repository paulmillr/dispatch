#!/usr/bin/env python3
"""Runner coverage for discovery, isolation, and fail-closed native receipts."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('pilot', Path(__file__).with_name('ios-overlap-pilot.py'))
pilot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pilot)


class FullClass(unittest.TestCase):
    def test_driver_builds_every_discovered_class_case_in_two_disjoint_lanes(self):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            sources = root / 'Mobile/Tests'
            sources.mkdir(parents=True)
            (sources / 'ChatSessionTests.swift').write_text('''
final class ChatSessionTests: RecordedCase {
    func testOne() async throws {}
    func helper() {}
}
final class AnotherClass: XCTestCase {
    func testNotOurs() {}
}
''')
            (sources / 'Extension.swift').write_text('''
extension ChatSessionTests {
    func testTwo() async {}
    func testThree() {}
}
''')
            with patch.object(pilot.ios, 'ROOT', root), patch.object(pilot, 'sample'), \
                 patch.object(pilot.ios, 'build_xctest', return_value=1) as build:
                self.assertEqual(pilot.main(root / 'full', ['A' * 36, 'B' * 36], full_class=True), 1)
                self.assertEqual(pilot.main(root / 'probe', ['C' * 36, 'D' * 36]), 1)
                plan = pilot.plan(full_class=True)
            self.assertEqual(len(plan), 2)
            self.assertTrue(all(plan.values()))
            expected = {'testOne', 'testTwo', 'testThree'}
            combined = [case for cases in plan.values() for case in cases]
            self.assertCountEqual(combined, expected)
            self.assertEqual({value for value in build.call_args_list[0].args[0] if str(value).startswith('-only-testing:')},
                             {f'-only-testing:{pilot.PREFIX}{case}' for case in expected})
            self.assertEqual({value for value in build.call_args_list[1].args[0] if str(value).startswith('-only-testing:')},
                             {f'-only-testing:{pilot.PREFIX}{case}' for case in pilot.CASES})

    def test_native_receipt_rejects_missing_duplicate_and_unplanned_cases(self):
        def native(case, outcome='passed'):
            name = f'-[DispatchMobileTests.ChatSessionTests {case}]'
            return f"Test Case '{name}' started.\nTest Case '{name}' {outcome} (0.50 seconds).\n"

        with tempfile.TemporaryDirectory() as scratch:
            log = Path(scratch) / 'xctest.log'
            log.write_text(native('testTwo') + native('testOne', 'failed'))
            self.assertEqual(pilot.events(log, ('testOne', 'testTwo')),
                             {'testTwo': ('passed', 0.5), 'testOne': ('failed', 0.5)})
            for broken in (native('testOne'), native('testOne') * 2 + native('testTwo'),
                           native('testOne') + native('testTwo') + native('testExtra')):
                log.write_text(broken)
                with self.assertRaises(RuntimeError):
                    pilot.events(log, ('testOne', 'testTwo'))


if __name__ == '__main__':
    unittest.main()
