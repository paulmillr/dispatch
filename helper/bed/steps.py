"""Measuring: a cell's steps (keys sent, what a screen shows and when), its events, its meters, and the summary
table."""

import hashlib
import json
import math
import os
from pathlib import Path
import re
import signal
import statistics
import subprocess
import threading
import time

from net import Bed, CLIENT, GATEWAY, ROAM, ROOT, START, links, moved, poll, suffix
from pane import Tmux

# What a measurement depends on: the bed's measuring code and the cell's own definitions. Rows that agree on it measured
# the same thing, so a transport's numbers from an earlier run can stand beside a new transport's (baselines are not
# measured again while the bed is the same).
CODE = hashlib.sha256(b"".join((Path(__file__).parent / name).read_bytes() for name in ["steps.py", "pane.py", "net.py", "jobs.py", "fixtures/dns.py"])).hexdigest()[:12]
METERS = ["up_bytes", "down_bytes", "up_packets", "down_packets", "up_lost", "down_lost", "client_cpu_ms", "server_cpu_ms"]


def walk(read, send, pairs, timeout, clock=time.monotonic, sleep=time.sleep, every=0.005):
    """Per (keys, text, gone) in turn, as a person watching the screen: send the keys, ms until `read()` holds the
    text once more than before (steps repeat after events, earlier copies stay) or, `gone`, once fewer; None for
    the rest after a timeout."""
    latencies = []
    for keys, text, gone in pairs:
        seen, start = read().count(text), clock()
        send(keys)
        sent = clock() - start
        found = poll(lambda: read().count(text) < seen if gone else read().count(text) > seen, timeout, clock, sleep, every)
        latencies.append(None if found is None else round((sent + found) * 1000, 1))
        if found is None:
            break
    return latencies + [None] * (len(pairs) - len(latencies))


def typing(read, send, text, pace, timeout, clock=time.monotonic, sleep=time.sleep, every=0.005):
    """Per key of `text`, sent one every `pace` seconds without waiting for echoes (as a person types): ms from its
    send until `read()` holds the typed prefix once more than then, or None after `timeout`."""
    start, waiting, latencies, index = clock(), [], [None] * len(text), 0
    while True:
        now, screen = clock(), read()
        for item in [item for item in waiting if screen.count(item[1]) > item[2]]:
            latencies[item[0]] = round((now - item[3]) * 1000, 1)
            waiting.remove(item)
        if index < len(text) and now - start >= index * pace:
            waiting.append((index, text[:index + 1], screen.count(text[:index + 1]), now))
            send(text[index])
            index += 1
        if index == len(text) and not waiting or now - start >= timeout:
            return latencies
        sleep(every)


def summary(rows):
    """Per profile, target, step and transport: runs ok, then over every latency of every run (a typed key is one)
    their count, median, p95 and max, then medians of the meters and the share of packets the link lost each way
    over all runs (what the network did to that transport: same profile, same loss, or the comparison is off); then
    per profile the transports that passed every step of every run and the others."""
    groups, held = {}, {}
    for row in rows:
        groups.setdefault((row["profile"], row["target"], row["step"], row["transport"]), []).append(row)
        passed = held.setdefault(row["profile"], {})
        passed[row["transport"]] = passed.get(row["transport"], True) and row["outcome"] == "ok"
    number = lambda value: f"{value:.0f}"
    # The client's cable counts what it sends before the router's losses and what it gets after them.
    sent = {"up": lambda row: row["up_packets"], "down": lambda row: row["down_packets"] + row["down_lost"]}
    table = [["profile", "target", "step", "transport", "ok", "samples", "median_ms", "p95_ms", "max_ms", "up_bytes",
              "down_bytes", "lost_up_down", "client_cpu_ms", "server_cpu_ms", "lines"]]
    for key, group in groups.items():
        values = sorted(value for row in group for value in row["latencies"] if value is not None)
        ok = sum(row["outcome"] == "ok" for row in group)
        table.append([*key, f"{ok}/{len(group)}", str(len(values)), *([number(statistics.median(values)),
                      number(values[math.ceil(0.95 * len(values)) - 1]), number(values[-1])] if values else ["-"] * 3),
                      *(number(statistics.median(row[meter] for row in group)) for meter in ["up_bytes", "down_bytes"]),
                      "/".join(f"{sum(row[f'{way}_lost'] for row in group) / max(1, sum(map(count, group))):.0%}"
                               for way, count in sent.items()),
                      *(number(statistics.median(row[meter] for row in group)) for meter in ["client_cpu_ms", "server_cpu_ms"]),
                      number(statistics.median(lines)) if (lines := [row["lines"] for row in group
                                                                     if row.get("lines") is not None]) else "-"])
    widths = [max(len(row[column]) for row in table) for column in range(len(table[0]))]
    lines = ["  ".join(cell.ljust(width) for cell, width in zip(row, widths)).rstrip() for row in table]
    verdicts = [f"{profile}: " + "; ".join(f"{word} {', '.join(name for name, good in passed.items() if good == want)}"
                                           for word, want in [("ok", True), ("fail", False)] if want in passed.values())
                for profile, passed in held.items()]
    return "\n".join([*lines, "", *verdicts])


def processes(bed, transport, link=None):
    """(side, /proc entry) of the transport's processes in our pid namespace (the server side's is a child of
    it), the side told by the network namespace: a client's (that link's, or any) or the server's."""
    clients = {os.readlink(f"/proc/{pid}/ns/net"): number for number in range(bed.links)
               for pid in [os.getpid() if number == 0 else bed.ns[f"client{number}"]]}
    for entry in Path("/proc").iterdir():
        try:
            number = clients.get(os.readlink(entry / "ns/net"))
            side = "server" if number is None else "client"
            if (entry / "comm").read_text().strip() in transport[side] and (link is None or number in (None, link)):
                yield side, entry
        except OSError:
            continue


def sample(bed, transport, link=0):
    """A link's cable counters (up = what its client sends), what its router's shaping dropped each way, and the
    transport's CPU time and peak memory on its client and on the server."""
    stats = json.loads(bed.root(f"client{suffix(link)}", ["ip", "-j", "-s", "link", "show", "vc"], capture_output=True).stdout)[0]["stats64"]
    drops = {entry["dev"]: entry["drops"] for entry in json.loads(bed.root(
        f"router{suffix(link)}", ["tc", "-s", "-j", "qdisc", "show"], capture_output=True).stdout)}
    meters = {"up_bytes": stats["tx"]["bytes"], "down_bytes": stats["rx"]["bytes"],
              "up_packets": stats["tx"]["packets"], "down_packets": stats["rx"]["packets"],
              "up_lost": drops["rs"], "down_lost": drops["rc"],
              "client_cpu_ms": 0, "server_cpu_ms": 0, "client_rss_kb": 0, "server_rss_kb": 0}
    for side, entry in processes(bed, transport, link):
        try:
            # schedstat: nanoseconds on a CPU per thread (stat's utime/stime count 10 ms ticks)
            meters[f"{side}_cpu_ms"] += sum(int((task / "schedstat").read_text().split()[0])
                                            for task in (entry / "task").iterdir()) / 1e6
            meters[f"{side}_rss_kb"] += next((int(line.split()[1]) for line in (entry / "status").read_text().splitlines()
                                              if line.startswith("VmHWM:")), 0)
        except (OSError, ValueError):
            continue
    return meters


def sequence(profile, target):
    """The target's start (each participant's) and steps, then per event the event and the steps again (named
    STEP@KIND). `{n}` in a step's text is its pass: a repeated step waits for new text, as a scrolled-off copy cannot
    tell."""
    def steps(n, suffix, longer):
        fill = lambda value: [fill(item) for item in value] if isinstance(value, list) else \
            value.replace("{n}", str(n)) if isinstance(value, str) else value
        return [{**{key: fill(value) for key, value in step.items()}, "name": step["name"] + suffix,
                 "timeout": step["timeout"] + longer} for step in target["steps"]]
    for who in range(len(target.get("participants", [0]))):  # each participant logs in, in turn
        yield {"name": f"start{suffix(who)}", "who": who, "keys": target["start"], "expect": target["ready"], "timeout": START}
    yield from steps(0, "", 0)
    for n, event in enumerate(profile.get("events", []), 1):
        yield event
        # They start with the event (work goes on through it): their wait includes the event's own time.
        yield from steps(n, f"@{event['kind']}", event.get("for", 0))


def happen(bed, profile, transport, event, seed):
    """The event, on its link (the first unless it names one)."""
    time.sleep(event["at"])
    bed.note(event=event)
    link = event.get("link", 0)
    if event["kind"] in ("blackout", "server-roam"):
        bed.shape(profile, seed, {"loss": ["100%"]}, link)
        if event['kind'] == 'server-roam':
            bed.address(link, moved(link))
        # The link returns while steps run.
        bed.timer = threading.Timer(event["for"], lambda: (bed.shape(profile, seed, only=link), bed.note(end=event["kind"])))
        bed.timer.start()
    elif event["kind"] == "roam":
        client = f"client{suffix(link)}"
        bed.root(client, ["ip", "address", "add", f"{ROAM}/24", "dev", "vc"])
        bed.root(client, ["ip", "address", "delete", f"{CLIENT}/24", "dev", "vc"])
        bed.root(client, ["ip", "route", "replace", "default", "via", GATEWAY])
    elif event["kind"] == "idle":  # nobody types: a NAT may forget the connection meanwhile
        time.sleep(event["for"])
        bed.note(end=event["kind"])
    else:  # sleep: the client device sends nothing (a laptop or phone asleep), then wakes
        pause(bed, transport, "client", event["for"], link).join()
        bed.note(end=event["kind"])


def pause(bed, transport, side, seconds, link=None):
    """That side's transport processes stop (SIGSTOP) and go on `seconds` later (SIGCONT), noted in the record; the
    timer that resumes them, already running."""
    stopped = [int(entry.name) for where, entry in processes(bed, transport, link) if where == side]
    bed.note(event={"kind": f"pause {side}", "for": seconds})
    for pid in stopped:
        os.kill(pid, signal.SIGSTOP)
    timer = threading.Timer(seconds, lambda: ([os.kill(pid, signal.SIGCONT) for pid in stopped], bed.note(end=f"pause {side}")))
    timer.start()
    return timer


def cells(cases, profiles, transports, targets, runs, start=0):
    """Every (profile, transport, target, run) the transport supports, longest first: workers take the next free
    cell, and long ones (events wait) left to the end would idle the others."""
    found = [(profile, transport, target, index) for profile in profiles for transport in transports
             for target in targets if target in cases["transports"][transport].get("targets", [target])
             for index in range(start, start + runs)]
    return sorted(found, key=lambda cell: -sum(event["at"] + event.get("for", 0)
                                               for event in cases["profiles"][cell[0]].get("events", [])))


def run(args, cases, binaries, out):
    """The cells this worker claims first (DIR/claims/N, created exclusively: atomic across every worker's
    namespaces), each in a fresh bed."""
    todo = cells(cases, args.profile or list(cases["profiles"]), args.transport or list(cases["transports"]),
                 args.target or list(cases["targets"]), args.runs, args.start)
    for cell, (name, transport, target, index) in enumerate(todo):
        try:
            os.close(os.open(out / "claims" / str(cell), os.O_CREAT | os.O_EXCL))
        except FileExistsError:
            continue
        label = f"{name}-{transport}-{target}-{index}"
        bed = Bed(binaries, out / "logs" / label, args.server_core, out / "records" / label if args.record else None,
                  links(cases["profiles"][name], cases["targets"][target]))
        try:
            bed.note(cell={"profile": name, "transport": transport, "target": target, "run": index, "seed": index + 1},
                     case={"profile": cases["profiles"][name], "transport": cases["transports"][transport],
                           "target": cases["targets"][target]})
            bed.shape(cases["profiles"][name], index + 1)
            attempt(bed, cases, cell, name, transport, target, index, out)
        finally:
            bed.down()


def attempt(bed, cases, cell, name, transport, target, index, out):
    profile, meter, case = cases["profiles"][name], cases["transports"][transport], cases["targets"][target]
    links = case.get("participants", [0])
    case = {**case, "start": meter.get("starts", {}).get(target, case["start"])}  # a transport may attach its own way
    same = hashlib.sha256(json.dumps([profile, meter, case], sort_keys=True).encode()).hexdigest()[:12]
    if "setup" in case:  # the server's side of the target, made before anyone logs in
        bed.user("server", ["sh", "-c", case["setup"]]).wait(START)
    tmuxes, failed, fetched = {}, False, None  # each participant's terminal, on its link's client; when a download began

    def read(on):
        return tmuxes[on].screen() if on in tmuxes else ""

    def send(who, keys, size=None):
        if who not in tmuxes:  # the first send launches the pane: nothing on it before
            tmuxes[who] = Tmux(bed, meter["command"], who, f"client{suffix(links[who])}")
        if size:  # the step's terminal size: it takes it first
            tmuxes[who].resize(bed, size)
        bed.note(keys=keys, who=who)
        tmuxes[who].send(keys)

    for step in sequence(profile, case):
        if "kind" in step:
            happen(bed, profile, meter, step, index + 1)
            continue
        row = {"cell": cell, "profile": name, "transport": transport, "target": target, "run": index,
               "step": step["name"], "bed": f"{CODE}-{same}"}
        if failed:
            row.update(outcome="skipped", latencies=[], latency_ms=None, lines=None, **{key: 0 for key in METERS},
                       client_rss_kb=0, server_rss_kb=0)
        else:
            bed.note(step=step["name"])
            who = step.get("who", 0)
            on = step.get("on", who)
            before, go, look = sample(bed, meter, links[who]), lambda keys: send(who, keys, step.get("size")), lambda: read(on)
            if "type" in step:
                go(step["keys"])
                sent, timers = iter(range(len(step["type"]))), []
                after, hold = step.get("freeze", [None, 0])
                def key(char):  # `freeze`: after that many keys the host stops, so what shows of the rest is the client's
                    if next(sent) == after:
                        timers.append(pause(bed, meter, "server", hold))
                    go([char])
                latencies = typing(look, key, step["type"], step["pace"], step["timeout"])
                for timer in timers:  # local echo can end the step early: the next one starts with the host back
                    timer.join()
                time.sleep(step["pace"])  # a person's next key (Enter) comes at their pace, not on the echo
            elif isinstance(step.get("expect"), list):  # texts paired with the keys, one each
                pairs = [([key], text, False) for key, text in zip(step["keys"], step["expect"])]
                latencies = walk(look, go, pairs, step["timeout"])
            elif "download" in step:  # the transport's own way to fetch it, left running: keys in the pane, or a command beside it
                how = meter["download"]
                start = fetched = time.monotonic()
                go(how["keys"]) if "keys" in how else bed.user(f"client{suffix(links[who])}", ["sh", "-c", how["run"]],
                                                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                latencies = [round((time.monotonic() - start) * 1000, 1)]
            elif "file" in step:  # until the file is whole in the client's home (the downloads directory)
                go(step["keys"])
                path, begun = ROOT / f"client{suffix(links[who])}" / "home" / step["file"], time.monotonic()
                found = poll(lambda: path.exists() and path.stat().st_size == step["bytes"], step["timeout"], every=0.1)
                # timed from the download's start: the steps typed while it ran are part of its time
                latencies = [None if found is None else round((found + begun - (fetched or begun)) * 1000, 1)]
            elif "lines" in step:  # until the reader's history holds that many `count` lines: all of a burst, not its screen
                go(step["keys"])
                held = lambda: sum(bool(re.fullmatch(step["count"], line)) for line in tmuxes[on].history()) >= step["lines"]
                found = poll(held, step["timeout"], every=0.1)  # a whole history per look: not every 5 ms
                latencies = [None if found is None else round(found * 1000, 1)]
            else:
                pairs = [(step["keys"], step.get("expect") or step["gone"], "gone" in step)]
                latencies = walk(look, go, pairs, step["timeout"])
            after, tmux = sample(bed, meter, links[who]), tmuxes[on] if on in tmuxes else tmuxes[who]
            outcome = "ok" if None not in latencies else "disconnected" if tmux.dead() else "timeout"
            # Delivered lines: what reached the reader's history (mosh syncs only the visible screen).
            row["lines"] = sum(bool(re.fullmatch(step["count"], line)) for line in tmux.history()) if "count" in step else None
            row.update(outcome=outcome, latencies=latencies, latency_ms=max(latencies) if outcome == "ok" else None,
                       **{key: round(after[key] - before[key], 1) for key in METERS},
                       client_rss_kb=after["client_rss_kb"], server_rss_kb=after["server_rss_kb"])
            if outcome != "ok":
                failed = True
                (out / "screens").mkdir(exist_ok=True)
                (out / "screens" / f"{name}-{transport}-{target}-{index}-{step['name']}.txt").write_text(tmux.screen())
        with (out / "results.jsonl").open("a") as file:
            file.write(json.dumps(row) + "\n")
    if bed.record:  # how the transport ran: its command lines and environments (a session key may be there)
        found = []
        for side, entry in processes(bed, meter):
            try:
                found.append({"side": side, **{key: (entry / name).read_bytes().decode(errors="replace").split("\0")[:-1]
                                               for key, name in [("argv", "cmdline"), ("env", "environ")]}})
            except OSError:  # it ended meanwhile
                continue
        bed.note(processes=found)
