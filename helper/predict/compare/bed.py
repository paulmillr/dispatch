#!/usr/bin/env python3
"""Typing and mispredictions per bed cell, for stock mosh and for our client alike: each record of a bed run made with
`--record` (helper/bed) is written as a session in helper/interop's format (its generate.py `session`), then the
compare tool reads them all. Per cell it prints the client's own screens (stock mosh's prediction, or ours): ms from a
typed character until the screen held the text typed so far (median / p95 / max; the bed's typing rows) and screens
showing text no server state had (interop's `explain`; those typed ahead of the server counted apart); and this crate
replayed on the same keys and server states.
A cell with several participants (the `shared` target) gives a session per participant (name `...-pN`): its keys, its
screens, its link's datagrams and its own client.

Usage: python3 bed.py OUT SCRATCH COMPARE
  OUT      a bed run's --out directory (records/, results.jsonl)
  SCRATCH  a directory for the sessions (removed before and after)
  COMPARE  the compare tool (`cargo build --release` here)"""
import json, shutil, subprocess, sys
from pathlib import Path

sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
INTEROP = Path(__file__).resolve().parents[2] / "interop"
sys.path.insert(0, str(INTEROP))
sys.path.insert(0, str(INTEROP.parent / "bed"))
import generate  # noqa: E402
import net  # noqa: E402


def participants(record, scratch):
    """(name, record) per participant: the record itself, or for each participant a copy holding only its keys,
    screens and sizes, its link's captures as the first link's, and its client first among the processes."""
    lines = [json.loads(line) for line in (record / "timeline.jsonl").read_text().splitlines()]
    who = sorted({line["who"] for line in lines if "who" in line})
    if len(who) < 2:
        yield record.name, record, net.SERVER
        return
    processes = next(line["processes"] for line in lines if "processes" in line)
    for each in who:
        suffix = net.suffix(each)
        copy = scratch / "records" / f"{record.name}-p{each}"
        copy.mkdir(parents=True)
        for side in ["client", "server"]:
            (copy / f"{side}.pcap").symlink_to(record / f"{side}{suffix}.pcap")
        # The link's server: the address its client was told (its argv's last two words: address, port).
        clients = [item for item in processes if item["side"] == "client"]
        seen = {ns_src.split(":")[0] for _, _, _, ns_src, _, _, _ in datagrams_raw(copy)}
        mine = next(item for item in clients if item["argv"][-2] in seen)
        ordered = [mine] + [item for item in processes if item is not mine]
        kept = [line for line in lines if line.get("who", each) == each]
        kept = [{**line, "processes": ordered} if "processes" in line else line for line in kept]
        (copy / "timeline.jsonl").write_text("".join(json.dumps(line) + "\n" for line in kept))
        yield copy.name, copy, mine["argv"][-2]


def datagrams_raw(record):
    """Every UDP datagram's (ns, side, sender, src, dst, tos, payload) on the record's first link, whatever its server."""
    server, net.SERVER = net.SERVER, "0.0.0.0"
    try:
        yield from generate.datagrams(record)
    finally:
        net.SERVER = server


def main():
    out, scratch, compare = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    shutil.rmtree(scratch, ignore_errors=True)
    scratch.mkdir(parents=True)
    versions = {"mosh": subprocess.run(["mosh", "--version"], capture_output=True, text=True).stdout.splitlines()[0]}
    paths = []
    for record in sorted((out / "records").iterdir()):
        for name, each, server in participants(record, scratch):
            try:
                net.SERVER, saved = server, net.SERVER
                path = scratch / f"{name}.txt"
                path.write_text(generate.session(each, versions))
                paths.append(str(path))
            except (ValueError, StopIteration, KeyError) as error:
                print(f"{name}: not read ({error})")
            finally:
                net.SERVER = saved
    subprocess.run([compare, *paths], check=True)
    shutil.rmtree(scratch)


if __name__ == "__main__":
    main()
