#!/usr/bin/env python3
"""Writes reads.txt: the stats.sample, stats.processes and stats.disks results recorded in a few replays, as the
helper's capture tool prints them, in recording order, one per line ("<method> <value>"), each recording headed by
its path in the replay corpus and its SHA-256. A reply seen twice (a bridge reads and writes it) is kept once.

usage: generate.py HELPER REPLAYS
  HELPER   a dispatch-helper built with the capture feature (docs/replay.md, "The capture tool")
  REPLAYS  the replay corpus, or recordings/ here (a copy of the three it reads, same paths)
"""
import hashlib, re, subprocess, sys
from pathlib import Path

RECORDINGS = [
    # a remote Linux host (/proc rows: start, cpu from cpuNanos)
    "SSHProcessStatisticsIntegrationTests/testLinuxProcessRowsAndTerminalTraffic/3d8e8384b9e87dbcbe9e26ab9725b6937dc82f959730c0403814eb5b5fb3d48d.rpl.zst",
    # a remote macOS host (ps rows: cpu, no start)
    "SSHProcessStatisticsIntegrationTests/testMacOSStatisticsProfileProcessRowsAndTerminalTraffic/bae07ab6464c58fe84256fbbcc724c860e42154f187e852dbe0ac772696ed988.rpl.zst",
    # the local Mac
    "HostStatisticsStoreTests/testLocalFirstRatesAreUnknownAndMemoryIsExplicitlyCollected/35b7d003c9b25235e599ba4375c137ad4ad6a1226304f000a27282092c580b61.rpl.zst",
]
# "<record> <ms> <section> ... request <n> stats.<method> {...}" and "... -> response <n> {result: <value>}".
REQUEST = re.compile(r"^\d+ [\d.]+ (\S+) .*\brequest (\d+) (stats\.(?:sample|processes|disks)) ")
RESPONSE = re.compile(r"^\d+ [\d.]+ (\S+) .*-> response (\d+) \{result: (.*)\}$")

helper, replays = sys.argv[1], Path(sys.argv[2])
out = []
for name in RECORDINGS:
    path = replays / name
    out.append(f"# {name} {hashlib.sha256(path.read_bytes()).hexdigest()}")
    printed = subprocess.run([helper, "capture", "inspect", str(path), "--limit", "1000000"], check=True,
                             capture_output=True, text=True).stdout
    methods, seen = {}, set()
    for line in printed.splitlines():
        if m := REQUEST.match(line):
            methods[m[1], m[2]] = m[3]
        elif (m := RESPONSE.match(line)) and (m[1], m[2]) in methods:
            read = f"{methods[m[1], m[2]]} {m[3]}"
            if read not in seen:
                seen.add(read)
                out.append(read)
Path(__file__).with_name("reads.txt").write_text("\n".join(out) + "\n")
