"""vmsync.py: what the VM's copy is missing since the last sync, from each path's recorded stat values."""
import os
from pathlib import Path
import tempfile
import time
import unittest

import vmsync


class Sync(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        for path, text in [('Dispatch/App.swift', 'app'), ('Dispatch/Views/Row.swift', 'row'), ('build.sh', 'sh'),
                           ('helper/src/main.rs', 'fn main'), ('helper/target/debug/out', 'x'),
                           ('Packages/Core/.build/out', 'x'), ('Packages/Core/Sources/A.swift', 'a'),
                           ('scripts/__pycache__/x.pyc', 'x'), ('scripts/run.py', 'py'), ('scripts/STEPS.md', 'x'),
                           ('test/LocalToolAudit/x', 'x'), ('test/rollout-1.jsonl', 'x'),
                           ('replays/.git/HEAD', 'x'), ('replays/T/test/link-1-0.rpl.zst', 'r')]:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)
        (self.root / 'Dispatch/Empty').mkdir()
        os.symlink('Views', self.root / 'Dispatch/Alias')
        self.sources = ['Dispatch', 'helper', 'Packages', 'scripts', 'test', 'build.sh', 'replays', 'missing']

    def tearDown(self):
        self.directory.cleanup()

    def scan(self):
        return vmsync.scan(self.root, self.sources)

    def test_it_lists_what_rsync_sends_and_leaves_out_its_excludes(self):
        self.assertEqual(sorted(self.scan()), [
            'Dispatch', 'Dispatch/Alias', 'Dispatch/App.swift', 'Dispatch/Empty', 'Dispatch/Views',
            'Dispatch/Views/Row.swift', 'Packages', 'Packages/Core', 'Packages/Core/Sources',
            'Packages/Core/Sources/A.swift', 'build.sh', 'helper', 'helper/src', 'helper/src/main.rs', 'replays',
            'replays/T', 'replays/T/test', 'replays/T/test/link-1-0.rpl.zst', 'scripts', 'scripts/run.py', 'test'])

    def test_nothing_written_sends_nothing(self):
        before = self.scan()
        self.assertEqual(vmsync.plan(before, self.scan()), ([], [], False))

    def test_an_edit_a_new_file_and_a_deletion(self):
        before = self.scan()
        (self.root / 'Dispatch/App.swift').write_text('app 2')
        (self.root / 'Dispatch/Views/New.swift').write_text('new')
        (self.root / 'helper/src/main.rs').unlink()
        (self.root / 'helper/src').rmdir()
        changed, deleted, retyped = vmsync.plan(before, self.scan())
        self.assertEqual(changed, ['Dispatch/App.swift', 'Dispatch/Views/New.swift'])
        self.assertEqual(deleted, ['helper/src/main.rs', 'helper/src'], 'deepest first')
        self.assertFalse(retyped)

    def test_a_same_size_edit_with_its_modification_time_put_back_still_goes(self):
        path = self.root / 'Dispatch/App.swift'
        info = path.stat()
        before = self.scan()
        time.sleep(0.01)
        path.write_text('ppa')
        os.utime(path, ns=(info.st_atime_ns, info.st_mtime_ns))
        self.assertEqual(path.stat().st_mtime_ns, info.st_mtime_ns)
        self.assertEqual(vmsync.plan(before, self.scan())[0], ['Dispatch/App.swift'], 'the change time moved')

    def test_a_directory_goes_only_when_new_and_a_type_change_is_flagged(self):
        before = self.scan()
        (self.root / 'Dispatch/Views/Other.swift').write_text('o')
        changed, _, _ = vmsync.plan(before, self.scan())
        self.assertEqual(changed, ['Dispatch/Views/Other.swift'], 'its directory is not resent')
        (self.root / 'build.sh').unlink()
        (self.root / 'build.sh').mkdir()
        self.assertTrue(vmsync.plan(before, self.scan())[2])

    def test_the_record_round_trips_and_a_broken_one_reads_as_none(self):
        path = self.root / 'record.json'
        vmsync.save(path, {'entries': self.scan(), 'token': 't'})
        self.assertEqual(vmsync.load(path)['entries'], self.scan())
        path.write_text('{')
        self.assertIsNone(vmsync.load(path))
        self.assertIsNone(vmsync.load(self.root / 'none.json'))

    def test_only_plain_relative_paths_are_deleted(self):
        self.assertTrue(vmsync.safe('Dispatch/App.swift'))
        for path in ['', '/etc', '../x', 'a/../b', 'a//b', './a']:
            self.assertFalse(vmsync.safe(path), path)


if __name__ == '__main__':
    unittest.main()
