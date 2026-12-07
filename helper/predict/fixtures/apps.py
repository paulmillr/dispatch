#!/usr/bin/env python3
"""Writes app-NAME.session (sessions.py's format) from the term crate's recordings of agents in ordinary use
(helper/term/fixtures/apps/NAME.stream: codex, claude, pi typing prompts, answering, running a tool). Those hold the
order of keys and output, not their times: here keys are 60 ms apart (the pace they were typed at), each read of output
1 ms after what it follows, the terminal's replies (cursor position, device attributes, modes, colors, kitty flags:
told apart from keys by their form) 0.1 ms after. So the program echoes at once; how late an agent really echoes is the
bed's to measure. Run from this directory."""
import hashlib, re
from pathlib import Path

HERE = Path(__file__).resolve().parent
APPS = HERE.parents[1] / "term" / "fixtures" / "apps"
# A terminal's answer, not a key: OSC or DCS, a CSI holding ? > or $, a cursor position or size report.
REPLY = re.compile(rb"\x1b[\]P]|\x1b\[[?>]|\x1b\[[0-9;]*\$|\x1b\[\d+;\d+R|\x1b\[\d+;\d+;\d+t")


def records(data):
    at = 0
    while at < len(data):
        end = data.index(b"\n", at)
        words = data[at:end].decode().split(" ")
        at = end + 1
        if words[0] in ("out", "in", "text"):
            count = int(words[1])
            yield words[0], words[1:], data[at:at + count]
            at += count + 1
        else:
            yield words[0], words[1:], b""


def main():
    for name in ["codex", "claude", "pi"]:
        source = APPS / f"{name}.stream"
        data = source.read_bytes()
        out, time = bytearray(f"command (helper/term/fixtures/apps/{name}.stream)\n".encode()), 0
        for kind, words, payload in records(data):
            if kind == "size":
                out += f"size {words[0]} {words[1]} {time}\n".encode()
                continue
            kind = "reply" if kind == "in" and REPLY.match(payload) else "key" if kind == "in" else kind
            time += {"key": 60_000, "out": 1_000, "reply": 100}[kind]
            out += f"{kind} {len(payload)} {time}\n".encode() + payload + b"\n"
        (HERE / f"app-{name}.session").write_bytes(bytes(out))
        print(f"app-{name}.session: {len(out)} bytes from {source.name} (SHA-256 {hashlib.sha256(data).hexdigest()})")


if __name__ == "__main__":
    main()
