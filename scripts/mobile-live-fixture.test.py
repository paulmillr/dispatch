#!/usr/bin/env python3
"""Exercise the mobile simulator fixture's real file request protocol on macOS."""
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import threading
import time

fixture_file = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(fixture_file.parent))
spec = importlib.util.spec_from_file_location('fixture', fixture_file)
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)

with tempfile.TemporaryDirectory(dir=Path.cwd()) as temp:
    root = Path(temp)
    live = root / 'live.json'
    live.write_text('{}')
    inbox = root / 'requests'
    inbox.mkdir()
    commands = []

    def record(actual_root, text):
        assert actual_root == root
        commands.append(text)
        if text == 'failure':
            raise ValueError('fixture returned its error')

    fixture.COMMANDS['round-trip'] = record
    thread = threading.Thread(target=fixture.serve, args=(root,))
    thread.start()
    try:
        start = time.monotonic()
        for i in range(12):
            name = f'{i:02}-round-trip'
            request = inbox / name
            hidden = inbox / ('.' + name)
            hidden.write_text('failure' if i == 6 else str(i))
            hidden.rename(request)
            response = inbox / (name + '.done')
            while not response.exists():
                assert time.monotonic() - start < 3, 'a command was lost'
                time.sleep(.001)
            message = response.read_text()
            assert ('fixture returned its error' in message) if i == 6 else not message, message
        wall = time.monotonic() - start
        assert commands == ['failure' if i == 6 else str(i) for i in range(12)], commands
        print(f'12 serial round trips, including an error: {wall:.3f}s')
        assert wall < .6, f'fixture parked on periodic scans: {wall:.3f}s'
    finally:
        live.unlink()
        thread.join(timeout=3)
        assert not thread.is_alive(), 'fixture server did not stop'
