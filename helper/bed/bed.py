#!/usr/bin/env python3
"""Rootless Linux test bed for remote terminals: a client and a server joined by one shaped link, the same
interactive steps over each transport (ssh, mosh), measured. Profiles, targets and steps: cases.json.
server-roam changes the server's IPv4 address during an outage and updates namespace-local DNS (server.test).
Its transport must retain that bootstrap name; a wrapper passing only the numeric address cannot re-resolve it.
For a long-running SSH server with persistent keys, a disposable world and an app profile, see serve.py --help."""

import argparse
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import socket
import statistics
import subprocess
import sys

sys.dont_write_bytecode = True  # its modules' cached .pyc would embed this checkout's absolute path
import jobs
from net import Bed, ROOT, START, links, suffix, wan, world
from steps import run, summary

BED = {"user", "hostname", "root", "localhost"}  # the bed's own words: never a finding
AGENTS = ["codex", "claude", "pi", "herdr", "ssp", "helper"]  # binaries a run may bind into the bed (ssp: helper/interop's, helper: helper/bin's dispatch-helper)


def check(directory, identity, reader=None):
    """(path, line, kind) for every line of every file under `directory` holding a value of `identity`
    ({kind: [values]}): case-insensitive, where no letter or digit touches it. Not in packet captures: their payloads
    are encrypted or the bed's own and their addresses binary, so a short value there only ever matches noise (a
    record's time stamp, ciphertext). Compressed captures need a format reader (an executable taking the file path
    and printing decoded text); its output is bounded at64MiB, and an error or incomplete stream fails."""
    patterns = {kind: re.compile(rb"(?<![a-z0-9])(?:" + b"|".join(re.escape(value.lower().encode()) for value in values)
                                 + rb")(?![a-z0-9])") for kind, values in identity.items() if values}
    found = set()
    for path in sorted(path for path in Path(directory).rglob("*") if path.is_file() and path.suffix != ".pcap"):
        if path.name.endswith(".rpl.zst"):
            if reader is None:
                raise ValueError("capture reader required for compressed records")
            with subprocess.Popen([str(reader), str(path)], stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL) as child:
                try:
                    data = child.stdout.read((64 << 20) + 1)
                    if len(data) > 64 << 20:
                        child.kill()
                    code = child.wait()
                finally:
                    if child.poll() is None:
                        child.kill()
                        child.wait()
                if code or len(data) > 64 << 20:
                    raise ValueError(f"invalid compressed capture: {path.relative_to(directory)}")
        else:
            data = path.read_bytes()
        for number, line in enumerate(data.lower().split(b"\n"), 1):
            found |= {(path.relative_to(directory).as_posix(), number, kind)
                      for kind, pattern in patterns.items() if pattern.search(line)}
    return sorted(found)


def identity():
    """This machine's names, account, home, addresses and machine id, but the bed's own words."""
    names = {socket.gethostname()}  # resolving our own name could send DNS outside the private bed
    links = json.loads(subprocess.check_output(["ip", "-j", "address"]))
    found = {"host": names | {name.split(".")[0] for name in names},
             "account": {pwd.getpwuid(os.getuid()).pw_name}, "home": {str(Path.home())},
             "address": {info["local"] for link in links for info in link.get("addr_info", [])
                         if not info["local"].startswith("127.") and info["local"] != "::1"},
             "machine": {Path("/etc/machine-id").read_text().strip()} if Path("/etc/machine-id").exists() else set()}
    return {kind: sorted(value for value in values if value and value.lower() not in BED) for kind, values in found.items()}


def pairs():
    """This process's allowed CPUs in pairs, a physical core's two threads together: a bed's client and server
    share one core, beds never do."""
    topology = lambda cpu, name: int(Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/{name}").read_text())
    cpus = sorted(os.sched_getaffinity(0), key=lambda cpu: (topology(cpu, "physical_package_id"), topology(cpu, "core_id"), cpu))
    return list(zip(cpus[::2], cpus[1::2]))


def probe(args, cases, out):
    """The bed without agents: the server as a login sees it (after the first profile), per link the address a
    login comes from, and per profile and link the measured round trip and loss."""
    names = args.profile or list(cases["profiles"])
    count = max(links(cases["profiles"][name], {}) for name in names)
    bed = Bed({}, out / "logs/probe", args.server_core, out / "records/probe" if args.record else None, count)
    result = {"profiles": {}}
    try:
        for position, name in enumerate(names):
            bed.shape(cases["profiles"][name], 1)
            if position == 0:
                login = bed.user("client", ["ssh", "-F", ROOT / "client/home/.ssh/config", "server",
                                            "hostname; id -un; id -u; echo $HOME; echo --; env | sort; echo --; "
                                            "ip route; echo --; /usr/sbin/tc qdisc show; echo --; ls -A /home; echo --; nproc; "
                                            "echo --; ip neigh show; echo --; ls -A /run; echo --; "
                                            "cat /etc/hostname /etc/machine-id /proc/sys/kernel/random/boot_id"],
                                 stdout=subprocess.PIPE)
                head, env, routes, qdisc, homes, cpus, neighbours, run, files = login.communicate(timeout=START)[0].decode().split("--\n")
                host, account, uid, home = head.split()
                result["server"] = {"hostname": host, "user": account, "uid": int(uid), "home": home, "cpus": int(cpus),
                                    "identity": dict(zip(["hostname", "machine", "boot"], files.splitlines(), strict=True)),
                                    "env": [re.sub(r"^(SSH_CLIENT=\S+ |SSH_CONNECTION=\S+ )\d+", r"\1#", line)
                                            for line in env.splitlines()],
                                    "routes": [line.strip() for line in routes.splitlines()],
                                    "qdisc": [line.strip() for line in qdisc.splitlines()], "homes": homes.split(),
                                    "neighbours": [line.strip() for line in neighbours.splitlines()], "run": run.split()}
                result["logins"] = []
                for link in range(count):
                    seen = bed.user(f"client{suffix(link)}", ["ssh", "-F", ROOT / f"client{suffix(link)}/home/.ssh/config",
                                                              "server", "echo $SSH_CONNECTION"], stdout=subprocess.PIPE)
                    result["logins"].append(re.sub(r"^(\S+) \d+", r"\1 #", seen.communicate(timeout=START)[0].decode().strip()))
            # Loss per direction from each router's own counters (what the profile sets); 20 pings of one seed were
            # one fixed drop pattern, not a measurement.
            result["profiles"][name] = []
            for link in range(count):
                router, client = f"router{suffix(link)}", f"client{suffix(link)}"
                counters = lambda: {dev: (int(sent) + int(dropped), int(dropped)) for dev, sent, dropped in re.findall(
                    r"dev (r[cs]) root.*?\n Sent \d+ bytes (\d+) pkt \(dropped (\d+)",
                    bed.root(router, ["tc", "-s", "qdisc", "show"], capture_output=True, text=True).stdout)}
                before = counters()
                pings = bed.root(client, ["ping", "-n", "-c", "200", "-i", "0.02", "-W", "5", wan(link)[1]],
                                 capture_output=True, text=True, check=False).stdout
                after = counters()
                times = [float(value) for value in re.findall(r"time=([\d.]+) ms", pings)]
                dropped = {dev: (after[dev][1] - before[dev][1]) / max(1, after[dev][0] - before[dev][0]) for dev in after}
                result["profiles"][name].append({"rtt_ms": statistics.median(times) if times else None,
                                                 "loss": f"{200 - len(times)}/200",
                                                 "dropped": {"to server": f"{dropped['rs']:.1%}", "to client": f"{dropped['rc']:.1%}"}})
        result["router"] = [[line.strip() for line in bed.root(f"router{suffix(link)}", ["tc", "qdisc", "show"], capture_output=True,
                                                               text=True).stdout.splitlines()] for link in range(count)]
    finally:
        bed.down()
    (out / "probe.json").write_text(json.dumps(result, indent=1) + "\n")


def cases():
    """cases.json. A repeated key is an error: json would keep the last one and silently drop the others."""
    def unique(pairs):
        if repeated := sorted({key for key, _ in pairs if [name for name, _ in pairs].count(key) > 1}):
            raise ValueError(f"cases.json repeats {repeated}")
        return dict(pairs)
    return json.loads(Path(__file__).with_name("cases.json").read_text(), object_pairs_hook=unique)


def inside(args):
    table = cases()
    binaries = {name: Path(path).resolve() for name in AGENTS if (path := getattr(args, name, None))}
    world(Path(args.out), binaries)
    out = ROOT / "out"
    probe(args, table, out) if args.command == "probe" else run(args, table, binaries, out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["run", "probe", "check"])
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--profile", action="append")
    parser.add_argument("--transport", action="append")
    parser.add_argument("--target", action="append")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--start", type=int, default=0, help="first run index (its profile seed is index + 1)")
    parser.add_argument("--jobs", type=int, default=1, help="beds at once, each taking the next free cell")
    parser.add_argument("--record", action="store_true", help="keep each cell's packets (a pcap per cable) and its "
                        "client terminal's timeline (keys, sizes, steps, events, screens) in OUT/records")
    parser.add_argument("--capture-reader", type=Path, help="executable that validates a compressed capture and prints decoded text")
    for name in AGENTS:
        parser.add_argument(f"--{name}", help=f"{name} binary, bound into the bed as /tmp/dispatch-protocol-test/bin/{name}")
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--server-core", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.start < 0:
        parser.error("--start must be nonnegative")
    if args.inside:
        with jobs.signals():
            return inside(args)
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    if args.command != "check":
        (args.out / "claims").mkdir(exist_ok=True)
        (args.out / "world").mkdir(mode=0o700, exist_ok=True)
        # One physical core per bed (client on one thread, server on the other): beds never share a core.
        cores, count = pairs(), args.jobs if args.command == "run" else 1
        if count > len(cores):
            raise SystemExit(f"--jobs {count}: {len(cores)} physical cores allowed")
        commands = [["taskset", "-c", str(client), "unshare", "--user", "--map-root-user", "--net",
                     "--mount", "--uts", "--pid", "--fork", "--kill-child", "--mount-proc", sys.executable, '-B',
                     str(Path(__file__).resolve().with_name('net.py')), '-1', sys.executable, '-B', __file__,
                     *sys.argv[1:], "--inside", "--server-core", str(server)] for client, server in cores[:count]]
        try:
            with jobs.run(commands) as workers:
                codes = [worker.wait() for worker in workers]
        finally:
            shutil.rmtree(args.out / "world")  # outside every namespace, after all workers joined
            shutil.rmtree(args.out / "claims")
        if any(codes):
            raise SystemExit("a worker failed (its error is above)")
    results = args.out / "results.jsonl"
    if args.command == "run" and results.exists():
        rows = sorted((json.loads(line) for line in results.read_text().splitlines()), key=lambda row: row["cell"])
        results.write_text("".join(json.dumps(row) + "\n" for row in rows))
        print(summary(rows))
    findings = check(args.out, identity(), args.capture_reader)
    for path, line, kind in findings:
        print(f"privacy: {path}:{line} holds this machine's {kind}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
