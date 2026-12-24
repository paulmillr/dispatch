"""Writes <test>.runs: every git run (files.git) a helper capture recorded, in the order its helper answered.

Usage: python3 fixtures/generate.py HELPER REPLAYS
  HELPER: a dispatch-helper built with the `capture` feature (docs/replay.md, "The capture tool").
  REPLAYS: the replay corpus. Reads the captures in RECORDINGS; writes <test>.runs and provenance.tsv here.

A .runs file is its runs back to back, each `run <status> <truncated> <arguments> <length>\\n`, then each argument
and a newline, then the output and a newline (history.py writes the same).
"""

import hashlib
import pathlib
import re
import subprocess
import sys

RECORDINGS = [
    "GitEndToEndTests/testQueriesReadARealRepository/4ff782bbc0cf375b453f32987eff1d8930ac250f39216251c5e3c0c24cc68392.rpl.zst",
    "GitEndToEndTests/testTheLoaderShowsTheRepositoryItsMarksAndLog/2bf76e151d64a70ce42c20baa53d12e96f4728e6d2aa4e66a6082381dbbc2173.rpl.zst",
    "GitEndToEndTests/testTheThreeTabsShowARealRepository/6dc9ebcc22150044e8c7208d5a57b0efd1619effb2086eb95617938fcda21d85.rpl.zst",
]
REQUEST = re.compile(r'startup read .*-> request (\d+) files\.git \{args: \[(.*?)\], limit')
RESPONSE = re.compile(r'startup write .*-> response (\d+) \{result: \{status: (-?\d+), output: "((?:[^"\\]|\\.)*)", truncated: (true|false)\}\}$')
ARG = re.compile(r'"((?:[^"\\]|\\.)*)"')
ESCAPE = re.compile(r'\\(u\{([0-9a-f]+)\}|.)')
ESCAPES = {"0": "\0", "t": "\t", "n": "\n", "r": "\r", '"': '"', "\\": "\\", "'": "'"}


def text(escaped):
    """The inspect tool's quoted text as the text it was; an escape it never prints stops the run."""
    def one(m):
        return chr(int(m.group(2), 16)) if m.group(2) else ESCAPES[m.group(1)]
    return ESCAPE.sub(one, escaped)


def results(lines):
    asked = {}
    for line in lines:
        if m := REQUEST.search(line):
            asked[m.group(1)] = [text(arg) for arg in ARG.findall(m.group(2))]
        elif (m := RESPONSE.search(line)) and m.group(1) in asked:
            yield asked.pop(m.group(1)), int(m.group(2)), m.group(4) == "true", text(m.group(3)).encode()


def main(helper, replays):
    here = pathlib.Path(__file__).parent
    provenance = ["recording\tsha256"]
    for recording in RECORDINGS:
        path = pathlib.Path(replays) / recording
        inspected = subprocess.run([helper, "capture", "inspect", str(path), "--limit", "100000000"],
                                   check=True, capture_output=True).stdout.decode()
        out = bytearray()
        for args, status, truncated, output in results(inspected.splitlines()):
            assert not any("\n" in arg for arg in args)
            out += f"run {status} {int(truncated)} {len(args)} {len(output)}\n".encode()
            out += "".join(arg + "\n" for arg in args).encode() + output + b"\n"
        (here / (recording.split("/")[1] + ".runs")).write_bytes(bytes(out))
        provenance.append(f"{recording}\t{hashlib.sha256(path.read_bytes()).hexdigest()}")
    (here / "provenance.tsv").write_text("\n".join(provenance) + "\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
