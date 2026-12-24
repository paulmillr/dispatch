"""Which of the workspace's files a test VM is missing since this checkout last synchronized it (test/vm.py,
`synchronize_workspace`).

A full `rsync --checksum` reads every source file and the whole replay corpus on both sides (about 1.4 GB) on every
run, even when nothing changed. Instead the host keeps, per VM, each path's type, permissions, size, modification
time, change time and inode as last sent; a path whose values all match was not written since, so only the others go
to rsync. The change time catches what `--checksum` was there for: a same-size edit whose modification time was put
back (a tool can restore mtime, never ctime). A token written into the guest names the checkout that synchronized it
last; another checkout's token, a missing or day-old record, a path that changed type or a large change take the full
`--checksum` sync again.
"""
import fnmatch
import json
import os
from pathlib import Path
import stat

# test/vm.py's rsync excludes, as rsync applies them to paths relative to the workspace (`--relative`).
EXCLUDED_NAMES = ('__pycache__', '.DS_Store', 'STEPS.md')
EXCLUDED_PATTERNS = ('rollout-*.jsonl',)
EXCLUDED_DIRECTORY_NAMES = ('LocalToolAudit',)
EXCLUDED_PATHS = ('helper/target', 'replays/.git')
EXCLUDED_PATH_PATTERNS = ('Packages/*/.build',)
# The full sync again past this age, so anything the guest changed in its copy is put back at least daily.
FULL_AGE = 24 * 60 * 60
# More changes than this: one full sync is as quick and simpler than a long file list.
FULL_CHANGES = 3000


def excluded(relative, directory):
    name = relative.rsplit('/', 1)[-1]
    if name in EXCLUDED_NAMES or any(fnmatch.fnmatchcase(name, pattern) for pattern in EXCLUDED_PATTERNS):
        return True
    if directory and name in EXCLUDED_DIRECTORY_NAMES:
        return True
    if relative in EXCLUDED_PATHS:
        return True
    return directory and any(fnmatch.fnmatchcase(relative, pattern) and relative.count('/') == pattern.count('/')
                             for pattern in EXCLUDED_PATH_PATTERNS)


def entry(info):
    return [info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns, info.st_ino]


def scan(root, sources):
    """Every path rsync would send for `sources` (relative to `root`): files, symlinks (not followed) and directories,
    each with `entry`'s values."""
    root = Path(root)
    found = {}
    for source in sources:
        path = root / source
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        if excluded(source, stat.S_ISDIR(info.st_mode)):
            continue
        found[source] = entry(info)
        if not stat.S_ISDIR(info.st_mode):
            continue
        for directory, names, files in os.walk(path):
            base = os.path.relpath(directory, root)
            kept = []
            for name in names:
                relative = base + '/' + name
                info = os.lstat(os.path.join(directory, name))
                if stat.S_ISLNK(info.st_mode):
                    # os.walk does not follow it; rsync --archive sends the link itself.
                    if not excluded(relative, False):
                        found[relative] = entry(info)
                elif not excluded(relative, True):
                    found[relative] = entry(info)
                    kept.append(name)
            names[:] = kept
            for name in files:
                relative = base + '/' + name
                if not excluded(relative, False):
                    found[relative] = entry(os.lstat(os.path.join(directory, name)))
    return found


def plan(previous, current):
    """What changed from `previous` to `current`: (paths to send, paths to delete, whether a path changed type). A
    directory goes when it is new or its permissions changed: its entries' own changes are listed with them."""
    changed, type_changed = [], False
    for relative, values in current.items():
        before = previous.get(relative)
        if before is None:
            changed.append(relative)
        elif stat.S_IFMT(before[0]) != stat.S_IFMT(values[0]):
            type_changed = True
        elif stat.S_ISDIR(values[0]):
            if before[0] != values[0]:
                changed.append(relative)
        elif before != values:
            changed.append(relative)
    # Deepest first, so a directory is emptied before it goes.
    deleted = sorted((relative for relative in previous if relative not in current), key=lambda p: (-p.count('/'), p))
    return sorted(changed), deleted, type_changed


def load(path):
    try:
        data = json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) and isinstance(data.get('entries'), dict) else None


def save(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix('.tmp')
    temporary.write_text(json.dumps(data, separators=(',', ':')))
    temporary.replace(path)


def safe(relative):
    """A path the guest may delete under its workspace: relative, without '..' or empty parts."""
    parts = relative.split('/')
    return bool(relative) and not relative.startswith('/') and all(part not in ('', '.', '..') for part in parts)
