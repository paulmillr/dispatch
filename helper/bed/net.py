"""The bed's machines and network: namespaces for a server and per link a client and a router (NAT, shaping),
the processes in them, packet captures. Shared basics (paths, addresses, `sh`) live here too."""

import itertools
import json
import os
from pathlib import Path
import random
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

import jobs

ROOT = Path("/tmp/dispatch-protocol-test")
PROTOCOL = Path(__file__).resolve().parents[1]  # helper/, bound into the bed as R/helper
# Addresses reserved for documentation (never routed). Each link: a client's LAN behind its router's NAT (TEST-NET-2,
# the same in every client's namespace): the client, the client after roaming, the router; then the link's own WAN
# (a /30 of TEST-NET-1): the router, the server. The server has one address per link.
CLIENT, ROAM, GATEWAY = "198.51.100.2", "198.51.100.3", "198.51.100.1"
wan = lambda link: (f"192.0.2.{4 * link + 1}", f"192.0.2.{4 * link + 2}")
moved = lambda link: f"203.0.113.{4 * link + 2}"  # TEST-NET-3: the same server after its address changes
WAN, SERVER = wan(0)
suffix = lambda link: str(link) if link else ""  # link 0's sides keep their plain names: client, router, vs
# A NAT as real ones are: it forgets idle connections (profiles set when, Linux's own times otherwise), does not pick
# expired TCP state up mid-stream, and drops unknown inbound packets silently.
NAT = """table ip bed {
  chain post { type nat hook postrouting priority 100; oifname "rs" masquerade; }
  chain forward { type filter hook forward priority 0; ct state invalid drop; }
  chain input { type filter hook input priority 0; policy drop; }
}"""
TIMEOUTS = {"tcp": "nf_conntrack_tcp_timeout_established", "udp": "nf_conntrack_udp_timeout",
            "udp_stream": "nf_conntrack_udp_timeout_stream"}
START = 120  # seconds for a login and an agent's start: a slow 3G round trip is 2 s and a login takes several
SBIN = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin"}
CABLES = {"rc": "client", "rs": "server"}  # the router's end of each cable: its packets are what that side sent and got
SHAPED = [("client", "rs"), ("server", "rc")]  # what a side sends is shaped where it leaves the router: toward the other
# Linux ABI numbers Python does not name: SO_TIMESTAMPNS (asm-generic/socket.h), SOL_PACKET, PACKET_STATISTICS and
# ETH_P_ALL (linux/if_packet.h, if_ether.h). pcap: nanosecond magic, LINKTYPE_RAW (each record one IP packet).
SO_TIMESTAMPNS, SOL_PACKET, PACKET_STATISTICS, ETH_P_ALL = 35, 263, 6, 3
PCAP = struct.pack("<IHHiIII", 0xA1B23C4D, 2, 4, 0, 0, 65535, 101)


def commands(dev, side, seed):
    """The commands that shape what `dev` sends: netem words as the profile spells them, then its MTU."""
    words = [word for key, values in side["netem"].items() for word in [key, *values]]
    return [["tc", "qdisc", "replace", "dev", dev, "root", "netem", *words, "seed", str(seed)],
            *([["ip", "link", "set", "dev", dev, "mtu", str(side["mtu"])]] if "mtu" in side else [])]


def fades(shape, seed):
    """A link's fades, endlessly: (seconds after the last change, `tc -batch` lines for the next). A quiet spell, then
    a fade (everything lost, both ways: one radio), each an exponential draw around its mean (`between`, `for`).
    Real loss comes in spells of time (a weak signal, a handover); netem's own burst loss counts packets instead, so
    a sparse sender's burst lasts as long as it takes to send those packets (heartbeats, TCP retries: seconds to
    minutes). Each change reseeds netem with a fresh draw: netem restarts its random state on every change."""
    draw = random.Random(seed)
    for loss in itertools.cycle([["100%"], None]):
        wait = draw.expovariate(1 / shape["fades"]["between" if loss else "for"])
        yield wait, [" ".join(argv[1:]) for side, dev in SHAPED for argv in commands(
            dev, {**shape[side], "netem": {**shape[side]["netem"], **({"loss": loss} if loss else {})}}, draw.getrandbits(64))
            if argv[0] == "tc"]


def shapes(profile, count):
    """Each link's shaping: the profile's `links`, or the profile itself on every link."""
    return profile.get("links") or [profile] * count


def links(profile, target):
    """How many links a cell needs: the profile's, or one per client machine its participants use."""
    return max(len(profile.get("links", [profile])), max(target.get("participants", [0])) + 1)


def poll(check, timeout, clock=time.monotonic, sleep=time.sleep, every=0.005):
    """Seconds until `check()` holds, or None after `timeout`."""
    start = clock()
    while True:
        elapsed = clock() - start
        if check():
            return elapsed
        if elapsed >= timeout:
            return None
        sleep(every)


def packets(path):
    """(kernel time in ns, IP packet) per record of a cable's pcap file (`--record`)."""
    data, found = Path(path).read_bytes(), []
    if not data.startswith(PCAP):
        raise ValueError(f"{path}: not a pcap file the bed wrote")
    at = len(PCAP)
    while at < len(data):
        seconds, nanoseconds, size, _ = struct.unpack_from("<IIII", data, at)
        found.append((seconds * 10**9 + nanoseconds, data[at + 16:at + 16 + size]))
        at += 16 + size
    return found


def sh(argv, **options):
    return subprocess.run([str(word) for word in argv], **{"check": True, "env": SBIN, **options})


def world(out, binaries):
    """Once, as the client side's root: a fresh disk-backed /tmp holding the bed, the client's identity, the binds the bed
    reads (helper/, each agent's directory: a binary may need what ships beside it, read only) and writes (`out`)."""
    sources = {"out": out, "helper": PROTOCOL, **{f"opt/{name}": path.parent for name, path in binaries.items()}}
    handles = {target: os.open(path, os.O_PATH) for target, path in sources.items()}
    (out / "world").mkdir(mode=0o700, exist_ok=True)
    directory = Path(tempfile.mkdtemp(dir=out / "world"))
    directory.chmod(0o755)
    # Every worker owns its scratch; the outside runner removes it only after all namespace mounts are gone.
    sh(["mount", "--bind", directory, "/tmp"])
    # Nor the host's runtime state: mosh-server prints its /run/motd.dynamic, which names the real host.
    sh(["mount", "-t", "tmpfs", "-o", "size=1m,mode=755", "tmpfs", "/run"])
    for target, handle in handles.items():
        path = ROOT / target
        path.mkdir(parents=True)
        sh(["mount", "--bind", f"/proc/self/fd/{handle}", path], pass_fds=[handle])
        if target != "out":
            sh(["mount", "-o", "remount,bind,ro", path])
        os.close(handle)
    for name, path in binaries.items():
        (ROOT / "bin").mkdir(exist_ok=True)
        (ROOT / "bin" / name).symlink_to(ROOT / "opt" / name / path.name)
    # Nothing in the bed may reach the host account's files (an agent under test must not touch the real ~/.claude
    # or ~/.codex): hide the directory holding the home, name included, now that what the bed needs is bound.
    assert Path.home().parent != Path("/"), "a home directly under / cannot be hidden"
    sh(["mount", "-t", "tmpfs", "-o", "ro,size=1m,mode=755", "tmpfs", Path.home().parent])
    etc = ROOT / "etc"
    etc.mkdir(mode=0o755)
    for side in ["client", "server"]:
        (etc / f"passwd.{side}").write_text(f"root:x:0:0:root:/root:/bin/sh\nuser:x:1000:1000:user:{ROOT / side / 'home'}:/bin/bash\n")
    (etc / "group").write_text("root:x:0:\nuser:x:1000:\n")
    (etc / "motd").write_text("")
    # UTS isolates uname, but these files still expose the real host. Use a public, nonzero fixture identity.
    (etc / "hostname").write_text("hostname\n")
    (etc / "machine-id").write_text("00000000000000000000000000000001\n")
    (etc / "boot_id").write_text("00000000-0000-0000-0000-000000000001\n")
    for name, source in [("passwd", "passwd.client"), ("group", "group"), ("motd", "motd"),
                         ("hostname", "hostname"), ("machine-id", "machine-id")]:
        sh(["mount", "--bind", etc / source, f"/etc/{name}"])
    sh(["mount", "--bind", etc / "boot_id", "/proc/sys/kernel/random/boot_id"])
    socket.sethostname("hostname")
    sh(["ip", "link", "set", "lo", "up"])


class Bed:
    """One run's world below ours: the server side (its own network, host name and processes), the router between
    us (a bridge holding the link's shaping), sshd, the fake model APIs. `down` ends every process of it.
    With `record` (a directory): every packet on each cable and a timeline of the client's terminal (`capture`,
    `note`, `watch`)."""

    def __init__(self, binaries, logs, core, record=None, links=1, ssh=None):
        os.umask(0o077)
        login = ssh or {}
        self.home = login.get('home', ROOT / 'server/home')
        self.core = str(core)  # the server side's own core (ours, the client side's, is the worker's)
        self.timer = None  # a blackout's end, pending
        self.faders = {}  # per link with fades: the `tc -batch` applying them
        self.record, self.threads, self.lock, self.links = record, [], threading.Lock(), links
        self.addresses, self.answers, self.resolving = [wan(link)[1] for link in range(links)], {}, False
        self.logs = logs
        clients = [f"client{suffix(link)}" for link in range(links)]
        for side in ["server", *clients]:
            shutil.rmtree(ROOT / side, ignore_errors=True)
            (ROOT / side / "home/.ssh").mkdir(parents=True)
        if 'home' in login:
            assert self.home.is_absolute() and self.home.parent != Path('/'), 'login home needs its own private parent'
            homes = ROOT / 'homes'
            (homes / self.home.name).mkdir(parents=True)
            sh(['mount', '--bind', homes, self.home.parent])
            sh(['mount', '--bind', ROOT / 'server/home', self.home])
            passwd = ROOT / 'etc/passwd.server'
            passwd.write_text(passwd.read_text().replace(str(ROOT / 'server/home'), str(self.home)))
        self.pid = self.hold(["--net", "--uts", "--pid", "--mount", "--mount-proc"])
        # Its new proc mount hides the parent's bind.
        self.root("server", ["mount", "--bind", ROOT / "etc/boot_id", "/proc/sys/kernel/random/boot_id"])
        # More clients are more machines: their own network (and NAT, and link), our files and processes.
        self.ns = {f"{side}{suffix(link)}": self.hold(["--net"]) for link in range(links) for side in ["router", "client"]
                   if link or side == "router"}
        self.root("server", ["hostname", "hostname"])
        for name, source in [("passwd", "passwd.server"), ("group", "group"), ("motd", "motd")]:
            self.root("server", ["mount", "--bind", ROOT / "etc" / source, f"/etc/{name}"])
        # Per link two cables into its router, which routes the client's LAN to the server through its NAT. Its
        # queues hold the link's shaping, so drops are the network's (netem on an endpoint's own queue drops inside
        # its kernel, and TCP retries every 0.5 s instead of backing off).
        mac = lambda side, dev: json.loads(self.root(side, ["ip", "-j", "link", "show", dev], capture_output=True).stdout)[0]["address"]
        for link in range(links):
            client, router, vs, (wan_router, wan_server) = f"client{suffix(link)}", f"router{suffix(link)}", f"vs{suffix(link)}", wan(link)
            self.root(client, ["ip", "link", "add", "vc", "type", "veth", "peer", "name", "rc", "netns", self.ns[router]])
            self.root(client, ["ip", "link", "add", vs, "type", "veth", "peer", "name", "rs", "netns", self.ns[router]])
            self.root(client, ["ip", "link", "set", vs, "netns", self.pid])
            for side, dev, address in [(client, "vc", f"{CLIENT}/24"), (router, "rc", f"{GATEWAY}/24"),
                                       (router, "rs", f"{wan_router}/30"), ("server", vs, f"{wan_server}/30")]:
                self.root(side, ["ip", "address", "add", address, "dev", dev])
                self.root(side, ["ip", "link", "set", dev, "up"])
            self.root(client, ["ip", "route", "add", "default", "via", GATEWAY])
            self.root(router, ["sh", "-c", "echo 1 > /proc/sys/net/ipv4/ip_forward"])
            self.root(router, ["nft", "-f", "-"], input=NAT.encode())
            self.root(router, ["sh", "-c", "echo 0 > /proc/sys/net/netfilter/nf_conntrack_tcp_loose"])
            # Static neighbours, as on a point-to-point link: ARP is never sent, so netem cannot drop it (3 lost
            # tries end a connection with "No route to host"; a real path loses packets, not the first hop's lookup).
            for side, dev, addresses, peer in [(client, "vc", [GATEWAY], (router, "rc")),
                                               (router, "rc", [CLIENT, ROAM], (client, "vc")),
                                               (router, "rs", [wan_server], ("server", vs)),
                                               ("server", vs, [wan_router], (router, "rs"))]:
                for address in addresses:
                    self.root(side, ["ip", "neigh", "replace", address, "lladdr", mac(*peer), "dev", dev, "nud", "permanent"])
        self.router = self.ns["router"]
        if record:
            record.mkdir(parents=True)
            self.timeline = (record / "timeline.jsonl").open("w")
            self.capture()
        self.root("server", ["ip", "link", "set", "lo", "up"])
        self.root("server", ["sh", "-c", "echo 0 > /proc/sys/net/ipv4/ip_unprivileged_port_start"])  # sshd as user, on 22
        etc, key = ROOT / "server", ROOT / "client/home/.ssh/id_ed25519"
        if "host" in login:
            for extension in ("", ".pub"):
                shutil.copy(str(login["host"]) + extension, str(etc / "host") + extension)
        else:
            sh(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "host", "-f", etc / "host"])
        sh(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "user", "-f", key])
        shutil.copy(login.get("authorized", key.with_suffix(".pub")), ROOT / "server/home/.ssh/authorized_keys")
        servers = [wan(link)[1] for link in range(links)]
        for link, client in enumerate(clients):  # one user on several machines: the same key, its own route
            ssh = ROOT / client / "home/.ssh"
            if link:
                shutil.copy(key, ssh / key.name)
            (ssh / "known_hosts").write_text("".join(f"{address} " + " ".join((etc / "host.pub").read_text().split()[:2])
                                                     + "\n" for address in servers))
            (ssh / "config").write_text(f"Host server\n  HostName {servers[link]}\n  User user\n  IdentityFile {ssh / key.name}\n"
                                        f"  UserKnownHostsFile {ssh / 'known_hosts'}\n  BatchMode yes\n")
        (etc / "sshd_config").write_text("".join(f"ListenAddress {address}\n" for address in servers) +
                                         f"HostKey {etc / 'host'}\nPidFile none\nUsePAM no\n"
                                         "PasswordAuthentication no\nKbdInteractiveAuthentication no\nPrintMotd no\n"
                                         "PrintLastLog no\nSetEnv " + " ".join(json.dumps(f"{name}={value}")
                                             for name, value in {'LANG': 'en_US.UTF-8', **login.get('env', {})}.items()) +
                                         "\nSubsystem sftp internal-sftp\n" +
                                         ("AllowUsers user\nAuthenticationMethods publickey\n" if login else ""))  # scp speaks SFTP
        logs.mkdir(parents=True, exist_ok=True)
        waits = [(["/usr/sbin/sshd", "-D", "-e", "-f", etc / "sshd_config"], "sshd", f"Server listening on {servers[-1]} port 22")]
        # Fake model APIs: Codex's Responses; Claude's Messages, which Pi uses too (fixtures/pi_fixture.py).
        if "codex" in binaries:
            waits.append((["python3", ROOT / "helper/bed/fixtures/codex_fixture.py", "serve", "--state", etc / "codex",
                           "--codex", ROOT / "bin/codex", "--no-hooks"], "codex", "Local Codex endpoint"))
        if {"claude", "pi"} & set(binaries):
            waits.append((["python3", ROOT / "helper/bed/fixtures/claude_fixture.py", "serve", "--state", etc / "claude"],
                          "claude", "Local Claude endpoint"))
        for argv, name, ready in waits:
            log = logs / f"{name}.log"
            self.user("server", argv, stdout=log.open("wb"), stderr=subprocess.STDOUT)
            if poll(lambda: ready in log.read_text(), START) is None:
                raise RuntimeError(f"{name} did not start: {log}")

    def hold(self, flags):
        """The ready init of fresh namespaces (`flags`), reaping adopted children on the server's core."""
        read, write = os.pipe()
        holder = None
        try:
            holder = jobs.start(['taskset', '-c', self.core, 'unshare', *flags, '--fork', '--kill-child',
                sys.executable, '-B', str(ROOT / 'helper/bed/net.py'), str(write)], pass_fds=[write])
            os.close(write)
            write = None
            if not select.select([read], [], [], 10)[0] or os.read(read, 5) != b'ready':
                raise RuntimeError('namespace init did not become ready')
            pid = Path(f'/proc/{holder.pid}/task/{holder.pid}/children').read_text().strip()
            assert pid.isdecimal(), 'one ready namespace init required'
            return pid
        except BaseException:
            if holder is not None:
                holder.kill()
                holder.wait()
            raise
        finally:
            os.close(read)
            if write is not None:
                os.close(write)

    def side(self, side):
        """The prefix that runs on that side: the server's namespaces and core (an entered process keeps its
        caller's core otherwise), a router's or another client's network (the first client is us)."""
        return [] if side == "client" else ["taskset", "-c", self.core, "nsenter", "-t", self.pid, "-n", "-u", "-p", "-m"] \
            if side == "server" else ["nsenter", "-t", self.ns[side], "-n"]

    def root(self, side, argv, **options):
        """`argv` as root of that side's namespaces."""
        return sh(self.side(side) + argv, **options)

    def user(self, side, argv, **options):
        """`argv` as `user` on that side, in its home, with only the bed's environment."""
        home = self.home if side == 'server' else ROOT / side / "home"
        return subprocess.Popen([str(word) for word in [*self.side(side), "unshare", "--map-user=1000", "--map-group=1000", "env",
                                 "-i", f"HOME={home}", "USER=user", "LOGNAME=user", "PATH=/usr/bin:/bin", "TZ=UTC",
                                 "LANG=en_US.UTF-8", *([f"DISPATCH_PROTOCOL_CAPTURE={self.record / 'protocol'}"]
                                                       if self.record and side.startswith("client") else []), *argv]], cwd=home, **options)

    def shape(self, profile, seed, override=None, only=None):
        """What each side sends, shaped on its way out of its link's router: the client's toward the server (rs),
        the server's toward the client (rc). Every link, or `only` that one (an event's). A link's `fades` run until
        it is shaped again; an override (an event's: a blackout) holds them off while it lasts."""
        if profile.get('dns') and not self.resolving:
            self.resolve(profile['dns'])
        def feed(link, tc, changes):
            try:
                for wait, lines in changes:
                    time.sleep(wait)
                    tc.stdin.write("".join(f"{line}\n" for line in lines).encode())
            except BrokenPipeError:  # its tc ended: fine if the link was shaped anew or the bed went down
                if self.faders.get(link) is tc:  # else the link stays as it is (faded, or clear) for the rest
                    raise RuntimeError(f"fades on link {link} stopped: their tc exited {tc.wait()}")
        for link, shape in enumerate(shapes(profile, self.links)):
            router = f"router{suffix(link)}"
            if only not in (None, link):
                continue
            if link in self.faders:  # ended before the new shaping, so none of its changes lands after it
                self.faders[link].kill()
                self.faders.pop(link).wait()
            for side, dev in SHAPED:
                netem = {**shape[side]["netem"], **(override or {})}
                for argv in commands(dev, {**shape[side], "netem": netem}, seed):
                    self.root(router, argv)
            if "fades" in shape and not override:  # unbuffered: a write is a change, none left to flush at the end
                self.faders[link] = subprocess.Popen(self.side(router) + ["tc", "-force", "-batch", "-"],
                                                     stdin=subprocess.PIPE, bufsize=0, env=SBIN)
                threading.Thread(target=feed, args=(link, self.faders[link], fades(shape, f"{seed}-{link}")), daemon=True).start()
            for key, value in profile.get("nat", {}).items():
                self.root(router, ["sh", "-c", f"echo {value} > /proc/sys/net/netfilter/{TIMEOUTS[key]}"])

    def resolve(self, answers):
        """Replace the namespace-local DNS answers, starting its client-side resolvers once."""
        self.answers = {name: list(values) for name, values in answers.items()}
        source, pending = ROOT / 'etc/answers.json', ROOT / 'etc/answers.next'
        pending.write_text(json.dumps(self.answers))
        pending.replace(source)
        if self.resolving:
            return
        config = ROOT / 'etc/resolv.conf'
        config.write_text('nameserver 127.0.0.1\noptions timeout:1 attempts:1\n')
        sh(['mount', '--bind', config, '/etc/resolv.conf'])
        for link in range(self.links):
            log = (self.record or self.logs) / f'resolver{suffix(link)}.jsonl'
            subprocess.Popen([str(word) for word in [*self.side(f'client{suffix(link)}'), 'python3', '-B',
                              ROOT / 'helper/bed/fixtures/dns.py', source, log]], env=SBIN)
            if poll(lambda: log.with_suffix('.ready').exists(), 10) is None:
                raise RuntimeError('the namespace DNS fixture did not start')
        self.resolving = True

    def address(self, link, address):
        """Move one server interface without changing its processes or sockets; DNS follows the old address."""
        old, dev, router = self.addresses[link], f'vs{suffix(link)}', f'router{suffix(link)}'
        info = json.loads(self.root('server', ['ip', '-j', 'address', 'show', dev], capture_output=True).stdout)[0]
        prefix = next(item['prefixlen'] for item in info['addr_info'] if item['local'] == old)
        self.root(router, ['ip', 'route', 'replace', f'{address}/32', 'dev', 'rs'])
        self.root(router, ['ip', 'neigh', 'replace', address, 'lladdr', info['address'], 'dev', 'rs', 'nud', 'permanent'])
        self.root('server', ['ip', 'route', 'replace', f'{wan(link)[0]}/32', 'dev', dev])
        self.root('server', ['ip', 'address', 'add', f'{address}/32', 'dev', dev])
        self.root('server', ['ip', 'address', 'delete', f'{old}/{prefix}', 'dev', dev])
        self.addresses[link] = address
        self.resolve({name: [address if value == old else value for value in values] for name, values in self.answers.items()})
        self.note(address={'link': link, 'from': old, 'to': address})

    def capture(self):
        """Every IP packet on each cable into `<side><link>.pcap`, stamped by the kernel as it passes the router's
        end of the cable: its arrival there is the side's send, its departure (after the link's shaping) the side's
        receipt, and the addresses are the ones that side sees (the server's behind the NAT). Runs until `down`."""
        self.stop = os.pipe()
        for link in range(self.links):
            self.cable(link)

    def cable(self, link, pid=None, devices=None):
        """Record selected interfaces in an owned network namespace; by default, the link's router cables."""
        pid = self.ns[f"router{suffix(link)}"] if pid is None else pid
        own, router = os.open("/proc/thread-self/ns/net", os.O_RDONLY), os.open(f"/proc/{pid}/ns/net", os.O_RDONLY)
        os.setns(router, os.CLONE_NEWNET)  # this thread only, for the socket's creation: it stays the router's
        try:
            sock = socket.socket(socket.AF_PACKET, socket.SOCK_DGRAM, socket.htons(ETH_P_ALL))
        finally:
            os.setns(own, os.CLONE_NEWNET)
            os.close(own), os.close(router)
        sock.setsockopt(socket.SOL_SOCKET, SO_TIMESTAMPNS, 1)
        files = {dev: (self.record / f"{side}{suffix(link)}.pcap").open("wb") for dev, side in (CABLES if devices is None else devices).items()}

        def loop():
            for file in files.values():
                file.write(PCAP)
            while sock in select.select([sock, self.stop[0]], [], [])[0]:  # drained before it stops
                data, ancillary, _, address = sock.recvmsg(65536, socket.CMSG_SPACE(16))
                if address[0] in files:
                    stamp = next(value for level, kind, value in ancillary if kind == SO_TIMESTAMPNS)
                    files[address[0]].write(struct.pack("<IIII", *struct.unpack("qq", stamp), len(data), len(data)) + data)
            seen, dropped = struct.unpack("II", sock.getsockopt(SOL_PACKET, PACKET_STATISTICS, 8))
            self.note(capture={"link": link, "packets": seen, "dropped": dropped})  # a drop: these files miss packets
            for file in [*files.values(), sock]:
                file.close()
        self.threads.append(threading.Thread(target=loop, daemon=True))  # a failed bed never reaches `down`
        self.threads[-1].start()

    def note(self, **fields):
        """A line of the record's timeline (nothing without one): what the bed did or saw, now, on the clock the
        kernel stamps packets with."""
        if self.record:
            with self.lock:
                self.timeline.write(json.dumps({"t": time.time_ns(), **fields}) + "\n")

    def finish(self):
        """Tell this world's detached UDP servers to close, even when their viewers could not send bye."""
        proc, servers = Path(f"/proc/{self.pid}/root/proc"), []
        for entry in proc.glob("[0-9]*"):
            try:
                argv = (entry / "cmdline").read_bytes().split(b"\0")
                if argv[1:2] == [b"udp"] and Path(os.fsdecode(argv[0])).is_relative_to(ROOT / "opt/helper"):
                    servers.append(entry.name)
            except (FileNotFoundError, ProcessLookupError):
                pass
        if servers:
            # These are nested PIDs: signal them in the server namespace, never in the caller's.
            self.root("server", [sys.executable, "-c", """import os, signal, sys
for pid in sys.argv[1:]:
    for number in (signal.SIGTERM, signal.SIGCONT):
        try:
            os.kill(int(pid), number)
        except ProcessLookupError:
            pass
""", *servers])
        return {proc / pid for pid in servers}

    def down(self):
        """Let viewers and detached servers close, then kill and reap the world's remaining processes.
        Drain and close the packet recording last."""
        if self.timer:
            self.timer.cancel()
        self.faders.clear()  # their tc ends below, as everything does
        closing, producers = set(), set()
        if self.record:
            # Capture filenames register our viewers' PIDs in this bed's private PID namespace. Let those exact
            # processes finish their journals before the final cleanup; no process-name search reaches other beds.
            viewers = {int(path.name.split(".", 1)[0]) for path in (self.record / "protocol").glob("*.rpl.zst")}
            viewers.update(int(path.stem.split("-", 1)[1].split(".", 1)[0])
                           for path in self.record.glob("frontend-*/frontend-*.rpl.zst"))
            # Helper wrappers record client PIDs here. Server markers use a nested PID namespace and are not ours.
            client = self.record.parents[1] / "helper-client.started"
            if client.is_file():
                viewers.update(map(int, client.read_text().splitlines()))
            assert all(pid > 1 and pid != os.getpid() for pid in viewers), "invalid capture client PID"
            closing = {Path(f"/proc/{pid}") for pid in viewers}
            server = self.record.parents[1] / "helper-server.started"
            producers = set(map(int, server.read_text().splitlines())) if server.is_file() else set()
            for pid in sorted(viewers):
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
        closing.update(self.finish())
        deadline = time.monotonic() + 4
        for _ in itertools.count():
            # A hook may start its recorder while its parent is closing. Its controlled filename registers
            # the nested server PID too; these paths are wait targets, never local signal targets.
            if self.record:
                producers.update(int(path.name.split("-", 2)[1]) for path in
                                 (self.record.parents[1] / "link-captures/server").glob("system-*.rpl.zst"))
            assert all(pid > 1 for pid in producers), "invalid capture server PID"
            closing.update(Path(f"/proc/{self.pid}/root/proc/{pid}") for pid in producers)
            if not any(path.exists() for path in closing) or time.monotonic() >= deadline:
                break
            time.sleep(0.02)
        for entry in Path("/proc").iterdir():
            if entry.name.isdigit() and entry.name not in {'1', str(os.getpid())}:
                try:
                    os.kill(int(entry.name), signal.SIGKILL)
                except ProcessLookupError:
                    pass
        while True:
            try:
                os.waitpid(-1, 0)
            except ChildProcessError:
                break
        if self.record:
            os.write(self.stop[1], b"x")
            for thread in self.threads:
                thread.join()
            self.timeline.close()
            os.close(self.stop[0]), os.close(self.stop[1])
        subprocess.run(["ip", "link", "delete", "vc"], env=SBIN, capture_output=True)


if __name__ == '__main__':
    with jobs.signals():
        ready = int(sys.argv[1])
        payload = subprocess.Popen(sys.argv[2:], start_new_session=True,
            pass_fds=[ready] if ready >= 0 else []) if len(sys.argv) > 2 else None
        waiting = {signal.SIGCHLD, signal.SIGHUP, signal.SIGINT, signal.SIGTERM}
        signal.pthread_sigmask(signal.SIG_BLOCK, waiting)
        if ready >= 0:
            if payload is None:
                os.write(ready, b'ready')
            os.close(ready)
        for _ in itertools.count():
            try:
                for _ in itertools.count():
                    pid, status = os.waitpid(-1, os.WNOHANG)
                    if not pid:
                        break
                    if payload and pid == payload.pid:
                        payload.returncode = os.waitstatus_to_exitcode(status)
                        sys.exit(payload.returncode if payload.returncode >= 0 else 128 - payload.returncode)
            except ChildProcessError:
                pass
            kind = signal.sigwait(waiting)
            if kind != signal.SIGCHLD:
                if payload:
                    os.kill(payload.pid, kind)
                else:
                    sys.exit(128 + kind)
