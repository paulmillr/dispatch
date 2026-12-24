#!/usr/bin/env python3
"""Collection contracts exercised with an existing, unmodified native capture."""
import fcntl
import importlib.util
import json
import os
import platform
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('capture', Path(__file__).with_name('capture.py'))
capture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(capture)


class Collection(unittest.TestCase):
    def setUp(self):
        root=Path(__file__).resolve().parent.parent
        temporary=Path(os.environ.get('TMPDIR',root/'build/capture-tests'))
        temporary.mkdir(parents=True,exist_ok=True)
        self.directory = tempfile.TemporaryDirectory(dir=temporary)
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        source = os.environ.get('DISPATCH_CAPTURE_TEST_SOURCE')
        if source:
            self.fixture = Path(source)
        else:
            # Collection reads a capture as bytes only; what matters is its shape: zstd frames (RFC 8878), the first a
            # running helper's startup checkpoint, the next what it appends. Each frame here holds one raw block.
            def frame(content):
                return (b'\x28\xb5\x2f\xfd' + bytes([0x20, len(content)])
                        + ((len(content) << 3) | 1).to_bytes(3, 'little') + content)
            self.fixture = self.root / 'capture.rpl.zst'
            self.fixture.write_bytes(frame(b'startup checkpoint ' * 8) + frame(b'appended after startup ' * 6))
        self.remote = self.root / 'remote'
        self.remote.mkdir()
        self.source = self.remote / 'helper-17-1.rpl.zst'
        shutil.copyfile(self.fixture, self.source)
        self.target = self.root / 'download'

    def snapshot(self):
        """The fixture as a running helper's snapshot: its first zstd frame (the startup checkpoint). The frame's end, from
        its header (RFC 8878): the descriptor byte's sizes of what follows, then blocks up to the last, then a checksum."""
        original = self.fixture.read_bytes()
        flags = original[4]
        single = flags & 0x20
        at = 5 + (not single) + (0, 1, 2, 4)[flags & 3] + (bool(single), 2, 4, 8)[flags >> 6]
        last = False
        while not last:
            block = int.from_bytes(original[at:at + 3], 'little')
            last, kind, size = block & 1, block >> 1 & 3, block >> 3
            at += 3 + (1 if kind == 1 else size)
        return original[:at + 4 * bool(flags & 4)]

    def test_verified_download_acknowledges_but_retains_source(self):
        original = self.source.read_bytes()
        capture.collect(['/bin/sh', '-c'], str(self.remote), self.target)
        self.assertEqual((self.target / capture.digest(self.fixture) / self.source.name).read_bytes(), original)
        self.assertEqual(self.source.read_bytes(),original)
        self.assertEqual(json.loads((self.remote/'.acknowledged.json').read_text()),
                         {self.source.name:capture.digest(self.fixture)})

    def test_conflicting_download_never_acknowledges_source(self):
        self.target.mkdir()
        destination = self.target/capture.digest(self.fixture)/self.source.name
        destination.parent.mkdir()
        destination.write_bytes(b'conflicting destination')
        with self.assertRaises((OSError, ValueError)):
            capture.collect(['/bin/sh', '-c'], str(self.remote), self.target)
        self.assertEqual(self.source.read_bytes(), self.fixture.read_bytes())
        self.assertEqual(destination.read_bytes(), b'conflicting destination')

    def test_failed_transfer_never_deletes_source(self):
        with self.assertRaises(Exception):
            capture.collect(['/bin/false'], str(self.remote), self.target)
        self.assertEqual(self.source.read_bytes(), self.fixture.read_bytes())

    def test_changed_source_survives_acknowledgement(self):
        run = subprocess.run
        def invoke(command, **options):
            result = run(command, **options)
            if command[-1].endswith(' export'):
                with self.source.open('ab') as stream: stream.write(b'\n')
            return result
        with patch.object(capture.subprocess, 'run', invoke), self.assertRaises(ValueError):
            capture.collect(['/bin/sh','-c'],str(self.remote),self.target)
        self.assertEqual(self.source.read_bytes(),self.fixture.read_bytes()+b'\n')
        self.assertEqual((self.target/capture.digest(self.fixture)/self.source.name).read_bytes(),self.fixture.read_bytes())

    def test_corrupt_download_is_not_acknowledged(self):
        copy = shutil.copyfileobj
        def corrupt(source, output):
            copy(source,output)
            output.write(b'corrupted transport')
        with patch.object(capture.shutil,'copyfileobj',corrupt), self.assertRaises(ValueError):
            capture.collect(['/bin/sh','-c'],str(self.remote),self.target)
        self.assertEqual(self.source.read_bytes(),self.fixture.read_bytes())

    def test_growing_lifetime_keeps_each_distinct_snapshot(self):
        original=self.fixture.read_bytes()
        prefix=self.snapshot()
        self.source.write_bytes(prefix)
        first=capture.collect(['/bin/sh','-c'],str(self.remote),self.target)
        self.source.write_bytes(original)
        second=capture.collect(['/bin/sh','-c'],str(self.remote),self.target)
        self.assertEqual([(self.target/p).read_bytes() for p in first+second],[prefix,original])
        self.assertEqual(capture.collect(['/bin/sh','-c'],str(self.remote),self.target),[])
        self.assertEqual(self.source.read_bytes(),original)

    def test_running_helper_is_collected_once_it_ends(self):
        # A helper still writing (its test just closed its connection) holds its capture locked.
        self.source.write_bytes(self.snapshot())
        with self.source.open('rb+') as writer:
            fcntl.flock(writer,fcntl.LOCK_EX)
            def end():
                writer.seek(0);writer.write(self.fixture.read_bytes());writer.flush()
                fcntl.flock(writer,fcntl.LOCK_UN)
            ending=threading.Timer(0.3,end);ending.start()
            collected=capture.collect(['/bin/sh','-c'],str(self.remote),self.target)
            ending.join()
        self.assertEqual([(self.target/p).read_bytes() for p in collected],[self.fixture.read_bytes()])

    def holder(self, name, ends):
        """A process named `name` writing the capture (locked); `ends`: on SIGTERM it finishes the capture and exits."""
        script = ("import fcntl,signal,sys,time\n"
                  "path,whole,ends=sys.argv[1],sys.argv[2],sys.argv[3]=='1'\n"
                  "writer=open(path,'rb+');fcntl.flock(writer,fcntl.LOCK_EX)\n"
                  "def end(*_):\n"
                  "    writer.seek(0);writer.write(open(whole,'rb').read());writer.flush();sys.exit(0)\n"
                  "signal.signal(signal.SIGTERM,end if ends else signal.SIG_IGN)\n"
                  "print('ready',flush=True)\n"
                  "time.sleep(60)\n")
        self.source.write_bytes(self.snapshot())
        process = subprocess.Popen([sys.executable, '-c', script, str(self.source), str(self.fixture), '1' if ends else '0', name],
                                   stdout=subprocess.PIPE, text=True)
        self.addCleanup(lambda: (process.kill(), process.wait(), process.stdout.close()))
        self.assertEqual(process.stdout.readline().strip(), 'ready')
        return process

    def test_a_helper_still_writing_is_ended_and_its_whole_capture_collected(self):
        # A host's helper may outlive its test by design (a UDP server that heard its client waits for a reconnect).
        process = self.holder('dispatch-helper', True)
        collected = capture.collect(['/bin/sh','-c'], str(self.remote), self.target)
        self.assertEqual([(self.target/p).read_bytes() for p in collected], [self.fixture.read_bytes()])
        self.assertEqual(process.wait(timeout=5), 0)
        self.assertNotIn('cut', json.loads((self.target/'collection.json').read_text()))

    def test_a_capture_still_written_after_the_wait_is_copied_cut_and_its_writer_named(self):
        # Not a helper (never signalled), and it does not end: its snapshot is copied, saying who held it.
        process = self.holder('another-writer', False)
        collected = capture.collect(['/bin/sh','-c'], str(self.remote), self.target)
        self.assertEqual([(self.target/p).read_bytes() for p in collected], [self.snapshot()])
        cut = json.loads((self.target/'collection.json').read_text())['cut']
        self.assertEqual(len(cut), 1)
        self.assertIn(f'{self.source.name} is still being written by {process.pid} (', cut[0])
        self.assertIn('another-writer', cut[0])
        self.assertIsNone(process.poll())

    def test_empty_selection_file_cannot_expand_to_full_suite(self):
        source = self.root/'tests.json'
        source.write_text('[]')
        result = subprocess.run([sys.executable,str(Path(__file__).with_name('xcode.py')),
                                 '--tests-from',str(source),'--list'],capture_output=True,text=True)
        self.assertNotEqual(result.returncode,0)
        self.assertIn('non-empty JSON array',result.stderr)

if __name__ == '__main__': unittest.main()
