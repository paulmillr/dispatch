#!/usr/bin/env python3
"""The helper takes no package from a registry: every package a lock file under helper/ names is one of the helper's
own (a path, so it has no `source`). The helper's builds check that before they start (scripts/build-ssh-helper.py,
scripts/build-mobile-ssh.py): a dependency added to a Cargo.toml fails the build with its name, instead of being
found in a developer's crate cache and shipped. Also `python3 scripts/helper_lock.py`."""
import os
from pathlib import Path
import sys

ROOT = Path(os.environ.get('SRCROOT', Path(__file__).resolve().parent.parent))


def foreign(root=ROOT):
    """(lock file, package, source) of every package that comes from outside the tree."""
    found = []
    for folder, folders, files in os.walk(root / 'helper'):
        # Build output holds no lock file of ours.
        folders[:] = sorted(name for name in folders if name != 'target')
        if 'Cargo.lock' not in files:
            continue
        lock, name = Path(folder) / 'Cargo.lock', None
        for line in lock.read_text().splitlines():
            if line.startswith('name = '):
                name = line.split('"')[1]
            elif line.startswith('source = '):
                found.append((str(lock.relative_to(root)), name, line.split('"')[1]))
    return found


def check(root=ROOT):
    found = foreign(root)
    if found:
        raise SystemExit('The helper takes no package from a registry (docs/security.md, Build inputs), but its lock files name:\n'
                         + ''.join(f'  {lock}: {name} ({source})\n' for lock, name, source in found)
                         + 'Write what is needed under helper/, or declare the system call it is (as helper/protocol/state '
                           'src/disk.rs declares fstatfs).')


if __name__ == '__main__':
    check()
    print('helper lock files: only the helper\'s own packages')
    sys.exit(0)
