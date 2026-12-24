#!/usr/bin/env python3
"""The interop corpus: stock mosh sessions recorded in the protocol bed. `capture` runs the bed (`bed.py run
--record`) over the corpus's cells; `fixtures` turns those records into fixtures/<profile>-<target>.txt and
fixtures/PROVENANCE.md, which describes the format."""

import argparse
import ipaddress
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "bed"))  # the bed's modules: bed (its CLI, the privacy check), net (captures)
import bed  # noqa: E402
import net  # noqa: E402
# Each behavior that breaks protocols once, over stock `mosh` (adaptive prediction, its default): (profile, target) and
# what the cell exercises.
CORPUS = {
    ("clean", "shell"): "start, typing and its echo, a 20000-line burst, idle spells",
    ("clean", "screen"): "updates over several datagrams; every SGR form, wide and combining characters; resizes; an "
                         "alternate screen",
    ("clean", "codex"): "a real TUI (Codex): colors, cursor moves, partial redraws",
    ("packet-loss", "shell"): "lost keystrokes and lost screen updates",
    ("packet-loss", "screen"): "lost pieces of updates over several datagrams",
    ("reorder", "screen"): "pieces of an update arriving out of order",
    ("roam", "shell"): "the client's address changes (the server sees a new NAT mapping)",
    ("blackout-45s", "shell"): "45 s with nothing getting through either way",
    ("nat-sleep", "shell"): "the client frozen for 150 s (a device asleep), then back",
    ("nat-idle", "shell"): "150 s with nobody typing",
}
TOOLS = {"mosh": ["mosh", "--version"], "tmux": ["tmux", "-V"], "bash": ["bash", "--version"], "less": ["less", "--version"]}
# tmux's bytes for the bed's key names (cursor keys follow the pane's cursor-key mode, DECCKM).
NAMED = {"Enter": b"\r", "Escape": b"\x1b", "Tab": b"\t", "BSpace": b"\x7f"}
ARROWS = {"Up": b"A", "Down": b"B", "Right": b"C", "Left": b"D"}


def capture(out, codex, jobs):
    """Every cell of the corpus once (run 0, seed 1), recorded into `out` with the tools' versions: one bed run per
    set of profiles sharing their targets (the bed runs every profile with every target given)."""
    out.mkdir(parents=True)
    versions = {name: subprocess.run(argv, capture_output=True, text=True).stdout.splitlines()[0]
                for name, argv in {**TOOLS, "codex": [codex, "--version"]}.items()}
    (out / "versions.json").write_text(json.dumps(versions, indent=1) + "\n")
    groups = {}
    for profile in dict.fromkeys(profile for profile, _ in CORPUS):
        groups.setdefault(tuple(target for name, target in CORPUS if name == profile), []).append(profile)
    for targets, profiles in groups.items():
        # A failed cell or a privacy finding shows in the bed's output above; `fixtures` refuses incomplete records.
        subprocess.run([sys.executable, bed.__file__, "run", "--record", "--out", out, "--transport", "mosh", "--runs", "1",
                        "--jobs", str(jobs), *(word for name in profiles for word in ["--profile", name]),
                        *(word for name in targets for word in ["--target", name]),
                        *(["--codex", codex] if "codex" in targets else [])])


def text(value):
    """A screen row or title on one line: backslash and control characters as \\xHH."""
    return re.sub(r"[\x00-\x1f\x7f\\]", lambda match: f"\\x{ord(match[0]):02x}", value)


def keyed(keys, keypad):
    """The bytes tmux sends for the bed's keys (`Tmux.send`)."""
    return b"".join(NAMED[key] if key in NAMED else (b"\x1bO" if keypad else b"\x1b[") + ARROWS[key] if key in ARROWS
                    else bytes([ord(key[2]) & 0x1F]) if re.fullmatch(r"C-[a-z]", key) else key.encode() for key in keys)


def ones(data):
    """The folded one's complement sum of 16-bit words (IP and UDP checksums)."""
    total = sum(struct.unpack(f">{len(data) // 2}H", data[:len(data) // 2 * 2])) + (data[-1] << 8 if len(data) % 2 else 0)
    return (total - 1) % 0xFFFF + 1 if total else 0


def datagrams(record):
    """(ns, side, sender, src, dst, tos, payload) of each UDP datagram on each side's cable, as that side saw it."""
    for side in ["client", "server"]:
        for ns, packet in net.packets(record / f"{side}.pcap"):
            if packet[0] >> 4 != 4 or packet[9] != 17:  # the cables also carry ssh (TCP) and IPv6's own traffic
                continue
            head = (packet[0] & 15) * 4
            udp = packet[head:]
            pseudo = packet[12:20] + struct.pack(">HH", 17, len(udp))
            # netem's corrupt fills in the checksums, then flips one bit: if it lands in a header (payloads are compared
            # below), the receiving kernel drops the packet. Offloaded packets carry the pseudo-header sum, never checked.
            if ones(packet[:head]) != 0xFFFF or struct.unpack(">H", udp[6:8])[0] not in {0, ones(pseudo)} and ones(pseudo + udp) != 0xFFFF:
                continue
            if struct.unpack(">H", packet[6:8])[0] & 0x3FFF:
                raise ValueError(f"{record}: an IP fragment (more fragments or an offset)")
            ports = struct.unpack(">HH", udp[:4])
            src, dst = (f"{ipaddress.ip_address(packet[at:at + 4])}:{port}" for at, port in zip([12, 16], ports))
            yield ns, side, "server" if src.startswith(net.SERVER + ":") else "client", src, dst, packet[1], packet[head + 8:]


def session(record, versions):
    """A record's fixture: header lines, then its timeline and datagrams as timed lines (PROVENANCE.md)."""
    timeline = [json.loads(line) for line in (record / "timeline.jsonl").read_text().splitlines()]
    notes = {key: line[key] for line in timeline for key in line if key in {"cell", "case", "processes", "capture"}}
    if notes["capture"]["dropped"]:
        raise ValueError(f"{record}: the capture dropped {notes['capture']['dropped']} packets")
    # The bed lists the transport's own processes (cases.json: stock mosh's, or ssp's in either role).
    client, server = (next(item for item in notes["processes"] if item["side"] == side) for side in ["client", "server"])
    start = next(line["t"] for line in timeline if "step" in line)  # the first step: it opens the client's terminal
    stamp = lambda ns: (ns - start) // 1000
    timed, rows, title, keypad = [], [], "", False
    for line in timeline:
        at = stamp(line["t"])
        if "size" in line:
            timed.append((at, f"size {line['size'][0]} {line['size'][1]}"))
        elif "keys" in line and line["keys"]:
            timed.append((at, f"keys {keyed(line['keys'], keypad).hex()}"))
        elif "step" in line:
            timed.append((at, f"step {line['step']}"))
        elif "event" in line:
            timed.append((at, " ".join(["event", line["event"]["kind"], *([str(line["event"]["for"])] if "for" in line["event"] else [])])))
        elif "end" in line:
            timed.append((at, f"end {line['end']}"))
        elif "screen" in line:
            screen = line["screen"]
            (width, height), (x, y) = screen["size"], screen["cursor"]
            timed.append((at, f"screen {width} {height} {x} {y} {int(screen['visible'])}"))
            before, rows, keypad = rows[:height] + [""] * (height - len(rows)), screen["rows"], screen["keypad"]
            timed += [(at, f"row {number} {text(row)}") for number, row in enumerate(rows) if row != before[number]]
            if screen["title"] != title:
                title = screen["title"]
                timed.append((at, f"title {text(title)}"))
    found = sorted(datagrams(record))
    sends = [item for item in found if item[1] == item[2]]
    ids = {item[6]: number for number, item in enumerate(sends)}
    if len(ids) != len(sends):
        raise ValueError(f"{record}: a payload sent twice")
    # A receipt nobody sent is one the link changed (a profile's `corrupt`): its receiver drops it (the capture cannot
    # tell by checksum: sent datagrams cross the cables with offloaded, unfinished UDP checksums).
    damaged = sum(item[6] not in ids for item in found)
    for ns, side, sender, src, dst, tos, payload in (item for item in found if item[6] in ids):
        timed.append((stamp(ns), " ".join([("send" if side == sender else "recv"), str(ids[payload]), side, src, dst,
                                           f"{tos:02x}", *([payload.hex()] if side == sender else [])])))
    if min(at for at, _ in timed) < 0:
        raise ValueError(f"{record}: something before the first step")
    key = next(item.split("=", 1)[1] for item in client["env"] if item.startswith("MOSH_KEY="))
    header = [f"# Stock mosh, recorded by Dispatch's protocol bed (helper/interop/generate.py). Format: PROVENANCE.md.",
              f"mosh {versions['mosh']}", f"cell {json.dumps(notes['cell'])}", f"profile {json.dumps(notes['case']['profile'])}",
              f"transport {json.dumps(notes['case']['transport']['command'])}", f"client {json.dumps(client['argv'])}",
              f"server {json.dumps(server['argv'])}", f"key {key}", *([f"damaged {damaged}"] if damaged else [])]
    return "\n".join([*header, *(f"{at} {line}" for at, line in sorted(timed, key=lambda item: item[0]))]) + "\n"


def fixtures(out, into):
    """The records of a capture into fixtures (and their provenance), every step of every cell having passed."""
    failed = [row for row in map(json.loads, (out / "results.jsonl").read_text().splitlines()) if row["outcome"] != "ok"]
    if failed:
        raise SystemExit("steps failed: " + ", ".join(f"{row['profile']}-{row['target']}:{row['step']}" for row in failed))
    versions = json.loads((out / "versions.json").read_text())
    cells = {(cell["profile"], cell["target"]): (record, cell) for record in sorted((out / "records").iterdir())
             if (cell := json.loads((record / "timeline.jsonl").read_text().splitlines()[0])["cell"])}
    if set(CORPUS) - set(cells):
        raise SystemExit(f"not captured: {sorted(set(CORPUS) - set(cells))}")
    into.mkdir(exist_ok=True)
    paths = {name: into / f"{name[0]}-{name[1]}.txt" for name in CORPUS}
    stale = set(into.glob("*.txt")) - set(paths.values())
    if stale:
        raise SystemExit(f"not in the corpus (remove them): {sorted(path.name for path in stale)}")
    for name, path in paths.items():
        path.write_text(session(cells[name][0], versions))
    (into / "PROVENANCE.md").write_text(provenance(versions, {name: (paths[name], cells[name][1]) for name in CORPUS}))
    findings = bed.check(into, bed.identity())
    for path, line, kind in findings:
        print(f"privacy: {path}:{line} holds this machine's {kind}")
    return 1 if findings else 0


def facts(path):
    """What a fixture's datagrams show, per sender: sent, lost (never received), late (received after one sent
    later); and the client's endpoints as the server saw them."""
    sent, got = {}, {}
    for words in (line.split(" ") for line in path.read_text().splitlines() if line[:1].isdigit()):
        if words[1] == "send":
            sent[int(words[2])] = words[3]
        elif words[1] == "recv":
            got.setdefault(int(words[2]), (int(words[0]), words[3], words[4]))
    shown = {}
    for sender in ["client", "server"]:
        ids, newest, late = [number for number in sent if sent[number] == sender], -1, 0
        for number in sorted((number for number in ids if number in got), key=lambda number: got[number][0]):
            late, newest = late + (number < newest), max(newest, number)
        shown[sender] = f"{len(ids)} / {sum(number not in got for number in ids)} / {late}"
    endpoints = sorted({source for _, side, source in got.values() if side == "server"})
    return shown, endpoints


def provenance(versions, written):
    rows = []
    for (profile, target), (path, cell) in written.items():
        shown, endpoints = facts(path)
        rows.append(f"| `{path.name}` | {CORPUS[profile, target]} | {cell['seed']} | {shown['client']} | {shown['server']} | "
                    f"{', '.join(endpoints)} | {path.stat().st_size} |")
    tools = "\n".join(f"- {name}: `{value}`" for name, value in versions.items())
    return PROVENANCE.format(tools=tools, sizes="\n".join(rows))


PROVENANCE = """# Stock mosh sessions

Recorded in Dispatch's protocol bed (`helper/bed`, its `--record` option) by `helper/interop/generate.py`:
`generate.py capture --out DIR --codex CODEX` runs each cell once (run 0: netem seed 1), then
`generate.py fixtures DIR` writes these files. A re-capture is a new recording (keys and timing differ), not a
byte-equal copy. Nothing here comes from mosh's source: it is mosh as a user runs it, observed on the wire and on the
client's screen.

Tools, as installed where the corpus was captured:

{tools}

Each file is `PROFILE-TARGET.txt` (both in `helper/bed/cases.json`). Datagrams per sender: sent / lost (never
received) / late (received after one sent later). A datagram sent as the bed went down shows as lost.

| file | exercises | seed | client sent / lost / late | server sent / lost / late | client as the server saw it | bytes |
| ---- | --------- | ---- | ------------------------- | ------------------------- | --------------------------- | ----- |
{sizes}

## Format

One session per file, UTF-8 lines. Header lines first (`NAME VALUE`): `mosh` (version), `cell` and `profile` (the
bed's cell and its profile, JSON), `transport` (the client's command), `client` and `server` (the argv of
mosh-client and mosh-server, JSON), `key` (the session key, `MOSH_KEY`), `damaged` (only when the link changed
datagrams on the way: how many; they are left out, as their receivers drop them). Then timed lines, `MICROSECONDS KIND ...`,
in time order, counted from the start of the first step (its keys open the client's terminal). Bytes are hex.

- `send ID SIDE SRC DST TOS BYTES`: SIDE (`client`, `server`) sent UDP datagram ID (numbered in send order) from
  SRC to DST (`address:port` as SIDE saw them: the server sees the client behind a NAT), IP TOS byte, the payload.
- `recv ID SIDE SRC DST TOS`: SIDE received datagram ID. A datagram without one was lost; two are a duplicate.
- `keys BYTES`: what the bed typed into the client's terminal, not always what the client sent: keys typed before the
  client made its terminal raw went through the terminal's line discipline first (in `clean-codex.txt` the first
  line's CR reached the client as LF).
- `size COLUMNS ROWS`: when the bed resized the client's terminal (the first line: its size when it opened). The
  client learns of it and sends it at its own pace (in `clean-screen.txt`, about 230 ms later).
- `screen COLUMNS ROWS X Y VISIBLE`: the client's terminal showed a new screen (cursor at X, Y; VISIBLE 1 or 0),
  then a `row N TEXT` for each row that differs from the previous screen's (rows start empty; a resize keeps the
  first ROWS rows); TEXT is the row as tmux renders it with SGR attributes (`capture-pane -e`), backslash and
  control characters written as `\\xHH`. tmux carries the SGR pen from one row into the next (read a screen's rows
  as one stream) and leaves out trailing spaces, styled or not. `title TEXT`: the terminal's title changed.
- `step NAME`: the bed's step began (`helper/bed/cases.json`); `event KIND [SECONDS]` and `end KIND`: the
  profile's or step's event (blackout, roam, idle, sleep, `pause SIDE`: that side's processes
  stopped) began and ended; KIND may have several words.

Times: datagrams by the kernel as they passed the router's end of each side's cable (the cables add no delay): when
they were on the wire, not when a process read them from its socket; keys, sizes and steps when the bed acted;
screens when the client's terminal answered for them (after its output).
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("capture", help="record the corpus's cells with the bed")
    run.add_argument("--out", type=Path, required=True)
    run.add_argument("--codex", type=Path, required=True, help="the Codex CLI binary (the codex target)")
    run.add_argument("--jobs", type=int, default=1)
    write = commands.add_parser("fixtures", help="turn a capture into fixtures")
    write.add_argument("out", type=Path)
    args = parser.parse_args()
    if args.command == "capture":
        return capture(args.out.resolve(), args.codex.resolve(), args.jobs)
    return fixtures(args.out, HERE / "fixtures")


if __name__ == "__main__":
    sys.exit(main())
