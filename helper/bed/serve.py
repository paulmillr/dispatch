#!/usr/bin/env python3
"""Serve one disposable bed over a single TCP SSH listener. Persistent keys and profiles stay in --out;
stop joins all owned processes before removing its disk world. No interface is attached to the host network.

Start in the foreground under taskset and a supervisor with memory and elapsed-time ceilings:
  python3 -B serve.py start --out STATE --listen 127.0.0.1 --port 22022 --key PUBLIC_KEY
    --identity CLIENT_PRIVATE_KEY_PATH --known-hosts CLIENT_KNOWN_HOSTS_PATH --tool codex=EXECUTABLE
Copy STATE/known_hosts to CLIENT_KNOWN_HOSTS_PATH and STATE/linux-ssh.json to the app's profile location.
The identity path belongs to the client; this server never reads the private key. Tools are optional:
codex, claude, pi, herdr and tmux (the supported version; /usr/bin/tmux remains the system version).
  python3 -B serve.py status --out STATE
  python3 -B serve.py stop --out STATE
--dry-run prints the action without changing files. A second start fails while STATE is locked.
Stop removes the disk world and joins every session, detached child and relay, retaining keys and logs.
Linux requires an existing /private mount point for the isolated /private/tmp used by host-isolation tests.
Only selected ports are exposed. Optional --udp START:END --udp-peers N --udp-idle SECONDS forwards each
UDP port to the same private server port, with distinct, bounded peer mappings. All UDP sockets close on stop.
"""

import argparse
from contextlib import ExitStack, closing
import fcntl
import ipaddress
import json
import os
from pathlib import Path
import platform
import selectors
import shutil
import signal
import socket
import subprocess
import sys
import time

sys.dont_write_bytecode = True
import jobs
import datagram
from bed import pairs
from net import Bed, ROOT, SERVER, START, poll, sh, world

TOOLS = {'codex': 'codex', 'claude': 'claude', 'pi': 'pi', 'tmux': 'supportedTmux', 'herdr': 'herdr'}


def profile(address, port, identity, known_hosts, tools):
    system = platform.freedesktop_os_release()
    return {'destination': f'user@{address}', 'options': ['-F', '/dev/null', '-o', 'BatchMode=yes', '-o',
        'StrictHostKeyChecking=yes', '-o', f'UserKnownHostsFile={known_hosts}', '-o', 'IdentitiesOnly=yes', '-o',
        'LogLevel=ERROR', '-i', str(identity), '-p', str(port)],
        **{TOOLS[name]: str(ROOT / 'bin' / name) for name in tools},
        'distribution': system['ID'], 'label': system['PRETTY_NAME']}


def relay(left, right):
    """Two independent byte streams, bounded by socket backpressure; an EOF closes only its outgoing half."""
    peers, pending, ended, closed = {left: right, right: left}, {left: bytearray(), right: bytearray()}, set(), set()
    for sock in peers:
        sock.setblocking(False)
    with selectors.DefaultSelector() as events:
        for _ in iter(int, 1):
            for sock, peer in peers.items():
                if peer in ended and not pending[sock] and sock not in closed:
                    sock.shutdown(socket.SHUT_WR)
                    closed.add(sock)
                mask = ((selectors.EVENT_READ if sock not in ended and len(pending[peer]) < 65536 else 0) |
                        (selectors.EVENT_WRITE if pending[sock] else 0))
                if sock in events.get_map():
                    events.unregister(sock)
                if mask:
                    events.register(sock, mask, peer)
            if not events.get_map():
                return
            for event, mask in events.select():
                sock, peer = event.fileobj, event.data
                try:
                    if mask & selectors.EVENT_READ:
                        data = sock.recv(65536 - len(pending[peer]))
                        if data:
                            pending[peer].extend(data)
                        else:
                            ended.add(sock)
                    if mask & selectors.EVENT_WRITE:
                        del pending[sock][:sock.send(pending[sock])]
                except BlockingIOError:
                    pass


def worker(args, tools):
    world(args.out, tools)
    scratch = ROOT / 'private'
    (scratch / 'tmp').mkdir(parents=True)
    (scratch / 'tmp').chmod(0o1777)
    sh(['mount', '--bind', scratch, '/private'])
    machine = Bed({}, ROOT / 'out/logs', args.server_core, ssh={
        'host': ROOT / 'out/host', 'authorized': ROOT / 'out/authorized_keys', 'home': Path('/home/user'),
        'env': {'PATH': f'{ROOT / "bin"}:/usr/local/bin:/usr/bin:/bin', 'NODE_OPTIONS': '--max-old-space-size=512'}})
    try:
        os.write(args.ready, b'ready')
        os.close(args.ready)
        for _ in iter(int, 1):
            signal.pause()
    finally:
        machine.down()


def start(args, tools):
    if not args.listen or args.port is None or not args.key or not args.identity or not args.known_hosts:
        raise ValueError('start requires --listen, --port, --key, --identity and --known-hosts')
    address = ipaddress.IPv4Address(args.listen)
    if address.is_unspecified or address.is_multicast or not 0 < args.port < 65536:
        raise ValueError('one unicast IPv4 address and a valid port are required')
    if args.udp is not None:
        if args.udp_peers is None or args.udp_peers < len(args.udp) or args.udp_idle is None or not args.udp_idle > 0:
            raise ValueError('UDP requires --udp-peers capacity for its ports and a positive --udp-idle lifetime')
    elif args.udp_peers is not None or args.udp_idle is not None:
        raise ValueError('UDP policy requires --udp START:END')
    args.out.mkdir(mode=0o700, parents=True, exist_ok=True)
    with (args.out / 'lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if (args.out / 'world').exists():
            raise RuntimeError('unremoved world: inspect previous owner before restarting')
        keys = [line.split() for line in args.key.read_text().splitlines() if line.strip()]
        if not keys or any(len(words) < 2 or not words[0].startswith(('ssh-', 'ecdsa-', 'sk-')) for words in keys):
            raise ValueError('--key must contain public keys, without authorized_keys options')
        authorized = ''.join(' '.join(words[:2]) + '\n' for words in keys)
        for key in authorized.splitlines():
            sh(['ssh-keygen', '-l', '-f', '-'], input=(key + '\n').encode(), stdout=subprocess.DEVNULL)
        (args.out / 'authorized_keys').write_text(authorized)
        if not (args.out / 'host').exists():
            sh(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'host', '-f', args.out / 'host'])
        (args.out / 'known_hosts').write_text(f'[{args.listen}]:{args.port} ' +
            ' '.join((args.out / 'host.pub').read_text().split()[:2]) + '\n')
        (args.out / 'linux-ssh.json').write_text(json.dumps(profile(args.listen, args.port, args.identity,
            args.known_hosts, tools), indent=1) + '\n')
        (args.out / 'logs').mkdir(exist_ok=True)
        # Relative Unix socket paths also work when the state directory's absolute path exceeds sockaddr_un.
        os.chdir(args.out)
        Path('control').unlink(missing_ok=True)
        Path('ready.json').unlink(missing_ok=True)
        cores = pairs()[0]
        read, write = os.pipe()
        command = ['taskset', '-c', str(cores[0]), 'unshare', '--user', '--map-root-user', '--net', '--mount',
            '--uts', '--pid', '--fork', '--kill-child', '--mount-proc', sys.executable, '-B',
            str(Path(__file__).resolve().with_name('net.py')), str(write), sys.executable, '-B', str(Path(__file__).resolve()),
            'start', '--out', str(args.out), '--inside', '--server-core', str(cores[1]), '--ready', str(write),
            *[word for name, path in tools.items() for word in ('--tool', f'{name}={path}')]]
        control, listener, stopping = socket.socket(socket.AF_UNIX), socket.socket(), None
        try:
            with jobs.run([]) as processes:
                child = jobs.start(command, pass_fds=[write], start_new_session=True)
                processes.append(child)
                os.close(write)
                write = None
                with selectors.DefaultSelector() as events, ExitStack() as owned:
                    events.register(read, selectors.EVENT_READ)
                    deadline = time.monotonic() + START
                    for _ in iter(int, 1):
                        if events.select(0.1):
                            if os.read(read, 5) != b'ready':
                                raise RuntimeError('world exited before readiness')
                            break
                        if child.poll() is not None or time.monotonic() >= deadline:
                            raise RuntimeError('world did not start')
                    events.unregister(read)
                    pid = Path(f'/proc/{child.pid}/task/{child.pid}/children').read_text().strip()
                    assert pid.isdecimal(), 'one owned namespace child required'
                    prefix = ['nsenter', '-t', pid, '-U', '--preserve-credentials', '-n', '-m', '-u', '-p', '--']
                    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                    listener.bind((args.listen, args.port))
                    listener.listen()
                    control.bind('control')
                    control.listen()
                    events.register(listener, selectors.EVENT_READ)
                    events.register(control, selectors.EVENT_READ)
                    forward, broker = None, None
                    if args.udp is not None:
                        channel, private = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
                        owned.enter_context(channel)
                        with private:
                            broker = subprocess.Popen([*prefix, sys.executable, '-B', str(ROOT / 'helper/bed/datagram.py'),
                                'broker', '--fd', str(private.fileno()), '--server', SERVER],
                                pass_fds=[private.fileno()], start_new_session=True)
                            processes.append(broker)
                        forward = owned.enter_context(closing(datagram.Forward(events, args.listen, args.udp,
                            datagram.Broker(channel).socket, args.udp_peers, args.udp_idle)))
                    status = {'owner': os.getpid(), 'worker': child.pid, 'namespace': int(pid),
                              'address': args.listen, 'port': args.port}
                    if forward:
                        status['udp'] = args.udp
                    Path('ready.json').write_text(json.dumps(status) + '\n')
                    print(json.dumps(status), flush=True)
                    for _ in iter(int, 1):
                        if child.poll() is not None:
                            raise RuntimeError('world exited unexpectedly')
                        if broker is not None and broker.poll() is not None:
                            raise RuntimeError('UDP namespace broker exited unexpectedly')
                        for process in processes[1:]:
                            if process.poll() is not None:
                                process.wait()
                                processes.remove(process)
                        done = False
                        if forward:
                            forward.expire()
                        for event, _ in events.select(0.25):
                            if event.data is not None:
                                event.data.ready(event.fileobj)
                                continue
                            connection, _ = event.fileobj.accept()
                            if event.fileobj is control:
                                connection.settimeout(5)
                                request = connection.recv(16)
                                if request == b'stop':
                                    stopping, done = connection, True
                                    break
                                connection.sendall(json.dumps(status).encode())
                                connection.close()
                            else:
                                with connection:
                                    process = subprocess.Popen([*prefix, sys.executable, '-B', str(ROOT / 'helper/bed/serve.py'),
                                        'relay', '--fd', str(connection.fileno())], pass_fds=[connection.fileno()], start_new_session=True)
                                    processes.append(process)
                        if done:
                            break
        finally:
            listener.close()
            control.close()
            os.close(read)
            if write is not None:
                os.close(write)
            Path('control').unlink(missing_ok=True)
            Path('ready.json').unlink(missing_ok=True)
            if Path('world').exists():
                # jobs.run has joined every writer. Keep raw captures, including cuts, outside the disposable world.
                for directory in Path('world').iterdir():
                    source = directory / ROOT.name / 'server/home/.cache/dispatch-capture'
                    if source.is_symlink():
                        raise RuntimeError('capture cache must be a real directory')
                    if source.exists():
                        history = Path('capture-history')
                        history.mkdir(mode=0o700, exist_ok=True)
                        target = history / directory.name
                        if target.exists():
                            raise FileExistsError(target)
                        source.rename(target)
                        print(json.dumps({'retained_captures': str(target)}), flush=True)
                shutil.rmtree('world')
            if stopping:
                stopping.sendall(b'stopped')
                stopping.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['start', 'stop', 'status', 'relay'])
    parser.add_argument('--out', type=Path)
    parser.add_argument('--listen')
    parser.add_argument('--port', type=int)
    parser.add_argument('--key', type=Path, help='authorized public keys, one per line, without options')
    parser.add_argument('--identity', help='client private-key path, copied into the profile without reading it')
    parser.add_argument('--known-hosts', help='client known-hosts path to receive OUT/known_hosts')
    parser.add_argument('--udp', type=datagram.ports, metavar='START:END', help='optional outside UDP range forwarded to the same private ports')
    parser.add_argument('--udp-peers', type=int, help='maximum UDP peer associations, at least the number of ports')
    parser.add_argument('--udp-idle', type=float, help='UDP association idle lifetime in seconds')
    parser.add_argument('--tool', action='append', default=[], metavar='NAME=EXECUTABLE')
    parser.add_argument('--inside', action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--server-core', help=argparse.SUPPRESS)
    parser.add_argument('--ready', type=int, help=argparse.SUPPRESS)
    parser.add_argument('--fd', type=int, help=argparse.SUPPRESS)
    parser.add_argument('--dry-run', action='store_true', help='print the planned action without changing files')
    args = parser.parse_args()
    if args.command == 'relay':
        with socket.socket(fileno=args.fd) as outside, socket.create_connection((SERVER, 22), timeout=15) as inside:
            inside.settimeout(None)
            relay(outside, inside)
        return
    if args.out is None:
        parser.error('--out is required')
    args.out = args.out.resolve()
    if args.key:
        args.key = args.key.resolve()
    tools = {}
    for item in args.tool:
        name, path = item.split('=', 1)
        if name not in TOOLS or name in tools or not os.access(path, os.X_OK):
            parser.error('each tool must name a distinct supported executable')
        tools[name] = Path(path).resolve()
    if args.dry_run:
        print(json.dumps({'action': args.command, 'out': str(args.out), 'listen': args.listen, 'port': args.port,
                          'tools': {name: str(path) for name, path in tools.items()},
                          **({'udp': args.udp, 'udp_peers': args.udp_peers, 'udp_idle': args.udp_idle}
                             if args.udp is not None else {})}))
        return
    if args.inside:
        with jobs.signals():
            return worker(args, tools)
    if args.command == 'start':
        return start(args, tools)
    os.chdir(args.out)
    with socket.socket(socket.AF_UNIX) as control:
        control.settimeout(20)
        control.connect('control')
        control.sendall(args.command.encode())
        print(control.recv(4096).decode())


if __name__ == '__main__':
    main()
