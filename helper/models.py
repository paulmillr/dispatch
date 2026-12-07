#!/usr/bin/env python3
"""Which models are stale (verify.md, "Models"). Each TLA+ model and Lean proof under helper/ lists the source
files it was checked against, with their sha256: a line `\\* source: <path from helper/> sha256 <hex>` (Lean:
`-- source: ...`). A model is stale when one of them changed since: re-read that code, bring the model to it, run its
checks, then `models.py stamp <model>...` records the new hashes.

`models.py`: one line per model (ok, stale and which files, or lists no source); exit status 1 unless all are ok."""

import hashlib
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
SOURCE = re.compile(r"^(\\\*|--) source: (\S+) sha256 ([0-9a-f]{64})$", re.M)


def sources(model):
    """Each source line of `model`: (the line's match, the file it names)."""
    return [(m, HERE / m.group(2)) for m in SOURCE.finditer(model.read_text())]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else "gone"


def check():
    bad = 0
    for model in sorted(p for p in HERE.rglob("*.*") if p.suffix in (".tla", ".lean") and "target" not in p.parts):
        found = sources(model)
        changed = [f"{m.group(2)} {'gone' if digest(path) == 'gone' else 'changed'}" for m, path in found if digest(path) != m.group(3)]
        state = f"stale: {', '.join(changed)}" if changed else "ok" if found else "lists no source"
        bad += state != "ok"
        print(f"{model.relative_to(HERE)}: {state}")
    return 1 if bad else 0


def stamp(models):
    for model in map(Path, models):
        text = model.read_text()
        for m, path in sources(model):
            if not path.is_file():
                sys.exit(f"{model}: {m.group(2)} is gone")
            text = text.replace(m.group(0), f"{m.group(1)} source: {m.group(2)} sha256 {digest(path)}")
        model.write_text(text)


if __name__ == "__main__":
    sys.exit(stamp(sys.argv[2:]) if sys.argv[1:2] == ["stamp"] else check())
