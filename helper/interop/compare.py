#!/usr/bin/env python3
"""Differential runs: the same cells over stock mosh (`mosh`) and over Dispatch's protocol in either role or both
(`ssp-client`, `ssp-server`, `ssp` in helper/bed/cases.json), recorded by the bed (`run`), then judged (`compare`):
each record becomes a session in the corpus's format (generate.py) and this crate's `compare` binary, built beside
`ssp`, compares every cell with stock's (src/bin/compare.rs says how)."""

import argparse
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("generate", HERE / "generate.py")
generate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(generate)
TRANSPORTS = ["mosh", "ssp-client", "ssp-server", "ssp"]


def compare(out, ssp):
    """The records under `out` as sessions in `out`/sessions, judged; the exit status of the judgment."""
    sessions = out / "sessions"
    sessions.mkdir(exist_ok=True)
    for record in sorted((out / "records").iterdir()):
        (sessions / f"{record.name}.txt").write_text(generate.session(record, {"mosh": "(see helper/interop/fixtures)"}))
    failed = [row for row in map(json.loads, (out / "results.jsonl").read_text().splitlines()) if row["outcome"] != "ok"]
    for row in failed:
        print(f"step failed: {row['profile']} {row['target']} {row['transport']} {row['step']} ({row['outcome']})")
    return subprocess.run([ssp.with_name("compare"), sessions]).returncode or (1 if failed else 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run", help="record cells over every transport, then compare")
    run.add_argument("--out", type=Path, required=True)
    run.add_argument("--profile", action="append", required=True)
    run.add_argument("--target", action="append", required=True)
    run.add_argument("--jobs", type=int, default=1)
    run.add_argument("--codex", type=Path, help="the Codex CLI binary (the codex target)")
    again = commands.add_parser("compare", help="compare a run's records")
    again.add_argument("out", type=Path)
    for each in [run, again]:
        each.add_argument("--ssp", type=Path, required=True, help="helper/interop's ssp binary (compare is beside it)")
    args = parser.parse_args()
    if args.command == "run":
        subprocess.run([sys.executable, generate.bed.__file__, "run", "--record", "--out", args.out, "--runs", "1",
                        "--jobs", str(args.jobs), "--ssp", args.ssp, *(["--codex", args.codex] if args.codex else []),
                        *(w for t in TRANSPORTS for w in ["--transport", t]), *(w for p in args.profile for w in ["--profile", p]),
                        *(w for t in args.target for w in ["--target", t])])
    return compare(args.out.resolve(), args.ssp.resolve())


if __name__ == "__main__":
    sys.exit(main())
