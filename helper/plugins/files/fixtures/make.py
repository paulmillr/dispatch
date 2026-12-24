"""Writes the fixtures from Dispatch's own history: `python3 -I fixtures/make.py <dispatch checkout>`, run in this crate.

Each `<name>/<commit>.tsv` is one directory as it was at that commit, one line per entry below it:
kind (f, d, l), size (0 for a directory), modified (nanoseconds: the committer time of the newest commit at or before
that commit touching the entry), blob (git's id; - for a directory), path from the directory. `tree` has every
entry below it and each file's bytes in `tree/blobs/<blob>`; `listing` has only the directory's own entries.
"""

import pathlib
import subprocess
import sys

SETS = [
    # A tree with a subdirectory added, files removed, re-added and edited.
    ("tree", "helper/core/src/system/capture", ["ebe7d2c", "3e05edc", "8d60e34"], True),
    # A larger listing: 12 files edited in place (2359c74..b329cbc).
    ("listing", "DispatchTests", ["2359c74", "b329cbc"], False),
]


def git(repo, *args):
    return subprocess.run(["git", "-C", repo, *args], check=True, capture_output=True).stdout


def main(repo):
    here = pathlib.Path(__file__).parent
    for name, root, commits, deep in SETS:
        out = here / name
        (out / "blobs" if deep else out).mkdir(parents=True, exist_ok=True)
        for commit in commits:
            listed = git(repo, "ls-tree", "-z", "-l", *(["-r", "-t"] if deep else []), commit, root + "/")
            lines = []
            for item in filter(None, listed.split(b"\0")):
                meta, path = item.split(b"\t", 1)
                mode, kind, blob, size = meta.split()
                path = path.decode()
                # -t also lists the trees above the root.
                if not path.startswith(root + "/"):
                    continue
                modified = int(git(repo, "log", "-1", "--format=%ct", commit, "--", path)) * 10**9
                letter = {b"tree": "d", b"blob": "l" if mode == b"120000" else "f"}[kind]
                if letter == "d":
                    blob, size = b"-", b"0"
                elif deep:
                    (out / "blobs" / blob.decode()).write_bytes(git(repo, "cat-file", "blob", blob.decode()))
                lines.append(f"{letter}\t{size.decode()}\t{modified}\t{blob.decode()}\t{path[len(root) + 1:]}\n")
            (out / f"{commit}.tsv").write_text("".join(lines))


main(sys.argv[1])
