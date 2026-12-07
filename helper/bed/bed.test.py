"""The protocol test bed: link commands, screen polling, the summary, the privacy check, the cases file,
and (where unprivileged user namespaces work) the bed itself through `probe`."""

from contextlib import closing, contextmanager, ExitStack
import itertools
import json
import os
import signal
from pathlib import Path
import re
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import MagicMock, patch

sys.dont_write_bytecode = True  # a cached .pyc embeds this checkout's absolute path
here = Path(__file__).resolve().parent
sys.path.insert(0, str(here))  # the bed's modules, as bed.py itself finds them
import bed
import net
import pane
import steps


def row(profile, transport, run, outcome, latencies, up, down, client, server, lines=None, lost=(0, 0)):
    return {"profile": profile, "transport": transport, "target": "shell", "run": run, "step": "menu",
            "outcome": outcome, "latencies": latencies, "lines": lines, "up_bytes": up, "down_bytes": down, "up_packets": 10,
            "down_packets": 10, "up_lost": lost[0], "down_lost": lost[1], "client_cpu_ms": client, "server_cpu_ms": server,
            "client_rss_kb": 1, "server_rss_kb": 1}


class World(unittest.TestCase):
    def test_each_worker_binds_a_distinct_empty_disk_directory_and_keeps_the_alias(self):
        with tempfile.TemporaryDirectory() as directory:
            out, sources, got = Path(directory), [], []
            for index in range(2):
                with patch.object(net, 'ROOT', out / f'alias-{index}'), patch.object(net, 'sh') as sh, \
                        patch.object(net.socket, 'sethostname'):
                    net.world(out, {})
                mount = sh.call_args_list[0].args[0]
                source = Path(mount[2])
                sources.append(source)
                got.append((mount[:2], str(mount[-1]), source.parent == out / 'world', source.is_dir(),
                            list(source.iterdir()) if source.is_dir() else None, sh.call_args_list[1].args[0]))
            self.assertEqual((got, len(set(sources))), ([(['mount', '--bind'], '/tmp', True, True, [],
                ['mount', '-t', 'tmpfs', '-o', 'size=1m,mode=755', 'tmpfs', '/run'])] * 2, 2))

    def test_a_failed_worker_does_not_skip_joining_the_others_or_scratch_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            out, waited = Path(directory), []
            (out / 'world').mkdir()
            (out / 'world/owned').write_text('scratch')
            (out / 'measured').write_text('keep')
            (out / 'claims').mkdir()
            (out / 'claims/0').touch()
            workers = [MagicMock(), MagicMock()]
            for index, worker in enumerate(workers):
                worker.wait.side_effect = lambda index=index: waited.append(index) or [1, 0][index]
            with patch.object(bed, 'pairs', return_value=[(0, 1), (2, 3)]), \
                    patch.object(bed.subprocess, 'Popen', side_effect=workers), \
                    patch.object(sys, 'argv', ['bed.py', 'run', '--out', str(out), '--jobs', '2']):
                with self.assertRaisesRegex(SystemExit, 'a worker failed'):
                    bed.main()
            self.assertEqual((waited, (out / 'world').exists(), (out / 'claims').exists(), (out / 'measured').read_text()),
                             ([0, 1], False, False, 'keep'))


    def test_interrupted_join_stops_and_joins_all_owned_workers_before_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            out, events = Path(directory), []
            (out / 'world').mkdir()
            (out / 'world/owned').write_text('scratch')
            (out / 'measured').write_text('keep')
            (out / 'claims').mkdir()
            (out / 'claims/0').touch()
            workers = [MagicMock(pid=101), MagicMock(pid=102)]
            for index, worker in enumerate(workers):
                worker.poll.return_value = None
                def wait(timeout=None, index=index):
                    events.append(('wait', index, timeout))
                    if index == 0 and timeout is None:
                        raise KeyboardInterrupt
                    return 0
                worker.wait.side_effect = wait
            with patch.object(bed, 'pairs', return_value=[(0, 1), (2, 3)]), \
                    patch.object(bed.subprocess, 'Popen', side_effect=workers), \
                    patch.object(os, 'killpg', side_effect=lambda pid, sig: events.append(('stop', pid, sig))), \
                    patch.object(sys, 'argv', ['bed.py', 'run', '--out', str(out), '--jobs', '2']):
                with self.assertRaises(KeyboardInterrupt):
                    bed.main()
                self.assertEqual((events, (out / 'world').exists(), (out / 'claims').exists(), (out / 'measured').read_text()),
                ([('wait', 0, None), ('stop', 101, signal.SIGTERM), ('stop', 102, signal.SIGTERM),
                  ('wait', 0, 5), ('wait', 1, 5)], False, False, 'keep'))


class Datagram(unittest.TestCase):
    def exchange(self, events, forward, client, address, payload):
        import selectors
        host = []
        events.register(client, selectors.EVENT_READ, 'client')
        try:
            client.sendto(payload, address)
            for _ in range(100):
                for event, _ in events.select(0.05):
                    if event.data is forward:
                        forward.ready(event.fileobj)
                    elif event.fileobj is client:
                        return client.recvfrom(65536), host
                    else:
                        message, peer = event.fileobj.recvfrom(65536)
                        host.append((event.fileobj.getsockname(), peer, message))
                        event.fileobj.sendto(message, peer)
            self.fail('UDP roundtrip did not complete')
        finally:
            events.unregister(client)

    def test_broker_passes_real_connected_udp_descriptors_and_exits_on_eof(self):
        import datagram
        import socket
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as host:
            host.bind(('127.0.0.1', 0))
            host.settimeout(5)
            channel, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
            process = subprocess.Popen([sys.executable, '-B', str(here / 'datagram.py'), 'broker',
                '--fd', str(child.fileno()), '--server', '127.0.0.1'], pass_fds=[child.fileno()],
                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            child.close()
            try:
                channel.settimeout(5)
                proxy = datagram.Broker(channel)
                got, wanted = [], []
                for payload in (b'', bytes(range(256)), os.urandom(65507)):
                    with proxy.socket(host.getsockname()[1]) as peer:
                        peer.settimeout(5)
                        peer.send(payload)
                        data, address = host.recvfrom(65536)
                        host.sendto(data, address)
                        got.append((data, peer.recv(65536), peer.getpeername()))
                        wanted.append((payload, payload, host.getsockname()))
                channel.close()
                _, errors = process.communicate(timeout=5)
                self.assertEqual((got, process.returncode, errors), (wanted, 0, b''))
            finally:
                channel.close()
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()

    def test_ports_and_peers_keep_datagrams_and_reply_sources_distinct(self):
        import datagram
        import selectors
        import socket
        with ExitStack() as owned:
            events = owned.enter_context(selectors.DefaultSelector())
            hosts = [owned.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) for _ in range(2)]
            clients = [owned.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) for _ in range(2)]
            for host in hosts:
                host.bind(('127.0.0.1', 0))
                events.register(host, selectors.EVENT_READ)
            targets = {}
            def connect(port):
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.connect(targets[port])
                return sock
            forward = owned.enter_context(closing(datagram.Forward(events, '127.0.0.1', [0, 0], connect, 8, 300)))
            fronts = [sock.getsockname() for sock in forward.fronts]
            targets.update({front[1]: host.getsockname() for front, host in zip(fronts, hosts)})
            rows = [(0, 0, b''), (1, 0, bytes(range(256))), (0, 1, os.urandom(1200))]
            got, wanted, private = [], [], []
            for client, port, data in rows:
                reply, reads = self.exchange(events, forward, clients[client], fronts[port], data)
                got.append((reply, [(address, peer[0], payload) for address, peer, payload in reads]))
                wanted.append(((data, fronts[port]), [(hosts[port].getsockname(), '127.0.0.1', data)]))
                private.append(reads[0][1])
            self.assertEqual(got, wanted)
            self.assertNotEqual(private[0], private[1])
            forward.close()
            self.assertEqual(len(events.get_map()), len(hosts))
            for address in fronts:
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as replacement:
                    replacement.bind(address)

    def test_capacity_expiry_and_close_release_private_socket_ownership(self):
        import datagram
        import selectors
        import socket
        with ExitStack() as owned:
            events = owned.enter_context(selectors.DefaultSelector())
            host = owned.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            host.bind(('127.0.0.1', 0))
            events.register(host, selectors.EVENT_READ)
            clients = [owned.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) for _ in range(2)]
            sockets, clock = [], [0]
            def connect(_):
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.connect(host.getsockname())
                sockets.append(sock)
                return sock
            forward = owned.enter_context(closing(datagram.Forward(events, '127.0.0.1', [0], connect, 1, 300,
                                                                   clock=lambda: clock[0])))
            front = next(iter(forward.fronts)).getsockname()
            replies = []
            for index in (0, 1):
                clock[0] = index
                replies.append(self.exchange(events, forward, clients[index], front, bytes([index]))[0])
            evicted = [sock.fileno() == -1 for sock in sockets]
            clock[0] = 301
            forward.expire()
            expired = [sock.fileno() == -1 for sock in sockets]
            replies.append(self.exchange(events, forward, clients[0], front, b'renewed')[0])
            forward.close()
            self.assertEqual((replies, evicted, expired, [sock.fileno() == -1 for sock in sockets], len(events.get_map())),
                ([(b'\0', front), (b'\1', front), (b'renewed', front)], [True, False], [True, True], [True] * 3, 1))

    def test_eviction_cancels_pending_readiness_without_stopping_other_peers(self):
        import datagram
        import selectors
        import socket
        with ExitStack() as owned:
            events = owned.enter_context(selectors.DefaultSelector())
            host = owned.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            host.bind(('127.0.0.1', 0))
            host.settimeout(5)
            events.register(host, selectors.EVENT_READ)
            clients = [owned.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM)) for _ in range(2)]
            for client in clients:
                client.settimeout(5)
            def connect(_):
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.connect(host.getsockname())
                return sock
            forward = owned.enter_context(closing(datagram.Forward(events, '127.0.0.1', [0], connect, 1, 300)))
            front = next(iter(forward.fronts))
            _, reads = self.exchange(events, forward, clients[0], front.getsockname(), b'first')
            retired = next(iter(forward.sides))
            host.sendto(b'late', reads[0][1])
            clients[1].sendto(b'next', front.getsockname())
            batch = events.select(5)
            self.assertEqual({event.fileobj for event, _ in batch}, {front, retired})
            for event, _ in sorted(batch, key=lambda item: item[0].fileobj is not front):
                forward.ready(event.fileobj)
            payload, peer = host.recvfrom(65536)
            host.sendto(payload, peer)
            for event, _ in events.select(5):
                forward.ready(event.fileobj)
            self.assertEqual((payload, clients[1].recvfrom(65536), retired.fileno(), forward.drops, len(forward.peers)),
                             (b'next', (b'next', front.getsockname()), -1, 0, 1))

    def test_partial_bind_failure_unregisters_and_closes_every_owned_socket(self):
        import datagram
        import errno
        import selectors
        import socket
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as occupied, selectors.DefaultSelector() as events:
            occupied.bind(('127.0.0.1', 0))
            sockets, real = [], socket.socket
            with patch.object(datagram.socket, 'socket', side_effect=lambda *a, **k: sockets.append(real(*a, **k)) or sockets[-1]):
                with self.assertRaises(OSError) as failure:
                    datagram.Forward(events, '127.0.0.1', [0, occupied.getsockname()[1]], lambda _: None, 4, 300)
            self.assertEqual((failure.exception.errno, [sock.fileno() == -1 for sock in sockets], len(events.get_map())),
                             (errno.EADDRINUSE, [True, True], 0))

class Serving(unittest.TestCase):
    def test_udp_dry_run_names_all_ports_and_policy_without_creating_state(self):
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)/'state'
            result=subprocess.run([sys.executable,'-B',str(here/'serve.py'),'start','--out',str(out),
                '--listen','127.0.0.1','--port','22022','--key',str(Path(directory)/'key.pub'),
                '--identity','/client/key','--known-hosts','/client/hosts','--udp','60001:60002',
                '--udp-peers','3','--udp-idle','300','--dry-run'],capture_output=True,text=True,timeout=5)
            self.assertEqual((result.returncode,json.loads(result.stdout),out.exists()),(0,dict(action='start',
                out=str(out),listen='127.0.0.1',port=22022,tools={},udp=[60001,60002],udp_peers=3,udp_idle=300.0),False))

    def test_udp_policy_rejection_does_not_create_a_world_or_credentials(self):
        policies=[(['--udp','60001:60002','--udp-peers','1','--udp-idle','300'],1),
                  (['--udp','60001:60001','--udp-peers','1','--udp-idle','0'],1),
                  (['--udp-peers','1'],1),(['--udp','0:0','--udp-peers','1','--udp-idle','300'],2)]
        with tempfile.TemporaryDirectory() as directory:
            observed=[]
            for index,(options,code) in enumerate(policies):
                out=Path(directory)/str(index)
                result=subprocess.run([sys.executable,'-B',str(here/'serve.py'),'start','--out',str(out),
                    '--listen','127.0.0.1','--port','22022','--key',str(Path(directory)/'key.pub'),
                    '--identity','/client/key','--known-hosts','/client/hosts',*options],capture_output=True,text=True,timeout=5)
                observed.append((result.returncode,out.exists()))
            self.assertEqual(observed,[(code,False) for _,code in policies])

    def test_relay_drains_the_other_direction_while_one_receiver_is_busy_sending(self):
        import hashlib
        import serve
        import socket
        a, left = socket.socketpair()
        right, b = socket.socketpair()
        for sock in (a, left, right, b):
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 4096)
            sock.settimeout(3)
        data, got, errors = b'content\x00' * 262144, {}, []
        def run(name, action):
            try:
                got[name] = action()
            except Exception as error:
                errors.append((name, type(error).__name__))
        def send(sock):
            sock.sendall(data)
            sock.shutdown(socket.SHUT_WR)
        def exchange():
            send(b)
            return hashlib.sha256(b.makefile('rb').read()).hexdigest()
        threads = [threading.Thread(target=run, args=('relay', lambda: serve.relay(left, right))),
                   threading.Thread(target=run, args=('send', lambda: send(a))),
                   threading.Thread(target=run, args=('right', exchange))]
        for thread in threads:
            thread.start()
        try:
            run('left', lambda: hashlib.sha256(a.makefile('rb').read()).hexdigest())
            for thread in threads:
                thread.join(5)
            digest = hashlib.sha256(data).hexdigest()
            self.assertEqual((got, errors, [thread.is_alive() for thread in threads]),
                             ({'relay': None, 'send': None, 'left': digest, 'right': digest}, [], [False] * 3))
        finally:
            for sock in (a, left, right, b):
                sock.close()
            for thread in threads:
                thread.join(5)

    def test_profile_names_the_exact_account_credentials_and_bound_tools(self):
        import serve
        import platform
        system = platform.freedesktop_os_release()
        self.assertEqual(serve.profile('127.0.0.1', 22022, '/client/key', '/client/hosts', {'codex': Path('/tools/codex'),
            'tmux': Path('/tools/tmux'), 'herdr': Path('/tools/herdr')}), {
            'destination': 'user@127.0.0.1', 'options': ['-F', '/dev/null', '-o', 'BatchMode=yes', '-o',
            'StrictHostKeyChecking=yes', '-o', 'UserKnownHostsFile=/client/hosts', '-o', 'IdentitiesOnly=yes',
            '-o', 'LogLevel=ERROR', '-i', '/client/key', '-p', '22022'],
            'codex': str(net.ROOT / 'bin/codex'), 'supportedTmux': str(net.ROOT / 'bin/tmux'),
            'herdr': str(net.ROOT / 'bin/herdr'), 'distribution': system['ID'], 'label': system['PRETTY_NAME']})

    def test_relay_preserves_both_byte_streams_and_independent_half_closes(self):
        import serve
        import socket
        a, left = socket.socketpair()
        right, b = socket.socketpair()
        thread = threading.Thread(target=serve.relay, args=(left, right))
        thread.start()
        try:
            for sock in (a, b):
                sock.settimeout(5)
            a.sendall(b'first\x00request')
            a.shutdown(socket.SHUT_WR)
            first = b.makefile('rb').read()
            b.sendall(b'second\x00response')
            b.shutdown(socket.SHUT_WR)
            second = a.makefile('rb').read()
            thread.join(5)
            self.assertEqual((first, second, thread.is_alive()), (b'first\x00request', b'second\x00response', False))
        finally:
            for sock in (a, b, left, right):
                sock.close()
            thread.join(5)


class CaptureHooks(unittest.TestCase):
    def test_recorders_created_during_parent_shutdown_finish_before_namespace_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            record = Path(directory) / 'out/records/cell'
            (record / 'protocol').mkdir(parents=True)
            captured = record.parents[1] / 'link-captures/server'
            captured.mkdir(parents=True)
            (captured / 'system-17-0.rpl.zst').touch()
            (record.parents[1] / 'helper-client.started').write_text('74\n')
            (record.parents[1] / 'helper-server.started').write_text('17\n')
            machine = object.__new__(net.Bed)
            machine.pid, machine.record, machine.timeline = '42', record, MagicMock()
            machine.timer, machine.faders, machine.threads, machine.stop = None, {}, [], (12, 13)
            events, phase = [], 0
            def path(name):
                entry = MagicMock()
                if name == '/proc':
                    entry.iterdir.return_value = [Path('/proc/1'), Path('/proc/42')]
                entry.exists.side_effect = lambda: (str(name) == '/proc/42/root/proc/17' and phase == 0 or
                    str(name) == '/proc/42/root/proc/255' and phase == 1)
                return entry
            def drain(_):
                nonlocal phase
                phase += 1
                if phase == 1:
                    (captured / 'system-255-1.rpl.zst').touch()
                events.append(('closed', 'parent' if phase == 1 else 'child'))
            with patch.object(net, 'Path', side_effect=path), \
                    patch.object(net.os, 'kill', side_effect=lambda pid, signal: events.append(('signal', pid, signal))), \
                    patch.object(net.time, 'sleep', side_effect=drain), patch.object(net.time, 'monotonic', return_value=0), \
                    patch.object(net.os, 'waitpid', side_effect=ChildProcessError), patch.object(net.os, 'write'), \
                    patch.object(net.os, 'close'), patch.object(net.subprocess, 'run'):
                machine.down()
            self.assertEqual(events, [('signal', 74, net.signal.SIGTERM), ('closed', 'parent'),
                ('closed', 'child'), ('signal', 42, net.signal.SIGKILL)])

    def test_remote_recorders_finish_after_the_client_before_namespace_cleanup(self):
        with tempfile.TemporaryDirectory() as directory:
            record = Path(directory) / "out/records/cell"
            (record / "protocol").mkdir(parents=True)
            (record.parents[1] / "helper-client.started").write_text("74\n")
            # Nested PID74 is a different process from local PID74.
            (record.parents[1] / "helper-server.started").write_text("17\n74\n")
            machine = object.__new__(net.Bed)
            machine.pid, machine.record, machine.timeline = "42", record, MagicMock()
            machine.timer, machine.faders, machine.threads, machine.stop = None, {}, [], (12, 13)
            events, closed = [], False
            def path(name):
                entry = MagicMock()
                if name == "/proc":
                    entry.iterdir.return_value = [Path("/proc/1"), Path("/proc/42")]
                entry.exists.side_effect = lambda: str(name).startswith("/proc/42/root/proc/") and not closed
                return entry
            def drain(_):
                nonlocal closed
                closed = True
                events.append(("server", "closed"))
            with patch.object(net, "Path", side_effect=path), \
                    patch.object(net.os, "kill", side_effect=lambda pid, signal: events.append(("signal", pid, signal))), \
                    patch.object(net.time, "sleep", side_effect=drain), patch.object(net.time, "monotonic", return_value=0), \
                    patch.object(net.os, "waitpid", side_effect=ChildProcessError), patch.object(net.os, "write"), \
                    patch.object(net.os, "close"), patch.object(net.subprocess, "run"):
                machine.down()
            self.assertEqual(events, [("signal", 74, net.signal.SIGTERM), ("server", "closed"),
                                      ("signal", 42, net.signal.SIGKILL)])

    def test_recording_environment(self):
        for record, side, alias in [(None, "client", None), (Path("/records"), "client", None),
                (Path("/records"), "client1", None), (Path("/records"), "server", None), (None, "server", Path('/home/user'))]:
            machine = object.__new__(net.Bed)
            machine.record = record
            machine.side = lambda side: []
            machine.home = alias or net.ROOT / 'server/home'
            home = machine.home if side == 'server' else net.ROOT / side / "home"
            extra = ["DISPATCH_PROTOCOL_CAPTURE=/records/protocol"] if record and side.startswith("client") else []
            with patch.object(net.subprocess, "Popen") as popen:
                machine.user(side, ["program", "arg"], stdout=17)
                self.assertEqual(popen.call_args.args, (["unshare", "--map-user=1000", "--map-group=1000", "env", "-i",
                    f"HOME={home}", "USER=user", "LOGNAME=user", "PATH=/usr/bin:/bin", "TZ=UTC", "LANG=en_US.UTF-8", *extra, "program", "arg"],))
                self.assertEqual(popen.call_args.kwargs, {"cwd": home, "stdout": 17})

    def test_recorded_viewers_get_a_chance_to_close(self):
        machine = object.__new__(net.Bed)
        machine.pid = "42"
        machine.timer, machine.faders, machine.threads, machine.stop = None, {}, [], (12, 13)
        machine.record, machine.timeline = MagicMock(), MagicMock()
        (machine.record / "protocol").glob.return_value = [Path("73.rpl.zst")]
        client = machine.record.parents[1] / "helper-client.started"
        client.is_file.return_value = True
        client.read_text.return_value = "74\n"
        proc = MagicMock()
        proc.iterdir.return_value = [Path("/proc/1"), Path("/proc/73"), Path("/proc/74"), Path("/proc/99")]
        proc.exists.return_value = False
        with patch.object(net, "Path", return_value=proc), patch.object(net.os, "kill") as kill, \
                patch.object(net.os, "waitpid", side_effect=ChildProcessError), patch.object(net.os, "write"), \
                patch.object(net.os, "close"), patch.object(net.subprocess, "run"):
            machine.down()
        self.assertEqual(kill.call_args_list, [unittest.mock.call(73, net.signal.SIGTERM),
            unittest.mock.call(74, net.signal.SIGTERM), unittest.mock.call(73, net.signal.SIGKILL),
            unittest.mock.call(74, net.signal.SIGKILL), unittest.mock.call(99, net.signal.SIGKILL)])


class Detached(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        self.directory, self.events, self.alive = Path(directory), [], False
        self.proc = self.directory / 'proc'
        helper = str(net.ROOT / 'opt/helper/payload/dispatch-helper')
        for pid, argv in [(17, [helper, 'local']), (26, [helper, 'udp']), (31, [helper, 'udp']),
                          (51, [helper, 'hook']), (99, ['/usr/bin/other', 'udp'])]:
            entry = self.proc / str(pid)
            entry.mkdir(parents=True)
            (entry / 'cmdline').write_bytes(b'\0'.join(os.fsencode(word) for word in argv) + b'\0')
            (entry / 'stat').write_bytes(Path('/proc/self/stat').read_bytes())
        (self.proc / '44').mkdir()  # A process may end between listing and reading it.
        self.machine = object.__new__(net.Bed)
        self.machine.pid, self.machine.record = '42', None
        self.machine.timer, self.machine.faders, self.machine.threads = None, {}, []
        self.machine.stop, self.machine.timeline = (12, 13), MagicMock()
        self.machine.user, self.machine.note = MagicMock(), MagicMock()
        def kill(pid, number):
            self.events.append((pid, number))
            if pid == 31:
                shutil.rmtree(self.proc / '31', ignore_errors=True)
                raise ProcessLookupError()
            self.assertEqual(pid, 26)
            shutil.rmtree(self.proc / '26', ignore_errors=True)
            self.alive = False
        def root(side, argv):
            self.assertEqual(side, 'server')
            self.assertEqual(argv[:2], [sys.executable, '-c'])
            with patch.object(sys, 'argv', ['-c', *argv[3:]]):
                exec(argv[2], {})
        self.machine.root = root
        self.enterContext(patch.object(net.os, 'kill', side_effect=kill))
        empty = MagicMock()
        empty.iterdir.return_value = []
        self.enterContext(patch.object(net, 'Path', side_effect=lambda name: self.proc
            if str(name) == '/proc/42/root/proc' else empty if str(name) == '/proc' else Path(name)))

    def test_only_owned_udp_servers_are_told_to_finish_in_their_namespace(self):
        self.machine.finish()
        self.assertEqual(sorted(self.events), [(26, signal.SIGTERM), (26, signal.SIGCONT),
                                               (31, signal.SIGTERM), (31, signal.SIGCONT)])

    def test_detached_servers_get_grace_without_recording(self):
        with patch.object(net.os, 'waitpid', side_effect=ChildProcessError), \
                patch.object(net.os, 'write'), patch.object(net.os, 'close'), patch.object(net.subprocess, 'run'):
            self.machine.down()
        self.assertEqual(sorted(self.events), [(26, signal.SIGTERM), (26, signal.SIGCONT),
                                               (31, signal.SIGTERM), (31, signal.SIGCONT)])


class Link(unittest.TestCase):
    def test_commands_spell_netem_words_in_order_with_the_seed(self):
        side = {"netem": {"delay": ["100ms", "20ms"], "loss": ["10%", "25%"], "rate": ["1600kbit"],
                          "limit": ["1000"]}, "mtu": 1280}
        self.assertEqual([net.commands("vc", side, 7), net.commands("vs", {"netem": {}}, 3)], [
            [["tc", "qdisc", "replace", "dev", "vc", "root", "netem", "delay", "100ms", "20ms", "loss", "10%",
              "25%", "rate", "1600kbit", "limit", "1000", "seed", "7"],
             ["ip", "link", "set", "dev", "vc", "mtu", "1280"]],
            [["tc", "qdisc", "replace", "dev", "vs", "root", "netem", "seed", "3"]],
        ])


class Resolving(unittest.TestCase):
    def test_a_aaaa_missing_and_replaced_answers(self):
        from fixtures.dns import answer
        question = b'\x06server\x04test\x00'
        queries = [struct.pack('!6H', 7, 256, 1, 0, 0, 0) + question + struct.pack('!HH', kind, 1) for kind in (1, 28)]
        table = {'server.test': ['192.0.2.2']}
        old, v6 = [answer(query, table) for query in queries]
        new, absent = [answer(queries[0], table) for table in ({'server.test': ['203.0.113.2']}, {})]
        base = lambda flags, count, kind: struct.pack('!6H', 7, flags, 1, count, 0, 0) + question + struct.pack('!HH', kind, 1)
        record = lambda address: b'\xc0\x0c' + struct.pack('!HHIH', 1, 1, 0, 4) + bytes(address)
        self.assertEqual([old, v6, new, absent], [
            (base(0x8580, 1, 1) + record([192, 0, 2, 2]), {'name': 'server.test', 'type': 1, 'answers': ['192.0.2.2']}),
            (base(0x8580, 0, 28), {'name': 'server.test', 'type': 28, 'answers': []}),
            (base(0x8580, 1, 1) + record([203, 0, 113, 2]), {'name': 'server.test', 'type': 1, 'answers': ['203.0.113.2']}),
            (base(0x8583, 0, 1), {'name': 'server.test', 'type': 1, 'answers': []}),
        ])

    def test_malformed_questions_have_no_reply(self):
        from fixtures.dns import answer
        header = struct.pack('!6H', 1, 0, 1, 0, 0, 0)
        self.assertEqual([answer(packet, {}) for packet in (b'', header, header + b'\xc0\x0c', header + b'\x04ab')], [None] * 4)


class Address(unittest.TestCase):
    def test_same_link_moves_and_dns_follows_without_starting_processes(self):
        machine = object.__new__(net.Bed)
        machine.addresses, machine.answers = [net.SERVER], {'server.test': [net.SERVER]}
        machine.root, machine.resolve, machine.note = MagicMock(), MagicMock(), MagicMock()
        machine.root.return_value.stdout = b'[{"address":"02:00:00:00:00:01","addr_info":[{"local":"192.0.2.2","prefixlen":30}]}]'
        machine.address(0, '203.0.113.2')
        self.assertEqual(([call.args for call in machine.root.call_args_list], machine.addresses,
                          machine.resolve.call_args.args, machine.note.call_args.kwargs), ([
            ('server', ['ip', '-j', 'address', 'show', 'vs']),
            ('router', ['ip', 'route', 'replace', '203.0.113.2/32', 'dev', 'rs']),
            ('router', ['ip', 'neigh', 'replace', '203.0.113.2', 'lladdr', '02:00:00:00:00:01', 'dev', 'rs', 'nud', 'permanent']),
            ('server', ['ip', 'route', 'replace', '192.0.2.1/32', 'dev', 'vs']),
            ('server', ['ip', 'address', 'add', '203.0.113.2/32', 'dev', 'vs']),
            ('server', ['ip', 'address', 'delete', '192.0.2.2/30', 'dev', 'vs']),
        ], ['203.0.113.2'], ({'server.test': ['203.0.113.2']},),
            {'address': {'link': 0, 'from': '192.0.2.2', 'to': '203.0.113.2'}}))

    def test_server_roam_happens_under_loss_and_restores_it_after_the_outage(self):
        machine, profile = MagicMock(), {'client': {}, 'server': {}}
        event = {'kind': 'server-roam', 'at': 5, 'for': 7}
        with patch.object(steps.time, 'sleep') as sleep, patch.object(steps.threading, 'Timer') as timer:
            steps.happen(machine, profile, {}, event, 3)
            timer.call_args.args[1]()
        self.assertEqual((sleep.call_args.args, timer.call_args.args[0], timer.return_value.start.call_args.args,
                          machine.method_calls), ((5,), 7, (), [
            unittest.mock.call.note(event=event),
            unittest.mock.call.shape(profile, 3, {'loss': ['100%']}, 0),
            unittest.mock.call.address(0, '203.0.113.2'),
            unittest.mock.call.shape(profile, 3, only=0),
            unittest.mock.call.note(end='server-roam'),
        ]))


class Fades(unittest.TestCase):
    def test_quiet_spells_and_fades_alternate_both_ways_around_their_means_from_the_seed(self):
        shape = {"client": {"netem": {"delay": ["10ms"]}}, "server": {"netem": {"rate": ["1mbit"]}, "mtu": 1400},
                 "fades": {"between": 2, "for": 0.1}}
        changes = list(itertools.islice(net.fades(shape, "7-0"), 20000))
        seeds = [int(line.rsplit(" ", 1)[1]) for _, lines in changes for line in lines]
        plain = lambda start: {tuple(line.rsplit(" seed ", 1)[0] for line in lines) for _, lines in changes[start::2]}
        self.assertEqual([plain(0), plain(1), [round(statistics.mean(wait for wait, _ in changes[start::2]), 1) for start in (0, 1)],
                          len(set(seeds)), list(itertools.islice(net.fades(shape, "7-0"), 4)) == changes[:4]], [
            {("qdisc replace dev rs root netem delay 10ms loss 100%", "qdisc replace dev rc root netem rate 1mbit loss 100%")},
            {("qdisc replace dev rs root netem delay 10ms", "qdisc replace dev rc root netem rate 1mbit")},
            [2.0, 0.1], len(seeds), True])


class Cursor(unittest.TestCase):
    def test_the_screen_marks_the_cursor_counting_wide_characters_as_two_columns(self):
        rows = ["$ echo ab日本  ", "", "x"]
        self.assertEqual([pane.marked(rows, 7, 0), pane.marked(rows, 11, 0), pane.marked(rows, 13, 0), pane.marked(rows, 3, 1)], [
            "$ echo \ue000ab日本\n\nx", "$ echo ab日\ue000本\n\nx", "$ echo ab日本\ue000\n\nx", "$ echo ab日本\n   \ue000\nx"])


class Poll(unittest.TestCase):
    @staticmethod
    def screens(*texts):
        now, pending = [0.0], list(texts)
        def read():
            return pending.pop(0) if len(pending) > 1 else pending[0]
        def sleep(seconds):
            now[0] += seconds
        return read, (lambda: now[0]), sleep

    def test_returns_the_time_from_start_to_the_first_screen_holding_the_text(self):
        read, clock, sleep = self.screens("", "a menu", "menu ready", "x")
        found = net.poll(lambda: "ready" in read(), 1, clock, sleep, 0.25)
        read, clock, sleep = self.screens("", "never")
        missed = net.poll(lambda: "ready" in read(), 1, clock, sleep, 0.25)
        self.assertEqual((found, missed), (0.5, None))


class Typing(unittest.TestCase):
    @staticmethod
    def terminal(delay, lost):
        now, sent = [0.0], []
        def send(key):
            sent.append((key, now[0]))
        def read():
            return "".join(key for key, at in sent if key not in lost and at + delay <= now[0])
        def sleep(seconds):
            now[0] += seconds
        return read, send, (lambda: now[0]), sleep

    def test_each_key_from_its_send_to_its_echo_and_none_for_a_key_never_echoed(self):
        read, send, clock, sleep = self.terminal(0.375, set())
        echoed = steps.typing(read, send, "ab", 0.25, 5, clock, sleep, 0.125)
        read, send, clock, sleep = self.terminal(0.375, {"b"})
        lost = steps.typing(read, send, "ab", 0.25, 1, clock, sleep, 0.125)
        self.assertEqual((echoed, lost), ([375.0, 375.0], [375.0, None]))


class Walk(unittest.TestCase):
    @staticmethod
    def terminal(delay, lost):
        """Each key shows "seen:KEY" after `delay`; the key "close" takes away the "menu" shown from the start."""
        now, shown = [0.0], [("menu", 0.0, None)]
        def send(keys):
            for key in set(keys) - lost:
                if key == "close":
                    shown[0] = ("menu", 0.0, now[0] + delay)
                else:
                    shown.append((f"seen:{key}", now[0] + delay, None))
        def read():
            return " ".join(text for text, at, gone in shown if at <= now[0] and (gone is None or gone > now[0]))
        def sleep(seconds):
            now[0] += seconds
        return read, send, (lambda: now[0]), sleep

    def test_each_key_once_the_previous_effect_showed_or_went_then_none_after_a_timeout(self):
        pairs = [(["a"], "seen:a", False), (["close"], "menu", True), (["c"], "seen:c", False)]
        read, send, clock, sleep = self.terminal(0.25, set())
        shown = steps.walk(read, send, pairs, 1, clock, sleep, 0.125)
        read, send, clock, sleep = self.terminal(0.25, {"close"})
        lost = steps.walk(read, send, pairs, 1, clock, sleep, 0.125)
        self.assertEqual((shown, lost), ([250.0, 250.0, 250.0], [250.0, None, None]))


class Sequence(unittest.TestCase):
    def test_start_steps_then_per_event_the_event_and_the_steps_again_with_their_pass_number(self):
        profile = {"events": [{"kind": "blackout", "at": 5, "for": 30}]}
        target = {"start": ["go", "Enter"], "ready": "$ ", "steps": [
            {"name": "echo", "keys": ["echo bed-{n}", "Enter"], "expect": "bed-{n}", "timeout": 9}]}
        self.assertEqual(list(steps.sequence(profile, target)), [
            {"name": "start", "who": 0, "keys": ["go", "Enter"], "expect": "$ ", "timeout": net.START},
            {"name": "echo", "keys": ["echo bed-0", "Enter"], "expect": "bed-0", "timeout": 9},
            {"kind": "blackout", "at": 5, "for": 30},
            {"name": "echo@blackout", "keys": ["echo bed-1", "Enter"], "expect": "bed-1", "timeout": 39},
        ])

    def test_each_participant_starts_in_turn_and_steps_keep_who_sends_and_whose_screen_is_read(self):
        target = {"participants": [0, 1], "start": ["go"], "ready": "[shared]", "steps": [
            {"name": "seen", "who": 0, "on": 1, "keys": ["echo a-{n}", "Enter"], "expect": "a-{n}", "timeout": 9}]}
        self.assertEqual(list(steps.sequence({}, target)), [
            {"name": "start", "who": 0, "keys": ["go"], "expect": "[shared]", "timeout": net.START},
            {"name": "start1", "who": 1, "keys": ["go"], "expect": "[shared]", "timeout": net.START},
            {"name": "seen", "who": 0, "on": 1, "keys": ["echo a-0", "Enter"], "expect": "a-0", "timeout": 9},
        ])

    def test_links_follow_the_profile_or_the_participants_whichever_needs_more(self):
        one, two = {"client": {}, "server": {}}, {"links": [{"client": {}, "server": {}}, {"client": {}, "server": {}}]}
        self.assertEqual([net.links(one, {}), net.links(one, {"participants": [0, 1]}), net.links(two, {}),
                          net.links(two, {"participants": [0, 0]})], [1, 2, 2, 2])
        self.assertEqual(net.shapes(one, 2), [one, one])
        self.assertEqual(net.shapes(two, 2), two["links"])


class Cells(unittest.TestCase):
    def test_every_supported_combination_longest_first(self):
        cases = {"profiles": {"clean": {}, "roam": {"events": [{"kind": "roam", "at": 5}]},
                              "blackout": {"events": [{"kind": "blackout", "at": 5, "for": 30}]}},
                 "transports": {"local": {"targets": ["shell"]}, "ssh": {}}}
        self.assertEqual(steps.cells(cases, ["clean", "roam", "blackout"], ["local", "ssh"], ["shell", "codex"], 1), [
            ("blackout", "local", "shell", 0), ("blackout", "ssh", "shell", 0), ("blackout", "ssh", "codex", 0),
            ("roam", "local", "shell", 0), ("roam", "ssh", "shell", 0), ("roam", "ssh", "codex", 0),
            ("clean", "local", "shell", 0), ("clean", "ssh", "shell", 0), ("clean", "ssh", "codex", 0)])


    def test_separate_batches_keep_indices_labels_and_profile_seeds(self):
        cases = {"profiles": {"clean": {}}, "transports": {"ssh": {}}, "targets": {"shell": {}}}
        for start in (0, 3):
            self.assertEqual(steps.cells(cases, ["clean"], ["ssh"], ["shell"], 2, start),
                             [("clean", "ssh", "shell", start), ("clean", "ssh", "shell", start + 1)])
            with tempfile.TemporaryDirectory() as directory:
                out = Path(directory)
                (out / "claims").mkdir()
                args = MagicMock(profile=["clean"], transport=["ssh"], target=["shell"], runs=2,
                                 start=start, record=False, server_core="1")
                with patch.object(steps, 'Bed') as machine, patch.object(steps, 'attempt') as attempt:
                    steps.run(args, cases, {}, out)
                self.assertEqual(([call.args[1].name for call in machine.call_args_list],
                    [call.kwargs['cell'] for call in machine.return_value.note.call_args_list],
                    [call.args for call in machine.return_value.shape.call_args_list],
                    [(call.args[2], call.args[6]) for call in attempt.call_args_list]),
                    ([f"clean-ssh-shell-{index}" for index in (start, start + 1)],
                     [{"profile": "clean", "transport": "ssh", "target": "shell", "run": index, "seed": index + 1}
                      for index in (start, start + 1)],
                     [({}, index + 1) for index in (start, start + 1)], [(0, start), (1, start + 1)]))

    def test_cli_passes_the_starting_index_into_the_worker(self):
        for options, expected in (([], 0), (["--start", "3"], 3)):
            with patch.object(sys, 'argv', ['bed.py', 'run', '--out', 'unused', '--inside', *options]), \
                    patch.object(bed, 'inside') as inside:
                bed.main()
            self.assertEqual(inside.call_args.args[0].start, expected)


class Summary(unittest.TestCase):
    def test_table_per_step_and_transport_then_which_transports_held_per_profile(self):
        rows = [row("clean", "ssh", 0, "ok", [100], 1000, 2000, 10, 20, 20000),
                row("clean", "ssh", 1, "ok", [120], 1100, 2100, 12, 22, 19990),
                row("clean", "mosh", 0, "ok", [40, 60], 500, 900, 8, 30, 40),
                row("clean", "mosh", 1, "ok", [70, 90], 700, 1100, 10, 34, 42),
                row("roam", "ssh", 0, "timeout", [None], 300, 0, 4, 0),
                row("roam", "ssh", 1, "disconnected", [None], 200, 0, 4, 0),
                row("roam", "mosh", 0, "ok", [400], 600, 800, 9, 31, lost=(5, 10)),
                row("roam", "mosh", 1, "ok", [600], 700, 900, 11, 33, lost=(0, 0))]
        self.assertEqual(steps.summary(rows), "\n".join([
            "profile  target  step  transport  ok   samples  median_ms  p95_ms  max_ms  up_bytes  down_bytes  lost_up_down  client_cpu_ms  server_cpu_ms  lines",
            "clean    shell   menu  ssh        2/2  2        110        120     120     1050      2050        0%/0%         11             21             19995",
            "clean    shell   menu  mosh       2/2  4        65         90      90      600       1000        0%/0%         9              32             41",
            "roam     shell   menu  ssh        0/2  0        -          -       -       250       0           0%/0%         4              0              -",
            "roam     shell   menu  mosh       2/2  2        500        600     600     650       850         25%/33%       10             32             -",
            "",
            "clean: ok ssh, mosh",
            "roam: ok mosh; fail ssh",
        ]))


class Check(unittest.TestCase):
    def reader(self, out):
        path = out / "reader"
        path.write_text('#!/bin/bash\nset -euo pipefail\nzstd -d -c -- "$1" | strings -a\n')
        path.chmod(0o755)
        return path

    def test_identity_does_not_resolve_this_machines_name(self):
        with patch.object(bed.socket, "gethostname", return_value="kestrel.example.net"), \
                patch.object(bed.socket, "getfqdn", side_effect=AssertionError("no resolver outside the bed")), \
                patch.object(bed.subprocess, "check_output", return_value=b"[]"), \
                patch.object(bed.pwd, "getpwuid", return_value=MagicMock(pw_name="marlow")), \
                patch.object(bed.Path, "home", return_value=Path("/home/marlow")), \
                patch.object(bed.Path, "read_text", return_value="00000000000000000000000000000001\n"):
            self.assertEqual(bed.identity(), {"host": ["kestrel", "kestrel.example.net"], "account": ["marlow"],
                "home": ["/home/marlow"], "address": [], "machine": ["00000000000000000000000000000001"]})

    def test_decoder_read_error_stops_and_joins_its_child(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / "surface.rpl.zst").write_bytes(b"unreadable")
            child = MagicMock()
            child.poll.return_value = None
            child.stdout.read.side_effect = OSError("read failed")
            with patch.object(bed.subprocess, "Popen") as popen:
                popen.return_value.__enter__.return_value = child
                with self.assertRaisesRegex(OSError, "read failed"):
                    bed.check(out, {"account": ["helper"]}, self.reader(out))
            self.assertEqual((child.kill.call_count, child.wait.call_count), (1, 1))

    def test_compressed_record_is_checked_after_decoding_and_cut_data_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            capture = out / "surface.rpl.zst"
            capture.write_bytes(subprocess.run(["zstd", "-q", "-c"], input=b"helper\n", stdout=subprocess.PIPE, check=True).stdout)
            with self.assertRaisesRegex(ValueError, "capture reader"):
                bed.check(out, {"host": ["dh"], "account": ["helper"]})
            # Only the decoded semantic payload identifies the account; host text must not be guessed.
            reader = self.reader(out)
            self.assertEqual(bed.check(out, {"host": ["dh"], "account": ["helper"]}, reader),
                             [("surface.rpl.zst", 1, "account")])
            capture.write_bytes(capture.read_bytes()[:-1])
            with self.assertRaisesRegex(ValueError, "invalid compressed capture"):
                bed.check(out, {"account": ["helper"]}, reader)

    def test_finds_each_identity_value_where_no_letter_or_digit_touches_it(self):
        identity = {"host": ["kestrel-4.example.net", "kestrel-4"], "account": ["marlow"],
                    "home": ["/home/marlow"], "address": ["198.51.100.23"]}
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / "screens").mkdir()
            (out / "results.jsonl").write_text('{"screen": "user@hostname:~$"}\n'
                                               '{"log": "connected from kestrel-4.example.net"}\n')
            (out / "screens/a.txt").write_text("Linux kestrel-4 6.1\n/home/marlow/.codex\n"
                                               "marlowe and 198.51.100.230\nMARLOW@KESTREL-4\n")
            (out / "x.bin").write_bytes(b"\x00\x01198.51.100.23\xff")
            (out / "cable.pcap").write_bytes(b"\x00marlow\x00")  # a capture: noise, never text
            found = bed.check(out, identity)
        self.assertEqual(found, [("results.jsonl", 2, "host"), ("screens/a.txt", 1, "host"),
                                 ("screens/a.txt", 2, "account"), ("screens/a.txt", 2, "home"),
                                 ("screens/a.txt", 4, "account"), ("screens/a.txt", 4, "host"),
                                 ("x.bin", 1, "address")])


class Cases(unittest.TestCase):
    def test_every_profile_target_and_step_is_complete(self):
        cases = bed.cases()  # also: no key is repeated
        problems = []
        for name, profile in cases["profiles"].items():
            for shape in net.shapes(profile, 1 if "links" not in profile else len(profile["links"])):
                fades = shape.get("fades", {"between": 1, "for": 1})
                if set(shape) - {"client", "server", "fades", "events", "nat", "links", "dns"} or set(fades) != {"between", "for"} \
                        or not all(isinstance(value, (int, float)) and value > 0 for value in fades.values()):
                    problems.append((name, sorted(shape), fades))
                for side, dev in [("client", "vc"), ("server", "vs")]:
                    words = set(shape[side]["netem"]) - {"delay", "distribution", "loss", "duplicate", "reorder",
                                                         "rate", "limit", "corrupt", "slot"}
                    if words or not net.commands(dev, shape[side], 1):
                        problems.append((name, side, sorted(words)))
            problems += [(name, event) for event in profile.get("events", [])
                         if event.get("kind") not in {"blackout", "roam", "server-roam", "idle", "sleep"} or not isinstance(event.get("at"), int)
                         or event["kind"] != "roam" and not isinstance(event.get("for"), int)
                         or event.get("link", 0) not in range(len(profile.get("links", [profile])))]
            problems += [(name, key) for key, value in profile.get("nat", {}).items()
                         if key not in {"tcp", "udp", "udp_stream"} or not isinstance(value, int)]
            problems += [(name, host, addresses) for host, addresses in profile.get('dns', {}).items()
                         if not re.fullmatch(r'[a-z0-9.-]+', host) or not addresses
                         or any(not re.fullmatch(r'(?:\d{1,3}\.){3}\d{1,3}', address) for address in addresses)]
        problems += [(name, sorted(target)) for name, target in cases["targets"].items()
                     if set(target) - {"participants", "setup"} != {"start", "ready", "steps"} or not target["steps"]
                     or target.get("participants", [0])[0] != 0
                     or not all(isinstance(link, int) and link >= 0 for link in target.get("participants", [0]))]
        problems += [(name, step) for name, target in cases["targets"].items() for step in target["steps"]
                     if not all(step.get(key, 0) in range(len(target.get("participants", [0]))) for key in ["who", "on"])
                     or set(step) - {"count", "size", "who", "on", "freeze"} not in [{"name", "keys", "expect", "timeout"}, {"name", "keys", "gone", "timeout"},
                                                              {"name", "keys", "type", "pace", "timeout"}, {"name", "keys", "lines", "timeout"},
                                                              {"name", "keys", "download", "timeout"}, {"name", "keys", "file", "bytes", "timeout"}]
                     or "freeze" in step and not ("type" in step and len(step["freeze"]) == 2 and isinstance(step["freeze"][0], int)
                                                  and 0 < step["freeze"][0] < len(step["type"]) and step["freeze"][1] > 0)
                     or "lines" in step and not (isinstance(step["lines"], int) and "count" in step)
                     or isinstance(step.get("expect"), list) and len(step["expect"]) != len(step["keys"])
                     or "size" in step and not (len(step["size"]) == 2 and all(isinstance(value, int) and value > 0
                                                                                for value in step["size"]))]
        problems += [(name, sorted(transport)) for name, transport in cases["transports"].items()
                     if not {"command", "client", "server"} <= set(transport) <= {"command", "client", "server", "targets", "download", "starts"}
                     or not set(transport.get("starts", {})) <= set(transport.get("targets", []))
                     or set(transport.get("download", {"run": ""})) not in [{"run"}, {"keys"}]
                     or not set(transport.get("targets", [])) <= set(cases["targets"])]
        self.assertEqual(problems, [])


def namespaces():
    return shutil.which("unshare") and Path("/usr/sbin/sshd").exists() and subprocess.run(
        ["unshare", "--user", "--map-root-user", "--net", "true"], capture_output=True).returncode == 0


@unittest.skipUnless(namespaces(), "needs unprivileged user and network namespaces and sshd")
class Probe(unittest.TestCase):
    def test_serve_keeps_every_configured_public_key_on_each_start(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            keys, public = [], []
            for index in range(2):
                key = out / str(index)
                subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'user', '-f', str(key)], check=True)
                keys.append(key)
                public.append(' '.join(key.with_suffix('.pub').read_text().split()[:2]))
            bundle = out / 'keys.pub'
            bundle.write_text('\n'.join(value + ' comment' for value in public) + '\n')
            observed = []
            for _ in range(2):
                with self.serving(['--key', str(bundle)]) as (state, parent, port):
                    ready = state / 'state/ready.json'
                    self.assertIsNotNone(net.poll(lambda: ready.exists() or parent.poll() is not None, net.START))
                    self.assertIsNone(parent.poll(), (state / 'serve.log').read_text())
                    hosts = state / 'known_hosts'
                    hosts.write_bytes((state / 'state/known_hosts').read_bytes())
                    results = []
                    for key in [*keys, state / 'key']:
                        run = subprocess.run(['ssh', '-T', '-F', '/dev/null', '-o', 'BatchMode=yes', '-o',
                            'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-o', 'StrictHostKeyChecking=yes',
                            '-o', f'UserKnownHostsFile={hosts}', '-i', str(key), '-p', str(port),
                            'user@127.0.0.1', 'true'], capture_output=True, timeout=10)
                        results.append(run.returncode)
                    observed.append((results, (state / 'state/authorized_keys').read_text()))
            self.assertEqual(observed, [([0, 0, 255], '\n'.join(public) + '\n')] * 2)

    def isolated(self, script):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            result = subprocess.run(['unshare', '--user', '--map-root-user', '--net', '--mount', '--uts',
                '--pid', '--fork', '--kill-child', '--mount-proc', sys.executable, '-B', '-c', script,
                str(out), str(here)], capture_output=True, text=True, timeout=30)
            if (out/'world').exists():
                shutil.rmtree(out/'world')
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return json.loads(result.stdout)

    def test_client_orphans_are_reaped_without_waiting_for_the_served_world_to_stop(self):
        with self.serving([]) as (out, parent, _):
            state = out/'state'
            self.assertIsNotNone(net.poll(lambda:(state/'ready.json').exists() or parent.poll() is not None,20))
            self.assertIsNone(parent.poll(),(out/'serve.log').read_text())
            ready = json.loads((state/'ready.json').read_text())
            prefix = ['nsenter','-t',str(ready['namespace']),'-U','--preserve-credentials','-n','-m','-u','-p','--']
            read, write = os.pipe()
            try:
                code = """import json,os,sys
pids=[]
for _ in range(32):
 pid=os.fork()
 if pid==0:
  os.close(1);os.close(2);os.read(int(sys.argv[1]),1);os._exit(23)
 pids.append(pid)
print(json.dumps(pids),flush=True)
"""
                fork = subprocess.Popen([*prefix,sys.executable,'-B','-c',code,str(read)],pass_fds=[read],
                    stdout=subprocess.PIPE,stderr=subprocess.PIPE)
                os.close(read);read=None
                stdout,stderr = fork.communicate(timeout=10)
                self.assertEqual(fork.returncode,0,stderr)
                pids = json.loads(stdout)
                def inspect(expression):
                    query = 'import json,pathlib; pids='+repr(pids)+'; print(json.dumps('+expression+'))'
                    result = subprocess.run([*prefix,sys.executable,'-B','-c',query],capture_output=True,text=True,timeout=10)
                    self.assertEqual(result.returncode,0,result.stderr)
                    return json.loads(result.stdout)
                adopted = inspect("[int((pathlib.Path('/proc')/str(pid)/'stat').read_text().rsplit(')',1)[1].split()[1]) for pid in pids]")
                os.write(write,b'x'*len(pids));os.close(write);write=None
                expression = "[pid for pid in pids if (pathlib.Path('/proc')/str(pid)).exists()]"
                net.poll(lambda:not inspect(expression),2)
                self.assertEqual({'adopted':adopted,'remaining':inspect(expression),'owner_alive':parent.poll() is None},
                    {'adopted':[1]*32,'remaining':[],'owner_alive':True})
            finally:
                for fd in (read,write):
                    if fd is not None:os.close(fd)

    def test_adopted_children_are_reaped_while_the_same_world_stays_live(self):
        script = r'''import json,os,sys
from pathlib import Path
sys.path.insert(0,sys.argv[2])
from net import Bed,ROOT,world,poll
out=Path(sys.argv[1]); world(out,{})
machine=Bed({},ROOT/'out/logs',max(os.sched_getaffinity(0)))
read,write=os.pipe()
try:
 code="""import json,os,sys
pids=[]
for _ in range(32):
 pid=os.fork()
 if pid==0:
  os.close(1);os.close(2);os.read(int(sys.argv[1]),1);os._exit(23)
 pids.append(pid)
print(json.dumps(pids),flush=True)
"""
 parent=machine.user('server',['python3','-c',code,str(read)],pass_fds=[read],stdout=__import__('subprocess').PIPE)
 os.close(read);read=None
 pids=json.loads(parent.communicate(timeout=10)[0]);assert parent.returncode==0
 query="import json,pathlib; pids="+repr(pids)+"; print(json.dumps([int((pathlib.Path('/proc')/str(pid)/'stat').read_text().rsplit(')',1)[1].split()[1]) for pid in pids]))"
 adopted=json.loads(machine.root('server',['python3','-c',query],capture_output=True).stdout)
 os.write(write,b'x'*len(pids));os.close(write);write=None
 query="import json,pathlib; print(json.dumps([pid for pid in "+repr(pids)+" if (pathlib.Path('/proc')/str(pid)).exists()]))"
 def remaining():return json.loads(machine.root('server',['python3','-c',query],capture_output=True).stdout)
 poll(lambda:not remaining(),2)
 left=remaining()
 direct=machine.user('server',['python3','-c','raise SystemExit(37)']).wait(timeout=10)
 login=machine.user('client',['ssh','-F',str(ROOT/'client/home/.ssh/config'),'server','true'],stdout=__import__('subprocess').PIPE,stderr=__import__('subprocess').PIPE)
 stdout,stderr=login.communicate(timeout=10);ssh=login.returncode
 if ssh:sys.stderr.write(stderr.decode())
 print(json.dumps(dict(adopted=adopted,remaining=left,direct_exit=direct,ssh=ssh)))
finally:
 for fd in (read,write):
  if fd is not None:os.close(fd)
 machine.down()
'''
        self.assertEqual(self.isolated(script), {'adopted':[1]*32, 'remaining':[], 'direct_exit':37, 'ssh':0})

    def test_owned_exec_child_dies_when_its_parent_is_killed(self):
        script = r'''import json,os,signal,subprocess,sys,time
from pathlib import Path
sys.path.insert(0,sys.argv[2])
from net import poll
out=Path(sys.argv[1]); child=None; parent=None
try:
 code="import os,pathlib,time;pathlib.Path("+repr(str(out/'child'))+").write_text(str(os.getpid()));time.sleep(600)"
 owner="import sys;sys.path.insert(0,"+repr(sys.argv[2])+");import jobs\nwith jobs.run([[sys.executable,'-B','-c',"+repr(code)+"]]):sys.stdin.buffer.read(1)"
 parent=subprocess.Popen([sys.executable,'-B','-c',owner],stdin=subprocess.PIPE)
 assert poll(lambda:(out/'child').exists(),10) is not None
 child=int((out/'child').read_text());parent.kill();parent.wait(timeout=10)
 def joined():
  try:return os.waitpid(child,os.WNOHANG)[0]==child
  except ChildProcessError:return not Path('/proc',str(child)).exists()
 ended=poll(joined,2) is not None
 print(json.dumps(dict(parent_exit=parent.returncode,child_joined=ended)))
finally:
 if parent and parent.poll() is None:parent.kill();parent.wait()
 if child and Path('/proc',str(child)).exists():
  try:os.kill(child,signal.SIGKILL)
  except ProcessLookupError:pass
  try:os.waitpid(child,0)
  except ChildProcessError:pass
'''
        self.assertEqual(self.isolated(script), {'parent_exit':-9, 'child_joined':True})

    def test_namespace_init_forwards_stop_and_preserves_payload_cleanup_and_status(self):
        script = r'''import json,os,signal,subprocess,sys
from pathlib import Path
sys.path.insert(0,sys.argv[2])
from net import poll
out=Path(sys.argv[1]); owner=None
try:
 code="import pathlib,signal,time; p=pathlib.Path("+repr(str(out))+" );signal.signal(signal.SIGTERM,lambda *_:exit(143));(p/'ready').write_text('ready')\ntry:signal.pause()\nfinally:(p/'cleanup').write_text('done')"
 owner=subprocess.Popen(['unshare','--pid','--fork','--kill-child','--mount-proc',sys.executable,'-B',str(Path(sys.argv[2])/'net.py'),'-1',sys.executable,'-B','-c',code],start_new_session=True)
 assert poll(lambda:(out/'ready').exists(),10) is not None
 init=int(Path('/proc',str(owner.pid),'task',str(owner.pid),'children').read_text())
 os.kill(init,signal.SIGTERM)
 completed=poll(lambda:owner.poll() is not None,2) is not None
 print(json.dumps(dict(completed=completed,exit=owner.poll(),cleanup=(out/'cleanup').read_text() if (out/'cleanup').exists() else None)))
finally:
 if owner and owner.poll() is None:os.killpg(owner.pid,signal.SIGKILL);owner.wait()
 for _ in iter(int,1):
  try:os.waitpid(-1,0)
  except ChildProcessError:break
'''
        self.assertEqual(self.isolated(script), {'completed':True,'exit':143,'cleanup':'done'})

    def test_killed_serve_owner_leaves_no_namespace_process(self):
        script = r'''import json,os,shutil,signal,subprocess,sys
from pathlib import Path
sys.path.insert(0,sys.argv[2])
from net import poll,sh
out=Path(sys.argv[1]); state=out/'state'; owner=None
sh(['ip','link','set','lo','up'])
def remaining():
 for _ in iter(int,1):
  try:
   if not os.waitpid(-1,os.WNOHANG)[0]:break
  except ChildProcessError:break
 return sorted(int(p.name) for p in Path('/proc').iterdir() if p.name.isdigit() and p.name!='1')
try:
 key=out/'key';subprocess.run(['ssh-keygen','-q','-t','ed25519','-N','','-f',str(key)],check=True)
 with (out/'serve.log').open('w') as log:
  owner=subprocess.Popen([sys.executable,'-B',str(Path(sys.argv[2])/'serve.py'),'start','--out',str(state),
   '--listen','127.0.0.1','--port','22022','--key',str(key)+'.pub','--identity',str(key),'--known-hosts',str(out/'hosts')],stdout=log,stderr=subprocess.STDOUT)
 assert poll(lambda:(state/'ready.json').exists() or owner.poll() is not None,15) is not None
 assert owner.poll() is None,(out/'serve.log').read_text()
 owner.kill();owner.wait(timeout=10)
 gone=poll(lambda:not remaining(),2) is not None
 print(json.dumps(dict(owner_exit=owner.returncode,remaining=remaining(),gone=gone)))
finally:
 if owner and owner.poll() is None:owner.kill();owner.wait()
 for pid in remaining():
  try:os.kill(pid,signal.SIGKILL)
  except ProcessLookupError:pass
 for _ in iter(int,1):
  try:os.waitpid(-1,0)
  except ChildProcessError:break
 if (state/'world').exists():shutil.rmtree(state/'world')
'''
        self.assertEqual(self.isolated(script), {'owner_exit':-9, 'remaining':[], 'gone':True})

    @contextmanager
    def serving(self, options):
        import socket
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            key, state, hosts = out/'key', out/'state', out/'known_hosts'
            subprocess.run(['ssh-keygen','-q','-t','ed25519','-N','','-C','user','-f',str(key)],check=True)
            with socket.socket() as reserve:
                reserve.bind(('127.0.0.1',0))
                port = reserve.getsockname()[1]
            argv = [sys.executable,'-B',str(here/'serve.py'),'start','--out',str(state),'--listen','127.0.0.1',
                '--port',str(port),'--key',str(key)+'.pub','--identity',str(key),'--known-hosts',str(hosts),*options]
            with (out/'serve.log').open('w') as log:
                parent = subprocess.Popen(argv,stdout=log,stderr=subprocess.STDOUT)
                try:
                    yield out,parent,port
                finally:
                    if (state/'ready.json').exists():
                        subprocess.run([sys.executable,'-B',str(here/'serve.py'),'stop','--out',str(state)],
                            capture_output=True,timeout=20)
                    if parent.poll() is None:
                        parent.terminate()
                        parent.wait(timeout=20)
                    self.assertFalse((state/'world').exists(),(out/'serve.log').read_text())

    def test_serve_udp_routes_real_private_peers_and_closes_with_the_world(self):
        import select
        import shlex
        import socket
        with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as reserve:
            reserve.bind(('127.0.0.1',0))
            port = reserve.getsockname()[1]
        with self.serving(['--udp',f'{port}:{port}','--udp-peers','2','--udp-idle','300']) as (out,parent,tcp):
            state = out/'state'
            active = None
            try:
                self.assertIsNotNone(net.poll(lambda:(state/'ready.json').exists() or parent.poll() is not None,20))
                self.assertIsNone(parent.poll(),(out/'serve.log').read_text())
                ready = json.loads((state/'ready.json').read_text())
                self.assertEqual(ready['udp'],[port])
                (out/'known_hosts').write_text((state/'known_hosts').read_text())
                profile = json.loads((state/'linux-ssh.json').read_text())
                ssh = ['ssh',*profile['options'],profile['destination']]
                code = "import json,socket,time; s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.bind(('192.0.2.2',"+str(port)+")); print('ready',flush=True); rows=[]\nfor _ in range(4):\n data,peer=s.recvfrom(65536); rows.append([data.hex(),list(peer)]); s.sendto(data,peer)\nprint(json.dumps(rows),flush=True); time.sleep(600)"
                active = subprocess.Popen([*ssh,'python3 -u -c '+shlex.quote(code)],stdout=subprocess.PIPE,stderr=subprocess.PIPE)
                self.assertTrue(select.select([active.stdout],[],[],5)[0])
                self.assertEqual(active.stdout.readline(),b'ready\n')
                with ExitStack() as owned:
                    clients = [owned.enter_context(socket.socket(socket.AF_INET,socket.SOCK_DGRAM)) for _ in range(2)]
                    for client in clients:client.settimeout(5)
                    payloads = [b'',os.urandom(1200),b'duplicate',b'duplicate']
                    actual = []
                    for number,payload in zip((0,1,0,1),payloads):
                        clients[number].sendto(payload,('127.0.0.1',port))
                        actual.append(clients[number].recvfrom(65536))
                    self.assertEqual(actual,[(payload,('127.0.0.1',port)) for payload in payloads])
                self.assertTrue(select.select([active.stdout],[],[],5)[0])
                rows = json.loads(active.stdout.readline())
                self.assertEqual([(payload,peer[0]) for payload,peer in rows],[(p.hex(),net.WAN) for p in payloads])
                self.assertEqual((rows[0][1]==rows[2][1],rows[1][1]==rows[3][1],rows[0][1]!=rows[1][1]),(True,True,True))
                alive = subprocess.run([*ssh,'printf alive'],capture_output=True,text=True,timeout=10)
                self.assertEqual((alive.returncode,alive.stdout),(0,'alive'))
                stopped = subprocess.run([sys.executable,'-B',str(here/'serve.py'),'stop','--out',str(state)],
                    capture_output=True,text=True,timeout=20)
                self.assertEqual((stopped.returncode,parent.wait(timeout=20)),(0,0))
                active.communicate(timeout=10)
                self.assertNotEqual(active.returncode,0)
                with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as replacement:
                    replacement.bind(('127.0.0.1',port))
                self.assertEqual([(state/name).exists() for name in ('world','control','ready.json')],[False]*3)
            finally:
                if active and active.poll() is None:
                    active.terminate()
                    active.wait(timeout=10)

    def test_serve_udp_bind_failure_releases_tcp_and_world(self):
        import socket
        with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as occupied:
            occupied.bind(('127.0.0.1',0))
            port = occupied.getsockname()[1]
            with self.serving(['--udp',f'{port}:{port}','--udp-peers','1','--udp-idle','300']) as (out,parent,tcp):
                code = parent.wait(timeout=20)
                self.assertEqual((code,'Address already in use' in (out/'serve.log').read_text(),
                    [(out/'state'/name).exists() for name in ('world','control','ready.json')]),(1,True,[False]*3))
                with socket.socket() as replacement:
                    replacement.bind(('127.0.0.1',tcp))
                with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as sender:
                    occupied.settimeout(5)
                    sender.sendto(b'owned',('127.0.0.1',port))
                    self.assertEqual(occupied.recvfrom(65536)[0],b'owned')

    def test_serve_udp_owner_signal_joins_broker_and_world_then_closes_ports(self):
        import socket
        with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as reserve:
            reserve.bind(('127.0.0.1',0))
            port=reserve.getsockname()[1]
        with self.serving(['--udp',f'{port}:{port}','--udp-peers','1','--udp-idle','300']) as (out,parent,tcp):
            state=out/'state'
            self.assertIsNotNone(net.poll(lambda:(state/'ready.json').exists() or parent.poll() is not None,20))
            self.assertIsNone(parent.poll(),(out/'serve.log').read_text())
            owned,pending=[],[parent.pid]
            for _ in iter(int,1):
                if not pending:break
                pid=pending.pop()
                try:
                    children=Path(f'/proc/{pid}/task/{pid}/children').read_text().split()
                    owned.append(pid);pending.extend(map(int,children))
                except FileNotFoundError:pass
            self.assertGreaterEqual(len(owned),8)
            parent.terminate()
            self.assertEqual(parent.wait(timeout=20),143)
            self.assertIsNotNone(net.poll(lambda:not any(Path(f'/proc/{pid}').exists() for pid in owned),5))
            with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as replacement:
                replacement.bind(('127.0.0.1',port))
            self.assertEqual([(state/name).exists() for name in ('world','control','ready.json')],[False]*3)

    def test_serve_login_receives_its_complete_configured_environment(self):
        with self.serving([]) as (out, parent, _):
            state = out / 'state'
            self.assertIsNotNone(net.poll(lambda: (state/'ready.json').exists() or parent.poll() is not None, 20))
            self.assertIsNone(parent.poll(), (out/'serve.log').read_text())
            (out/'known_hosts').write_text((state/'known_hosts').read_text())
            profile = json.loads((state/'linux-ssh.json').read_text())
            code = 'import json,os; print(json.dumps({key:os.getenv(key) for key in ["HOME","LANG","PATH","NODE_OPTIONS"]}))'
            import shlex
            result = subprocess.run(['ssh', *profile['options'], profile['destination'], 'python3 -c '+shlex.quote(code)],
                capture_output=True, text=True, timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(result.stdout), {'HOME':'/home/user', 'LANG':'en_US.UTF-8',
                'PATH':f'{net.ROOT}/bin:/usr/local/bin:/usr/bin:/bin', 'NODE_OPTIONS':'--max-old-space-size=512'})

    def test_serve_interactive_login_preserves_the_callers_terminal(self):
        import fcntl
        import shlex
        import termios
        with self.serving([]) as (out, parent, _):
            state = out / 'state'
            self.assertIsNotNone(net.poll(lambda: (state/'ready.json').exists() or parent.poll() is not None, 20))
            self.assertIsNone(parent.poll(), (out/'serve.log').read_text())
            (out/'known_hosts').write_text((state/'known_hosts').read_text())
            profile = json.loads((state/'linux-ssh.json').read_text())
            code = 'import json,os; print(json.dumps(dict(tty=[os.isatty(fd) for fd in [0,1,2]],size=list(os.get_terminal_size(0)),term=os.getenv("TERM"),foreground=os.tcgetpgrp(0)==os.getpgrp())))'
            sizes, observed = [(80,24), (120,40), (160,50)], []
            for columns, rows in sizes:
                master, slave = os.openpty()
                try:
                    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', rows, columns, 0, 0))
                    result = subprocess.run(['ssh', '-tt', *profile['options'], profile['destination'], 'python3 -c '+shlex.quote(code)],
                        stdin=slave, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=20,
                        env={'PATH':'/usr/bin:/bin', 'HOME':str(out), 'TERM':'xterm-256color'})
                    self.assertEqual(result.returncode, 0, result.stderr)
                    observed.append(json.loads(result.stdout))
                finally:
                    os.close(slave)
                    os.close(master)
            self.assertEqual(observed, [dict(tty=[True]*3, size=list(size), term='xterm-256color', foreground=True) for size in sizes])

    def test_serve_home_fits_real_fixture_paths_and_profile_matches_os(self):
        import socket
        import shlex
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        out = Path(directory.name)
        key, state, hosts = out / 'key', out / 'state', out / 'known_hosts'
        subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'user', '-f', str(key)], check=True)
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = listener.getsockname()[1]
        argv = [sys.executable, '-B', str(here / 'serve.py'), 'start', '--out', str(state), '--listen', '127.0.0.1',
            '--port', str(port), '--key', str(key)+'.pub', '--identity', str(key), '--known-hosts', str(hosts)]
        with (out / 'serve.log').open('w') as log:
            parent = subprocess.Popen(argv, stdout=log, stderr=subprocess.STDOUT)
            try:
                self.assertIsNotNone(net.poll(lambda: (state/'ready.json').exists() or parent.poll() is not None, 20))
                self.assertIsNone(parent.poll(), (out/'serve.log').read_text())
                hosts.write_text((state/'known_hosts').read_text())
                ready = json.loads((state/'ready.json').read_text())
                inspect = r'''import json,pathlib
alias=pathlib.Path('/home/user'); storage=pathlib.Path('/tmp/dispatch-protocol-test/server/home')
left=alias/'.ssh/authorized_keys'; right=storage/'.ssh/authorized_keys'
print(json.dumps(dict(same_directory=(alias.stat().st_dev,alias.stat().st_ino)==(storage.stat().st_dev,storage.stat().st_ino),
 alias_key=left.exists(),storage_key=right.exists(),same_key=left.exists() and left.read_bytes()==right.read_bytes())))
'''
                observed = subprocess.run(['nsenter','-t',str(ready['namespace']),'-U','--preserve-credentials','-n','-m','-u','-p',
                    '--',sys.executable,'-B','-c',inspect],capture_output=True,text=True,timeout=10)
                (out/'root-view.json').write_text(observed.stdout)
                (out/'root-view.stderr').write_text(observed.stderr)
                self.assertEqual(observed.returncode,0,observed.stderr)
                self.assertEqual(json.loads(observed.stdout),dict(same_directory=True,alias_key=True,storage_key=True,same_key=True))
                profile = json.loads((state/'linux-ssh.json').read_text())
                code = r'''import json,os,pathlib,platform,pwd,socket,uuid
home=pathlib.Path(os.environ['HOME']); storage=pathlib.Path('/tmp/dispatch-protocol-test/server/home')
root=home/'.cache/dispatch-tests'/('linux-'+str(uuid.uuid4()).upper()); root.mkdir(parents=True)
results=[]
for name in ('tmux.sock','herdr.sock'):
 with socket.socket(socket.AF_UNIX) as sock:
  try: sock.bind(str(root/name)); error=None
  except OSError as failure: error=str(failure)
  results.append(dict(name=name,length=len(str(root/name)),error=error))
(storage/'from-storage').write_text('storage'); (home/'from-home').write_text('home')
print(json.dumps(dict(user=os.getenv('USER'),host=socket.gethostname(),home=str(home),cwd=os.getcwd(),
 passwd=pwd.getpwuid(os.getuid()).pw_dir,files=[(home/'from-storage').read_text(),(storage/'from-home').read_text()],
 sockets=results,system=platform.freedesktop_os_release())))
'''
                result = subprocess.run(['ssh',*profile['options'],profile['destination'],'python3 -c '+shlex.quote(code)],
                    capture_output=True,text=True,timeout=20)
                (out/'ssh.stdout').write_text(result.stdout)
                (out/'ssh.stderr').write_text(result.stderr)
                self.assertEqual(result.returncode,0,result.stderr+(out/'serve.log').read_text())
                got = json.loads(result.stdout)
                system = got.pop('system')
                got['profile'] = {key:profile.get(key) for key in ('distribution','label')}
                expected=dict(user='user',host='hostname',home='/home/user',cwd='/home/user',passwd='/home/user',
                    files=['storage','home'],sockets=[dict(name=name,length=len('/home/user/.cache/dispatch-tests/linux-'+'0'*36+'/'+name),error=None)
                    for name in ('tmux.sock','herdr.sock')],profile=dict(distribution=system['ID'],label=system['PRETTY_NAME']))
                self.assertEqual(got,expected)
            finally:
                if (state/'ready.json').exists():
                    stopped = subprocess.run([sys.executable,'-B',str(here/'serve.py'),'stop','--out',str(state)],
                        capture_output=True,text=True,timeout=20)
                    (out/'stop.log').write_text(stopped.stdout+stopped.stderr)
                if parent.poll() is None:
                    try: parent.wait(timeout=20)
                    except subprocess.TimeoutExpired:
                        parent.terminate(); parent.wait(timeout=20)
                self.assertFalse((state/'world').exists(),(out/'serve.log').read_text())

    def test_serve_listener_failure_joins_the_world_before_removing_disk_scratch(self):
        import socket
        with tempfile.TemporaryDirectory() as directory, socket.socket() as occupied:
            out = Path(directory)
            key, state = out / 'key', out / 'state'
            subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'user', '-f', str(key)], check=True)
            occupied.bind(('127.0.0.1', 0))
            occupied.listen()
            run = subprocess.run([sys.executable, '-B', str(here / 'serve.py'), 'start', '--out', str(state),
                '--listen', '127.0.0.1', '--port', str(occupied.getsockname()[1]), '--key', str(key) + '.pub',
                '--identity', str(key), '--known-hosts', str(out / 'hosts')], capture_output=True, text=True, timeout=20)
            self.assertEqual((run.returncode, 'Address already in use' in run.stderr, (state / 'world').exists(),
                (state / 'control').exists(), (state / 'ready.json').exists(), (state / 'host').exists()),
                (1, True, False, False, False, True))

    def test_serve_key_login_restart_and_stop_remove_all_descendants_and_disk_world(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            key = out / 'key'
            subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'user', '-f', str(key)], check=True)
            other = out / 'other'
            subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'other', '-f', str(other)], check=True)
            tool = out / 'herdr'
            tool.write_text('#!/bin/sh\nprintf "fixture-tool\\n"\n')
            tool.chmod(0o755)
            state, hosts = out / 'state', out / 'known_hosts'
            import socket
            with socket.socket() as listener:
                listener.bind(('127.0.0.1', 0))
                port = listener.getsockname()[1]
            snapshots, keys = [], []
            for index in range(2):
                command = [sys.executable, '-B', str(here / 'serve.py'), 'start', '--out', str(state),
                    '--listen', '127.0.0.1', '--port', str(port), '--key', str(key) + '.pub', '--identity', str(key),
                    '--known-hosts', str(hosts), '--tool', 'herdr=' + str(tool)]
                active = None
                with (out / f'serve-{index}.log').open('w') as log:
                    parent = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
                    try:
                        self.assertIsNotNone(net.poll(lambda: (state / 'ready.json').exists() or parent.poll() is not None, net.START))
                        self.assertIsNone(parent.poll(), (out / f'serve-{index}.log').read_text())
                        hosts.write_text((state / 'known_hosts').read_text())
                        profile = json.loads((state / 'linux-ssh.json').read_text())
                        argv = ['ssh', *profile['options'], profile['destination']]
                        script = "import json,os,pathlib,socket; print(json.dumps({'user':os.getenv('USER'),'host':socket.gethostname(),'home':os.getenv('HOME'),'disk':pathlib.Path('/tmp').stat().st_dev==pathlib.Path('/private/tmp').stat().st_dev,'private':sorted(p.name for p in pathlib.Path('/private').iterdir())}))"
                        result = subprocess.run([*argv, 'python3 -c ' + __import__('shlex').quote(script)], capture_output=True, text=True, timeout=20)
                        self.assertEqual(result.returncode, 0, result.stderr + (out / f'serve-{index}.log').read_text())
                        identity = json.loads(result.stdout)
                        toolrun = subprocess.run([*argv, str(net.ROOT / 'bin/herdr')], capture_output=True, text=True, timeout=20)
                        # Replace the configured identity rather than adding a second allowed identity.
                        wrong_options = [str(other) if word == str(key) else word for word in profile['options']]
                        wrong = subprocess.run(['ssh', *wrong_options, profile['destination'], 'true'], capture_output=True, timeout=20)
                        clients = [subprocess.Popen([*argv, 'printf channel-' + str(number)], stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE) for number in range(2)]
                        channels = [(client.communicate(timeout=20)[0].decode(), client.returncode) for client in clients]
                        detached = subprocess.run([*argv, "nohup sleep 600 >/dev/null 2>&1 </dev/null &"], capture_output=True, timeout=20)
                        self.assertEqual(detached.returncode, 0, detached.stderr)
                        active = subprocess.Popen([*argv, "printf ready; sleep 600"], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                        self.assertEqual(active.stdout.read(5), b'ready')
                        def descendants(pid):
                            try:
                                children = [int(word) for word in Path(f'/proc/{pid}/task/{pid}/children').read_text().split()]
                            except FileNotFoundError:
                                return []
                            return [child for pid in children for child in [pid, *descendants(pid)]]
                        owned = descendants(parent.pid)
                        self.assertGreater(len(owned), 5)
                        keys.append((state / 'host.pub').read_text())
                        stopped = subprocess.run([sys.executable, '-B', str(here / 'serve.py'), 'stop', '--out', str(state)],
                                                 capture_output=True, timeout=20)
                        code = parent.wait(timeout=20)
                        active.communicate(timeout=20)
                        self.assertNotEqual(active.returncode, 0)
                        self.assertIsNotNone(net.poll(lambda: not any(Path(f'/proc/{pid}').exists() for pid in owned), 10))
                        snapshots.append((identity, toolrun.stdout, toolrun.returncode, wrong.returncode,
                                          channels, stopped.returncode, code, (state / 'world').exists()))
                    finally:
                        if parent.poll() is None:
                            parent.send_signal(signal.SIGTERM)
                            parent.wait(timeout=20)
                        if active and active.poll() is None:
                            active.terminate()
                            active.wait(timeout=20)
            self.assertEqual((snapshots, keys[0] == keys[1]), ([(
                {'user': 'user', 'host': 'hostname', 'home': '/home/user', 'disk': True, 'private': ['tmp']},
                'fixture-tool\n', 0, 255, [('channel-0', 0), ('channel-1', 0)], 0, 0, False)] * 2, True))

    def test_parent_stop_joins_both_worker_namespaces_then_removes_disk_scratch(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            command = [sys.executable, '-B', str(here / 'bed.py'), 'run', '--out', str(out),
                       '--profile', 'clean', '--target', 'shell', '--transport', 'local', '--runs', '100', '--jobs', '2']
            with (out / 'parent.log').open('w') as log:
                parent = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
                workers = []
                try:
                    self.assertIsNotNone(net.poll(lambda: len(list((out / 'world').glob('*'))) == 2, net.START))
                    workers = [int(pid) for pid in Path(f'/proc/{parent.pid}/task/{parent.pid}/children').read_text().split()]
                    parent.send_signal(signal.SIGTERM)
                    code = parent.wait(timeout=15)
                    self.assertEqual((code, len(workers), [Path(f'/proc/{pid}').exists() for pid in workers],
                                      (out / 'world').exists()), (143, 2, [False, False], False))
                finally:
                    for pid in workers:
                        try:
                            os.killpg(pid, signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                    if parent.poll() is None:
                        parent.kill()
                        parent.wait()

    def test_the_private_tmp_alias_is_on_the_output_disk_and_fresh(self):
        script = '''import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[2])
from net import ROOT, world
out = Path(sys.argv[1])
device = out.stat().st_dev
world(out, {})
result = {'disk': Path('/tmp').stat().st_dev == device,
          'root': str(ROOT), 'fresh': sorted(os.listdir('/tmp'))}
(ROOT / 'out/result.json').write_text(json.dumps(result))
'''
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run(['unshare', '--user', '--map-root-user', '--net', '--mount', '--uts', '--pid', '--fork',
                            '--mount-proc', sys.executable, '-B', '-c', script, directory, str(here)],
                           check=True, capture_output=True, timeout=30)
            result = json.loads((Path(directory) / 'result.json').read_text())
        self.assertEqual(result, {'disk': True, 'root': '/tmp/dispatch-protocol-test', 'fresh': ['dispatch-protocol-test']})

    def test_server_address_and_dns_move_while_the_same_udp_process_and_socket_survive(self):
        script = '''import itertools, json, socket, subprocess, sys
from pathlib import Path
sys.path.insert(0, sys.argv[2])
from bed import pairs
from net import Bed, ROOT, world
from steps import happen
core = str(pairs()[0][1])
world(Path(sys.argv[1]), {})
machine = Bed({}, ROOT / 'out/logs', core, ROOT / 'out/records')
try:
    profile = {'client': {'netem': {}}, 'server': {'netem': {}}, 'dns': {'server.test': ['192.0.2.2']}}
    machine.shape(profile, 1)
    echo = "import itertools,socket; s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.bind(('0.0.0.0',0)); print(s.getsockname()[1],flush=True)\\nfor _ in itertools.count():\\n data,peer=s.recvfrom(1024); s.sendto(data,peer)"
    process = machine.user('server', ['python3', '-u', '-c', echo], stdout=subprocess.PIPE)
    port = int(process.stdout.readline())
    result = []
    for phase in range(2):
        addresses = sorted({item[4][0] for item in socket.getaddrinfo('server.test', port, socket.AF_INET, socket.SOCK_DGRAM)})
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.settimeout(3)
        sock.sendto(f'probe-{phase}'.encode(), (addresses[0], port))
        echoed = sock.recvfrom(1024)[0].decode()
        sock.close()
        result.append({'resolved': addresses, 'echo': echoed, 'alive': process.poll() is None})
        if phase == 0:
            happen(machine, profile, {}, {'kind': 'server-roam', 'at': 0, 'for': 1}, 1)
            machine.timer.join()
    links = json.loads(machine.root('server', ['ip','-j','address','show','vs'], capture_output=True).stdout)
    addresses = sorted(item['local'] for item in links[0]['addr_info'] if item['family'] == 'inet')
    (ROOT / 'out/result.json').write_text(json.dumps({'phases': result, 'addresses': addresses}))
finally:
    machine.down()
'''
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run(['unshare', '--user', '--map-root-user', '--net', '--mount', '--uts', '--pid', '--fork',
                            '--mount-proc', sys.executable, '-B', '-c', script, directory, str(here)],
                           check=True, capture_output=True, timeout=90)
            result = json.loads((Path(directory) / 'result.json').read_text())
            queries = [json.loads(line) for line in (Path(directory) / 'records/resolver.jsonl').read_text().splitlines()]
        self.assertEqual((result, [(row['name'], row['answers']) for row in queries]), ({
            'phases': [{'resolved': ['192.0.2.2'], 'echo': 'probe-0', 'alive': True},
                       {'resolved': ['203.0.113.2'], 'echo': 'probe-1', 'alive': True}],
            'addresses': ['203.0.113.2'],
        }, [('server.test', ['192.0.2.2']), ('server.test', ['203.0.113.2'])]))

    def test_an_explicit_namespace_and_interface_record_the_real_udp_exchange(self):
        script = r'''import json, os, socket, struct, subprocess, sys
from pathlib import Path
sys.path.insert(0, sys.argv[2])
from bed import pairs
from net import Bed, CLIENT, SERVER, ROOT, packets, world
world(Path(sys.argv[1]), {})
machine = Bed({}, ROOT / 'out/logs', str(pairs()[0][1]), ROOT / 'out/records')
try:
    machine.cable(0, pid=os.getpid(), devices={'vc': 'observed'})
    echo = "import socket; s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.bind(('192.0.2.2',64002)); print('ready',flush=True); data,peer=s.recvfrom(1024); s.sendto(data,peer)"
    process = machine.user('server', ['python3', '-u', '-c', echo], stdout=subprocess.PIPE)
    ready = process.stdout.readline().decode().strip()
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind((CLIENT, 64001))
    sock.settimeout(3)
    sock.sendto(b'observed UDP exchange', (SERVER, 64002))
    received = sock.recvfrom(1024)[0].decode()
    sock.close()
    status = process.wait(timeout=3)
finally:
    machine.down()
rows = []
for _, packet in packets(ROOT / 'out/records/observed.pcap'):
    if packet[0] >> 4 == 4 and packet[9] == 17:
        at = (packet[0] & 15) * 4
        src, dst = struct.unpack_from('!HH', packet, at)
        if {src, dst} == {64001, 64002}:
            rows.append([socket.inet_ntoa(packet[12:16]), socket.inet_ntoa(packet[16:20]),
                         src, dst, packet[at+8:].decode()])
(ROOT / 'out/result.json').write_text(json.dumps([ready, received, status, rows, [t.is_alive() for t in machine.threads]]))
'''
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(['unshare', '--user', '--map-root-user', '--net', '--mount', '--uts', '--pid', '--fork',
                                     '--kill-child', '--mount-proc', sys.executable, '-B', '-c', script, directory, str(here)],
                                    capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            got = json.loads((Path(directory) / 'result.json').read_text())
        self.assertEqual(got, ['ready', 'observed UDP exchange', 0, [
            ['198.51.100.2', '192.0.2.2', 64001, 64002, 'observed UDP exchange'],
            ['192.0.2.2', '198.51.100.2', 64002, 64001, 'observed UDP exchange']], [False, False]])

    def test_the_server_shows_only_bed_identities_and_reaches_only_its_peer(self):
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run([sys.executable, str(here / "bed.py"), "probe", "--profile", "clean",
                            "--out", directory], check=True, capture_output=True, timeout=120)
            probe = json.loads((Path(directory) / "probe.json").read_text())
        # Not the bed's: a queue count (refcnt follows the CPUs) and handles from a counter the whole kernel shares.
        plain = lambda lines: sorted(re.sub(r" refcnt \d+", "", re.sub(r"^(qdisc \S+) [0-9a-f]+:", r"\1 #:", line)) for line in lines)
        server = dict(probe["server"], qdisc=plain(probe["server"]["qdisc"]),
                      neighbours=sorted(re.sub(r"lladdr \S+", "lladdr #", line) for line in probe["server"]["neighbours"]))
        home = "/tmp/dispatch-protocol-test/server/home"
        self.assertEqual(server, {
            "hostname": "hostname", "user": "user", "uid": 1000, "home": home, "cpus": 1,
            "identity": {"hostname": "hostname", "machine": "00000000000000000000000000000001",
                         "boot": "00000000-0000-0000-0000-000000000001"},
            "env": [f"HOME={home}", "LANG=en_US.UTF-8", "LOGNAME=user", "MAIL=/var/mail/user",
                    "PATH=/usr/local/bin:/usr/bin:/bin:/usr/games", f"PWD={home}", "SHELL=/bin/bash", "SHLVL=1",
                    "SSH_CLIENT=192.0.2.1 # 22", "SSH_CONNECTION=192.0.2.1 # 192.0.2.2 22", "TZ=UTC", "USER=user",  # the NAT's address
                    "_=/usr/bin/env"],
            "routes": ["192.0.2.0/30 dev vs proto kernel scope link src 192.0.2.2"], "homes": [], "run": ["mount"],  # util-linux's record of the bed's own mounts (utab)
            "neighbours": ["192.0.2.1 dev vs lladdr # PERMANENT"],  # only the router: the client is behind its NAT
            "qdisc": ["qdisc noqueue #: dev lo root", "qdisc noqueue #: dev vs root"],
        })
        # The shaping lives on the router between them: endpoints' kernels never see a drop as their own.
        self.assertEqual([plain(qdisc) for qdisc in probe["router"]], [[
            "qdisc netem #: dev rc root limit 1000 seed 1", "qdisc netem #: dev rs root limit 1000 seed 1"]])
        self.assertEqual(probe["logins"], ["192.0.2.1 # 192.0.2.2 22"])

    def test_each_link_has_its_own_router_and_nat_into_the_one_server(self):
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run([sys.executable, str(here / "bed.py"), "probe", "--profile", "mixed",
                            "--out", directory], check=True, capture_output=True, timeout=240)
            probe = json.loads((Path(directory) / "probe.json").read_text())
        self.assertEqual([probe["server"]["routes"], sorted(re.sub(r"lladdr \S+", "lladdr #", line) for line in probe["server"]["neighbours"]),
                          probe["logins"], [len(link) for link in probe["profiles"]["mixed"]]], [
            ["192.0.2.0/30 dev vs proto kernel scope link src 192.0.2.2",
             "192.0.2.4/30 dev vs1 proto kernel scope link src 192.0.2.6"],
            ["192.0.2.1 dev vs lladdr # PERMANENT", "192.0.2.5 dev vs1 lladdr # PERMANENT"],
            ["192.0.2.1 # 192.0.2.2 22", "192.0.2.5 # 192.0.2.6 22"],  # each client behind its own NAT
            [3, 3]])

    def test_a_record_holds_every_packet_on_each_cable_as_that_end_saw_it(self):
        def pings(path):  # (source, destination, ICMP type, sequence) of each IPv4 echo, in the file's order
            return [(".".join(map(str, packet[12:16])), ".".join(map(str, packet[16:20])), packet[20], packet[26] << 8 | packet[27])
                    for _, packet in net.packets(path) if packet[0] >> 4 == 4 and packet[9] == 1]
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run([sys.executable, str(here / "bed.py"), "probe", "--profile", "clean", "--record",
                            "--out", directory], check=True, capture_output=True, timeout=120)
            cables = {side: pings(Path(directory) / "records/probe" / f"{side}.pcap") for side in ["client", "server"]}
        # The probe's 200 pings, each answered before the next: the server sees the client as the NAT's address.
        self.assertEqual(cables, {side: [packet for n in range(1, 201) for packet in [(peer, net.SERVER, 8, n), (net.SERVER, peer, 0, n)]]
                                  for side, peer in [("client", net.CLIENT), ("server", net.WAN)]})


if __name__ == "__main__":
    unittest.main()
